use std::sync::{mpsc, Mutex};
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    AppHandle, Emitter, Manager, PhysicalPosition, Runtime, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};
use tauri_plugin_window_state::AppHandleExt;

use crate::{
    ensure_window_on_screen,
    lists::{self, TodoList, DEFAULT_ID},
    now_ms, read_setting_bool, read_setting_string, webdav, window_persist_flags, SETTINGS_UPDATED_EVENT,
};

const WIDGET_PREFIX: &str = "widget-";
const TRAY_ID: &str = "litenote-tray";
const LIST_DIALOG_EVENT: &str = "litenote-list-dialog-requested";
#[cfg(target_os = "windows")]
const WIDGET_FOCUS_HANDOFF: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ListDialogRequest {
    Create,
    Delete,
}

#[derive(Default)]
pub(crate) struct WidgetState {
    opening: Mutex<()>,
    last_active: Mutex<Option<String>>,
    #[cfg(target_os = "windows")]
    last_blur: Mutex<Option<Instant>>,
    list_dialog_request: Mutex<Option<(String, ListDialogRequest)>>,
}

pub(crate) fn list_id(label: &str) -> Option<&str> {
    if label == "main" {
        return Some(DEFAULT_ID);
    }
    label
        .strip_prefix(WIDGET_PREFIX)
        .filter(|id| *id != DEFAULT_ID && lists::valid_id(id))
}

fn label(id: &str) -> String {
    if id == DEFAULT_ID {
        "main".into()
    } else {
        format!("{WIDGET_PREFIX}{id}")
    }
}

fn window_key(id: &str, key: &str) -> String {
    if id == DEFAULT_ID {
        key.into()
    } else {
        format!("window:{id}:{key}")
    }
}

fn is_zh(conn: &rusqlite::Connection) -> bool {
    match read_setting_string(conn, "localeMode", "system").as_str() {
        "zh-CN" => true,
        "en" => false,
        _ => read_setting_bool(conn, "trayLocaleIsChinese", true),
    }
}

fn list_title(list: &TodoList, chinese: bool) -> &str {
    if list.name.is_empty() {
        if chinese {
            "轻签"
        } else {
            "LiteNote"
        }
    } else {
        &list.name
    }
}

fn set_widget_bool<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    key: &str,
    value: bool,
) -> Result<(), String> {
    lists::db(app)?.execute(
        "INSERT INTO settings (key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        rusqlite::params![window_key(id, key), if value { "true" } else { "false" }],
    ).map_err(lists::db_error)?;
    Ok(())
}

fn active_id<R: Runtime>(app: &AppHandle<R>) -> String {
    let last = app
        .state::<WidgetState>()
        .last_active
        .lock()
        .unwrap()
        .clone();
    last.filter(|id| app.get_webview_window(&label(id)).is_some())
        .unwrap_or_else(|| DEFAULT_ID.into())
}

fn get_list<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<TodoList, String> {
    lists::read_lists(&lists::db(app)?)
        .map_err(lists::db_error)?
        .into_iter()
        .find(|list| list.id == id && !list.deleted)
        .ok_or_else(|| "清单不存在或已删除".into())
}

fn display<R: Runtime>(
    app: &AppHandle<R>,
    list: &TodoList,
    focus: bool,
    cascade: bool,
) -> Result<(), String> {
    let state = app.state::<WidgetState>();
    let _opening = state.opening.lock().map_err(|_| "窗口任务锁不可用")?;
    let origin = cascade
        .then(|| app.get_webview_window(&label(&active_id(app))))
        .flatten();
    let label = label(&list.id);
    let window = if let Some(window) = app.get_webview_window(&label) {
        window
    } else {
        let mut config = app
            .config()
            .app
            .windows
            .iter()
            .find(|window| window.label == "main")
            .ok_or("缺少小部件窗口配置")?
            .clone();
        let conn = lists::db(app)?;
        config.label = label;
        config.title = list_title(list, is_zh(&conn)).into();
        config.always_on_top =
            read_setting_bool(&conn, &window_key(&list.id, "alwaysOnTop"), false);
        let window = WebviewWindowBuilder::from_config(app, &config)
            .and_then(WebviewWindowBuilder::build)
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let _ = window.set_background_color(Some(tauri::utils::config::Color(0, 0, 0, 0)));
        window
    };

    // Created on a worker so WebView2 can pump the main event loop during creation.
    // The plugin's ready callback is already queued before we show the window.
    let (send, receive) = mpsc::channel();
    let shown = window.clone();
    window
        .run_on_main_thread(move || {
            if let Some(origin) = origin {
                if let (Ok(position), Ok(scale)) = (origin.outer_position(), origin.scale_factor())
                {
                    let offset = (28.0 * scale).round() as i32;
                    let _ = shown.set_position(PhysicalPosition::new(
                        position.x + offset,
                        position.y + offset,
                    ));
                }
            }
            ensure_window_on_screen(&shown);
            let result = shown
                .show()
                .map(|()| {
                    let _ = shown.unminimize();
                    if focus {
                        let _ = shown.set_focus();
                    }
                })
                .map_err(|e| e.to_string());
            let _ = rebuild_tray(shown.app_handle());
            let _ = send.send(result);
        })
        .map_err(|e| e.to_string())?;
    receive.recv().map_err(|e| e.to_string())?
}

fn show<R: Runtime>(app: &AppHandle<R>, id: &str, cascade: bool) -> Result<(), String> {
    let list = get_list(app, id)?;
    display(app, &list, true, cascade)?;
    set_widget_bool(app, id, "widgetVisible", true)?;
    if list.visibility.is_some_and(|state| state.hidden) {
        lists::set_hidden(&lists::db(app)?, id, false)?;
        webdav::queue_sync_after_write(app);
    }
    Ok(())
}

pub(crate) fn restore_visible<R: Runtime>(
    app: &AppHandle<R>,
    fallback: bool,
) -> Result<(), String> {
    let conn = lists::db(app)?;
    let visible: Vec<_> = lists::read_lists(&conn)
        .map_err(lists::db_error)?
        .into_iter()
        .filter(|list| {
            !list.deleted
                && list.visibility.map(|state| !state.hidden).unwrap_or_else(|| read_setting_bool(
                    &conn,
                    &window_key(&list.id, "widgetVisible"),
                    list.id == DEFAULT_ID,
                ))
        })
        .collect();
    if visible.is_empty() && fallback {
        return show(app, DEFAULT_ID, false);
    }
    for (index, list) in visible.iter().enumerate() {
        display(app, list, index == 0, false)?;
    }
    Ok(())
}

pub(crate) fn toggle_visible<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let visible: Vec<_> = app
        .webview_windows()
        .into_iter()
        .filter(|(label, window)| list_id(label).is_some() && window.is_visible().unwrap_or(false))
        .map(|(_, window)| window)
        .collect();
    if visible.is_empty() {
        return restore_visible(app, true);
    }
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if let Err(error) = handle.save_window_state(window_persist_flags()) {
            eprintln!("[LiteNote] 保存窗口状态失败: {error}");
        }
        for window in visible {
            let _ = window.hide();
        }
        let _ = rebuild_tray(&handle);
    })
    .map_err(|e| e.to_string())
}

pub(crate) fn schedule_action<R: Runtime>(
    app: &AppHandle<R>,
    action: impl FnOnce(&AppHandle<R>) -> Result<(), String> + Send + 'static,
) {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = action(&handle) {
            eprintln!("[LiteNote] 窗口操作失败: {error}");
        }
    });
}

fn hide<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
    let id = list_id(window.label()).ok_or("当前窗口不是待办清单")?;
    let app = window.app_handle();
    app.save_window_state(window_persist_flags())
        .map_err(|e| e.to_string())?;
    window.hide().map_err(|e| e.to_string())?;
    lists::set_hidden(&lists::db(app)?, id, true)?;
    webdav::queue_sync_after_write(app);
    let _ = rebuild_tray(app);
    set_widget_bool(app, id, "widgetVisible", false)
}

pub(crate) fn on_window_event<R: Runtime>(window: &tauri::Window<R>, event: &WindowEvent) {
    let Some(id) = list_id(window.label()) else {
        return;
    };
    let app = window.app_handle();
    match event {
        WindowEvent::Focused(true) => {
            let state = app.state::<WidgetState>();
            let mut last_active = state.last_active.lock().unwrap();
            #[cfg(target_os = "windows")]
            {
                let last_blur = state.last_blur.lock().unwrap().take();
                // Ignore the short handoff when focus moves between two LiteNote lists.
                if last_active.as_deref().is_none_or(|previous| previous == id)
                    || last_blur.is_some_and(|blur| blur.elapsed() >= WIDGET_FOCUS_HANDOFF)
                {
                    webdav::sync_on_window_focus(app);
                }
            }
            *last_active = Some(id.into());
            drop(last_active);
            let _ = rebuild_tray(app);
        }
        #[cfg(target_os = "windows")]
        WindowEvent::Focused(false) => {
            *app.state::<WidgetState>().last_blur.lock().unwrap() = Some(Instant::now());
        }
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            if let Some(w) = app.get_webview_window(window.label()) {
                if let Err(error) = hide(&w) {
                    eprintln!("[LiteNote] 隐藏窗口失败: {error}");
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn tray_menu<R: Runtime>(app: &AppHandle<R>) -> Result<Menu<R>, String> {
    let conn = lists::db(app)?;
    let chinese = is_zh(&conn);
    let tr = |zh, en| if chinese { zh } else { en };
    let lists = lists::read_lists(&conn).map_err(lists::db_error)?;
    let can_delete_list = lists
        .iter()
        .any(|list| !list.deleted && list.id != DEFAULT_ID);
    let menu = Menu::new(app).map_err(|e| e.to_string())?;
    let append = |id: &str, title: &str| -> tauri::Result<()> {
        menu.append(&MenuItem::with_id(app, id, title, true, None::<&str>)?)
    };
    let separator = || menu.append(&PredefinedMenuItem::separator(app)?);
    let check = |id: &str, title: &str, checked| -> tauri::Result<()> {
        menu.append(&CheckMenuItem::with_id(
            app,
            id,
            title,
            true,
            checked,
            None::<&str>,
        )?)
    };
    let build = || -> tauri::Result<()> {
        append("tray_show", tr("显示窗口", "Show windows"))?;
        let lists_menu = Submenu::with_id(app, "tray_lists", tr("清单管理", "Manage lists"), true)?;
        for list in lists.into_iter().filter(|list| !list.deleted) {
            let shown = app
                .get_webview_window(&label(&list.id))
                .is_some_and(|window| window.is_visible().unwrap_or(false));
            // Native menus use an ampersand for keyboard mnemonics.
            lists_menu.append(&CheckMenuItem::with_id(
                app,
                format!("tray_list_{}", list.id),
                list_title(&list, chinese).replace('&', "&&"),
                true,
                shown,
                None::<&str>,
            )?)?;
        }
        lists_menu.append(&PredefinedMenuItem::separator(app)?)?;
        lists_menu.append(&MenuItem::with_id(
            app,
            "tray_new_list",
            tr("新建清单…", "New list…"),
            true,
            None::<&str>,
        )?)?;
        lists_menu.append(&MenuItem::with_id(
            app,
            "tray_delete_list",
            tr("删除清单…", "Delete list…"),
            can_delete_list,
            None::<&str>,
        )?)?;
        menu.append(&lists_menu)?;
        separator()?;
        let id = active_id(app);
        let focus = read_setting_bool(&conn, &window_key(&id, "focusMode"), false);
        let pin = read_setting_bool(&conn, &window_key(&id, "alwaysOnTop"), false);
        check("tray_mode_focus", tr("专注模式", "Focus mode"), focus)?;
        check("tray_mode_manage", tr("完整模式", "Full mode"), !focus)?;
        check("tray_always_on_top", tr("窗口置顶", "Always on top"), pin)?;
        separator()?;
        append("tray_quit", tr("退出", "Quit"))
    };
    build().map_err(|e| e.to_string())?;
    Ok(menu)
}

fn rebuild_tray<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        tray.set_menu(Some(tray_menu(app)?))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn apply_setting<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    key: &str,
    value: bool,
) -> Result<(), String> {
    set_widget_bool(app, id, key, value)?;
    if let Some(window) = app.get_webview_window(&label(id)) {
        if key == "alwaysOnTop" {
            window.set_always_on_top(value).map_err(|e| e.to_string())?;
        }
        let _ = app.emit_to(
            window.label(),
            SETTINGS_UPDATED_EVENT,
            serde_json::json!({"source": "rust", "ts": now_ms()}),
        );
    }
    rebuild_tray(app)
}

pub(crate) fn toggle_setting<R: Runtime>(app: &AppHandle<R>, key: &str) -> Result<(), String> {
    let id = active_id(app);
    let current = read_setting_bool(&lists::db(app)?, &window_key(&id, key), false);
    apply_setting(app, &id, key, !current)
}

fn request_list_dialog<R: Runtime>(
    app: &AppHandle<R>,
    request: ListDialogRequest,
) -> Result<(), String> {
    let id = active_id(app);
    let label = label(&id);
    show(app, &id, false)?;
    if read_setting_bool(&lists::db(app)?, &window_key(&id, "focusMode"), false) {
        apply_setting(app, &id, "focusMode", false)?;
    }
    *app.state::<WidgetState>()
        .list_dialog_request
        .lock()
        .unwrap() = Some((label.clone(), request));
    app.emit_to(label, LIST_DIALOG_EVENT, ())
        .map_err(|e| e.to_string())
}

pub(crate) fn on_tray_menu<R: Runtime>(app: &AppHandle<R>, event: &str) -> Result<(), String> {
    match event {
        "tray_quit" => {
            app.exit(0);
            Ok(())
        }
        "tray_show" => restore_visible(app, true),
        "tray_new_list" => request_list_dialog(app, ListDialogRequest::Create),
        "tray_delete_list" => request_list_dialog(app, ListDialogRequest::Delete),
        "tray_mode_focus" => apply_setting(app, &active_id(app), "focusMode", true),
        "tray_mode_manage" => apply_setting(app, &active_id(app), "focusMode", false),
        "tray_always_on_top" => toggle_setting(app, "alwaysOnTop"),
        _ => {
            if let Some(id) = event.strip_prefix("tray_list_") {
                show(app, id, false).inspect_err(|_| {
                    let _ = rebuild_tray(app);
                })?;
            }
            Ok(())
        }
    }
}

pub(crate) fn refresh_lists<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let conn = lists::db(app)?;
    let chinese = is_zh(&conn);
    let lists = lists::read_lists(&conn).map_err(lists::db_error)?;
    for (label, window) in app.webview_windows() {
        if let Some(id) = list_id(&label) {
            if let Some(list) = lists.iter().find(|list| list.id == id && !list.deleted) {
                let _ = window.set_title(list_title(list, chinese));
            } else {
                let _ = window.destroy();
            }
        }
    }
    let _ = app.emit(lists::LISTS_EVENT, ());
    rebuild_tray(app)
}

pub(crate) fn schedule_list_refresh<R: Runtime>(app: &AppHandle<R>) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Err(error) = refresh_lists(&handle) {
            eprintln!("[LiteNote] 更新清单窗口失败: {error}");
        }
    });
}

pub(crate) fn schedule_visibility_refresh<R: Runtime>(app: &AppHandle<R>, changed_ids: Vec<String>) {
    if changed_ids.is_empty() {
        return;
    }
    schedule_action(app, move |app| {
        let lists = lists::read_lists(&lists::db(app)?).map_err(lists::db_error)?;
        for list in lists.iter().filter(|list| !list.deleted && changed_ids.contains(&list.id)) {
            let Some(state) = list.visibility else { continue };
            let window = app.get_webview_window(&label(&list.id));
            if state.hidden {
                if let Some(window) = window {
                    window.hide().map_err(|error| error.to_string())?;
                }
            } else if !window.is_some_and(|window| window.is_visible().unwrap_or(false)) {
                display(app, list, false, false)?;
            }
        }
        rebuild_tray(app)
    });
}

#[tauri::command]
pub(crate) fn hide_widget_window(window: WebviewWindow) -> Result<(), String> {
    hide(&window)
}

#[tauri::command]
pub(crate) fn set_focus_mode(window: WebviewWindow, enabled: bool) -> Result<(), String> {
    apply_setting(
        window.app_handle(),
        list_id(window.label()).ok_or("当前窗口不是待办清单")?,
        "focusMode",
        enabled,
    )
}

#[tauri::command]
pub(crate) fn set_always_on_top(window: WebviewWindow, enabled: bool) -> Result<(), String> {
    apply_setting(
        window.app_handle(),
        list_id(window.label()).ok_or("当前窗口不是待办清单")?,
        "alwaysOnTop",
        enabled,
    )
}

#[tauri::command]
pub(crate) fn take_list_dialog_request(window: WebviewWindow) -> Option<ListDialogRequest> {
    let state = window.state::<WidgetState>();
    let mut pending = state.list_dialog_request.lock().unwrap();
    if pending
        .as_ref()
        .is_some_and(|(label, _)| label == window.label())
    {
        return pending.take().map(|(_, request)| request);
    }
    None
}

#[tauri::command]
pub(crate) fn update_tray_locale(app: AppHandle, chinese: bool) -> Result<(), String> {
    if read_setting_bool(&lists::db(&app)?, "trayLocaleIsChinese", true) != chinese {
        set_widget_bool(&app, DEFAULT_ID, "trayLocaleIsChinese", chinese)?;
    }
    schedule_list_refresh(&app);
    Ok(())
}

#[tauri::command]
pub(crate) async fn create_todo_list(app: AppHandle, name: String) -> Result<(), String> {
    let name = lists::name(&name)?.to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let id = lists::new_id();
        lists::db(&app)?
            .execute(
                "INSERT INTO lists (id,name,updated_at) VALUES (?1,?2,?3)",
                rusqlite::params![id, name, now_ms()],
            )
            .map_err(lists::db_error)?;
        webdav::queue_sync_after_write(&app);
        let result = show(&app, &id, true);
        schedule_list_refresh(&app);
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) fn show_todo_list(app: AppHandle, list_id: String) -> Result<(), String> {
    if !lists::active(&lists::db(&app)?, &list_id).map_err(lists::db_error)? {
        return Err("清单不存在或已删除".into());
    }
    show(&app, &list_id, false)
}

#[tauri::command]
pub(crate) fn rename_todo_list(
    window: WebviewWindow,
    name: String,
    target_id: Option<String>,
) -> Result<(), String> {
    let current = list_id(window.label()).ok_or("当前窗口不是待办清单")?;
    let id = target_id.as_deref().unwrap_or(current);
    let app = window.app_handle();
    let name = lists::name(&name)?;
    let changed = lists::db(app)?
        .execute(
            "UPDATE lists SET name=?2,updated_at=MAX(?3,updated_at+1) WHERE id=?1 AND deleted=0",
            rusqlite::params![id, name, now_ms()],
        )
        .map_err(lists::db_error)?;
    if changed == 0 {
        return Err("清单不存在或已删除".into());
    }
    webdav::queue_sync_after_write(app);
    schedule_list_refresh(app);
    Ok(())
}

#[tauri::command]
pub(crate) fn move_todo(
    window: WebviewWindow,
    todo_id: String,
    target_id: String,
) -> Result<(), String> {
    let source = list_id(window.label()).ok_or("当前窗口不是待办清单")?;
    let app = window.app_handle();
    lists::move_todo_in_db(&mut lists::db(app)?, &todo_id, source, &target_id)?;
    webdav::queue_sync_after_write(app);
    lists::notify_todos(app, Some(&[source, &target_id]));
    Ok(())
}

#[tauri::command]
pub(crate) fn todo_window_at_point(
    window: WebviewWindow,
    x: i32,
    y: i32,
) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::{
            Foundation::POINT,
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::{GetAncestor, WindowFromPoint, GA_ROOT},
        };

        let source = window.hwnd().map_err(|e| e.to_string())?;
        let mut point = POINT { x, y };
        // Map the source WebView's client pixels to the desktop, then respect native z-order.
        let hit = unsafe {
            if !ClientToScreen(source, &mut point).as_bool() {
                return Err("无法获取拖放位置".into());
            }
            let child = WindowFromPoint(point);
            if child.is_invalid() {
                return Ok(None);
            }
            GetAncestor(child, GA_ROOT)
        };

        if hit == source {
            return Ok(Some(window.label().into()));
        }
        Ok(window.app_handle().webview_windows().into_iter().find_map(
            |(label, candidate)| {
                (list_id(&label).is_some() && candidate.hwnd().ok() == Some(hit)).then_some(label)
            },
        ))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, x, y);
        Ok(None)
    }
}

#[tauri::command]
pub(crate) fn delete_todo_list(
    window: WebviewWindow,
    source_id: Option<String>,
    target_id: Option<String>,
) -> Result<(), String> {
    let current = list_id(window.label()).ok_or("当前窗口不是待办清单")?;
    let source = source_id.as_deref().unwrap_or(current);
    let app = window.app_handle();
    lists::delete_list_in_db(&mut lists::db(app)?, source, target_id.as_deref())?;
    webdav::queue_sync_after_write(app);
    if let Some(target) = target_id.as_deref() {
        lists::notify_todos(app, Some(&[source, target]));
    }
    schedule_list_refresh(app);
    Ok(())
}
