use std::collections::{HashMap, VecDeque};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalRect, Runtime, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

use crate::{
    ensure_window_on_screen,
    lists::{self, TodoList, DEFAULT_ID},
    now_ms, read_setting_bool, read_setting_string, webdav, SETTINGS_UPDATED_EVENT,
};

#[cfg(target_os = "windows")]
mod snap;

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
    windows: WindowQueue,
    refresh: Mutex<RefreshState>,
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

// Keep a restored list's title reachable when another list occupies its saved spot.
fn restore_position(
    bounds: PhysicalRect<i32, u32>,
    area: PhysicalRect<i32, u32>,
    others: &[PhysicalRect<i32, u32>],
    step: i32,
) -> Option<PhysicalPosition<i32>> {
    let start = bounds.position;
    let overlaps = |p: PhysicalPosition<i32>, width, height| {
        others.iter().any(|other| {
            crate::overlaps_axis(p.x, width, other.position.x, other.size.width)
                && crate::overlaps_axis(p.y, height, other.position.y, other.size.height)
        })
    };
    let blocked = |p| overlaps(p, bounds.size.width.min(3 * step as u32), step as u32);
    if !blocked(start) {
        return None;
    }
    let max_x = area
        .position
        .x
        .saturating_add_unsigned(area.size.width.saturating_sub(bounds.size.width));
    let max_y = area
        .position
        .y
        .saturating_add_unsigned(area.size.height.saturating_sub(bounds.size.height));
    let fit = |x: i32, y: i32| {
        PhysicalPosition::new(
            x.clamp(area.position.x, max_x),
            y.clamp(area.position.y, max_y),
        )
    };
    let candidates = others.iter().flat_map(|r| {
        [
            fit(r.position.x.saturating_add_unsigned(r.size.width), start.y),
            fit(
                r.position.x.saturating_sub_unsigned(bounds.size.width),
                start.y,
            ),
            fit(start.x, r.position.y.saturating_add_unsigned(r.size.height)),
            fit(
                start.x,
                r.position.y.saturating_sub_unsigned(bounds.size.height),
            ),
        ]
    });
    candidates
        .filter(|&p| !blocked(p))
        .min_by_key(|&p| {
            let distance = p.x.abs_diff(start.x).saturating_add(p.y.abs_diff(start.y));
            (overlaps(p, bounds.size.width, bounds.size.height), distance)
        })
        .or_else(|| {
            // A crowded desktop can still accommodate staggered title bars.
            [step, -step]
                .into_iter()
                .map(|d| fit(start.x.saturating_add(d), start.y.saturating_add(d)))
                .find(|p| {
                    others
                        .iter()
                        .all(|r| p.y.abs_diff(r.position.y) >= step as u32)
                })
        })
}

fn separate_restored_list<R: Runtime>(window: &WebviewWindow<R>) -> Option<()> {
    let rect = |w: &WebviewWindow<R>| {
        Some(PhysicalRect {
            position: w.outer_position().ok()?,
            size: w.outer_size().ok()?,
        })
    };
    let monitor = window.current_monitor().ok()??;
    let others: Vec<_> = window
        .app_handle()
        .webview_windows()
        .into_iter()
        .filter(|(key, w)| {
            key != window.label()
                && list_id(key).is_some()
                && w.is_visible().unwrap_or(false)
                && !w.is_minimized().unwrap_or(false)
        })
        .filter_map(|(_, w)| rect(&w))
        .collect();
    let step = (32.0 * window.scale_factor().ok()?).round() as i32;
    let position = restore_position(rect(window)?, *monitor.work_area(), &others, step)?;
    window.set_position(position).ok()
}

#[cfg(test)]
mod restore_tests {
    use super::*;
    fn rect(x: i32, y: i32, w: u32, h: u32) -> PhysicalRect<i32, u32> {
        PhysicalRect {
            position: PhysicalPosition::new(x, y),
            size: tauri::PhysicalSize::new(w, h),
        }
    }

    #[test]
    fn leaves_clear_title_in_place() {
        let saved = rect(100, 100, 360, 620);
        assert_eq!(
            restore_position(
                saved,
                rect(0, 0, 1920, 1080),
                &[rect(100, 250, 360, 620)],
                32
            ),
            None
        );
    }

    #[test]
    fn clears_overlapping_list_on_secondary_monitor() {
        let saved = rect(-2390, 128, 615, 662);
        let other = rect(-2398, 126, 613, 850);
        assert_eq!(
            restore_position(saved, rect(-2560, 0, 2560, 1440), &[other], 48),
            Some(PhysicalPosition::new(-1785, 128))
        );
    }

    #[test]
    fn staggers_titles_on_small_screen() {
        let saved = rect(0, 0, 360, 620);
        assert_eq!(
            restore_position(saved, rect(0, 0, 400, 680), &[saved], 32),
            Some(PhysicalPosition::new(32, 32))
        );
    }
}

const WINDOW_TIMEOUT: Duration = Duration::from_secs(15);
type WindowTask = Box<dyn FnOnce() + Send>;

#[derive(Default, Clone)]
struct WindowQueue(Arc<Mutex<HashMap<String, VecDeque<WindowTask>>>>);

impl WindowQueue {
    // Only the queue bookkeeping is shared. WebView creation can block inside the OS,
    // so run one worker per busy list and bound the caller's wait, including queue time.
    fn run(
        &self,
        id: &str,
        timeout: Duration,
        work: impl FnOnce(Instant) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        let (tx, rx) = mpsc::channel();
        let task: WindowTask = Box::new(move || {
            if Instant::now() < deadline {
                let _ = tx.send(work(deadline));
            }
        });
        {
            let mut queues = self.0.lock().unwrap();
            if let Some(queue) = queues.get_mut(id) {
                queue.push_back(task);
            } else {
                queues.insert(id.into(), VecDeque::new());
                let worker = self.clone();
                let key = id.to_owned();
                if let Err(error) = std::thread::Builder::new()
                    .name("list-window".into())
                    .spawn(move || worker.drain(key, task))
                {
                    queues.remove(id);
                    return Err(error.to_string());
                }
            }
        }
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| {
                let message = format!("清单窗口 {id} 等待失败 ({timeout:?}): {error}");
                eprintln!("[LiteNote] {message}");
                message
            })?
    }

    fn drain(&self, id: String, mut task: WindowTask) {
        loop {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(task)).is_err() {
                eprintln!("[LiteNote] 清单窗口任务异常: {id}");
            }
            let mut queues = self.0.lock().unwrap();
            match queues.get_mut(&id).and_then(VecDeque::pop_front) {
                Some(next) => task = next,
                None => {
                    queues.remove(&id);
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[test]
    fn a_stalled_list_does_not_block_other_windows_or_run_expired_actions() {
        let windows = WindowQueue::default();
        let worker = windows.clone();
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let (ran, check) = mpsc::channel();
        let first = std::thread::spawn(move || {
            worker.run("first", Duration::from_secs(4), move |_| {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok(())
            })
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        windows
            .run("second", Duration::from_secs(1), |_| Ok(()))
            .unwrap();
        assert!(windows
            .run("first", Duration::from_millis(50), move |_| {
                ran.send(()).unwrap();
                Ok(())
            })
            .is_err());
        release.send(()).unwrap();
        first.join().unwrap().unwrap();
        windows
            .run("first", Duration::from_secs(1), |_| Ok(()))
            .unwrap();
        assert!(matches!(
            check.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn a_timed_out_worker_can_finish_and_release_its_queue() {
        let windows = WindowQueue::default();
        let (release, wait) = mpsc::channel();
        assert!(windows
            .run("first", Duration::from_millis(100), move |_| {
                let _ = wait.recv_timeout(Duration::from_secs(2));
                Ok(())
            })
            .is_err());
        let _ = release.send(());
        windows
            .run("first", Duration::from_secs(1), |_| Ok(()))
            .unwrap();
    }
}

fn window_job<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    work: impl FnOnce(&AppHandle<R>, &TodoList, Instant) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let handle = app.clone();
    let key = id.to_owned();
    app.state::<WidgetState>()
        .windows
        .run(id, WINDOW_TIMEOUT, move |deadline| {
            let list = get_list(&handle, &key)?;
            work(&handle, &list, deadline)
        })
}

fn display<R: Runtime>(
    app: &AppHandle<R>,
    list: &TodoList,
    focus: bool,
    cascade: bool,
    deadline: Instant,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let compact = read_setting_bool(&lists::db(app)?, &window_key(&list.id, "focusMode"), false);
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

    let restoring = list.visibility.is_some_and(|state| state.hidden);
    // Created on a worker so WebView2 can pump the main event loop during creation.
    // The plugin's ready callback is already queued before we show the window.
    if Instant::now() >= deadline {
        return Err("创建窗口超时".into());
    }
    let (send, receive) = mpsc::channel();
    let shown = window.clone();
    window
        .run_on_main_thread(move || {
            if Instant::now() >= deadline {
                let _ = send.send(Err("显示窗口超时".into()));
                return;
            }
            #[cfg(target_os = "windows")]
            if let Ok(hwnd) = shown.hwnd() {
                snap::install(hwnd, compact);
            }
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
            if shown.is_minimized().unwrap_or(false) {
                let _ = shown.unminimize();
            }
            ensure_window_on_screen(&shown);
            if restoring {
                separate_restored_list(&shown);
            }
            let result = shown
                .show()
                .map(|()| {
                    if focus {
                        let _ = shown.set_focus();
                    }
                })
                .map_err(|e| e.to_string());
            schedule_tray(shown.app_handle());
            let _ = send.send(result);
        })
        .map_err(|e| e.to_string())?;
    receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|e| format!("等待窗口显示失败: {e}"))?
}

fn persist_visibility<R: Runtime>(
    app: &AppHandle<R>,
    list: &TodoList,
    hidden: bool,
) -> Result<(), String> {
    let mut conn = lists::db(app)?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(lists::db_error)?;
    let sync = hidden || list.visibility.is_some_and(|state| state.hidden);
    if sync {
        lists::set_hidden(&tx, &list.id, hidden)?;
    }
    tx.execute(
        "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        rusqlite::params![window_key(&list.id, "widgetVisible"), if hidden { "false" } else { "true" }],
    ).map_err(lists::db_error)?;
    tx.commit().map_err(lists::db_error)?;
    if sync {
        webdav::queue_sync_after_write(app);
    }
    Ok(())
}

fn show<R: Runtime>(app: &AppHandle<R>, id: &str, cascade: bool) -> Result<(), String> {
    window_job(app, id, move |app, list, deadline| {
        display(app, list, true, cascade, deadline)?;
        persist_visibility(app, list, false)
    })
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
                && list
                    .visibility
                    .map(|state| !state.hidden)
                    .unwrap_or_else(|| {
                        read_setting_bool(
                            &conn,
                            &window_key(&list.id, "widgetVisible"),
                            list.id == DEFAULT_ID,
                        )
                    })
        })
        .collect();
    if visible.is_empty() && fallback {
        return show(app, DEFAULT_ID, false);
    }
    for (index, list) in visible.iter().enumerate() {
        if let Err(error) = window_job(app, &list.id, move |app, current, deadline| {
            if !current.visibility.is_some_and(|v| v.hidden) {
                display(app, current, index == 0, false, deadline)?;
            }
            Ok(())
        }) {
            eprintln!("[LiteNote] 恢复清单 {} 失败: {error}", list.id);
        }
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
        // The window-state plugin tracks move/resize events and flushes on exit.
        for window in visible {
            let _ = window.hide();
        }
        schedule_tray(&handle);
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
    let window = window.clone();
    let app = window.app_handle().clone();
    window_job(&app, id, move |app, list, _| {
        // Persist before hiding so a failed write leaves the list accessible.
        persist_visibility(app, list, true)?;
        window.hide().map_err(|e| e.to_string())?;
        schedule_tray(app);
        Ok(())
    })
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
            schedule_tray(app);
        }
        #[cfg(target_os = "windows")]
        WindowEvent::Focused(false) => {
            *app.state::<WidgetState>().last_blur.lock().unwrap() = Some(Instant::now());
        }
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            if let Some(w) = app.get_webview_window(window.label()) {
                schedule_action(app, move |_| hide(&w));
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
        #[cfg(target_os = "windows")]
        if key == "focusMode" {
            let shown = window.clone();
            let _ = window.run_on_main_thread(move || {
                if let Ok(hwnd) = shown.hwnd() {
                    snap::install(hwnd, value);
                }
            });
        }
        if key == "alwaysOnTop" {
            window.set_always_on_top(value).map_err(|e| e.to_string())?;
        }
        let _ = app.emit_to(
            window.label(),
            SETTINGS_UPDATED_EVENT,
            serde_json::json!({"source": "rust", "ts": now_ms()}),
        );
    }
    schedule_tray(app);
    Ok(())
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
        "tray_show" => restore_visible(app, true),
        "tray_new_list" => request_list_dialog(app, ListDialogRequest::Create),
        "tray_delete_list" => request_list_dialog(app, ListDialogRequest::Delete),
        "tray_mode_focus" => apply_setting(app, &active_id(app), "focusMode", true),
        "tray_mode_manage" => apply_setting(app, &active_id(app), "focusMode", false),
        "tray_always_on_top" => toggle_setting(app, "alwaysOnTop"),
        _ => {
            if let Some(id) = event.strip_prefix("tray_list_") {
                show(app, id, false).inspect_err(|_| {
                    schedule_tray(app);
                })?;
            }
            Ok(())
        }
    }
}

fn refresh_lists<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let windows = app.webview_windows();
    let conn = lists::db(app)?;
    let chinese = is_zh(&conn);
    let lists = lists::read_lists(&conn).map_err(lists::db_error)?;
    for (label, window) in windows {
        if let Some(id) = list_id(&label) {
            if let Some(list) = lists.iter().find(|list| list.id == id && !list.deleted) {
                let _ = window.set_title(list_title(list, chinese));
            } else {
                let _ = window.destroy();
            }
        }
    }
    let _ = app.emit(lists::LISTS_EVENT, ());
    Ok(())
}

#[derive(Default)]
struct RefreshState {
    running: bool,
    tray: bool,
    lists: bool,
}

// Merge bursts from focus changes and sync. Never hold the mutex across Tauri calls.
fn schedule_refresh<R: Runtime>(app: &AppHandle<R>, lists: bool) {
    let state = app.state::<WidgetState>();
    let mut pending = state.refresh.lock().unwrap();
    pending.tray = true;
    pending.lists |= lists;
    if pending.running {
        return;
    }
    pending.running = true;
    drop(pending);
    schedule_action(app, |app| {
        let state = app.state::<WidgetState>();
        loop {
            let lists = {
                let mut pending = state.refresh.lock().unwrap();
                if !pending.tray {
                    pending.running = false;
                    return Ok(());
                }
                pending.tray = false;
                std::mem::take(&mut pending.lists)
            };
            if lists {
                if let Err(error) = refresh_lists(app) {
                    eprintln!("[LiteNote] 更新清单失败: {error}");
                }
            }
            if let Err(error) = rebuild_tray(app) {
                eprintln!("[LiteNote] 更新托盘失败: {error}");
            }
        }
    });
}

fn schedule_tray<R: Runtime>(app: &AppHandle<R>) {
    schedule_refresh(app, false);
}

pub(crate) fn schedule_list_refresh<R: Runtime>(app: &AppHandle<R>) {
    schedule_refresh(app, true);
}

pub(crate) fn schedule_visibility_refresh<R: Runtime>(
    app: &AppHandle<R>,
    changed_ids: Vec<String>,
) {
    for id in changed_ids {
        schedule_action(app, move |app| {
            window_job(app, &id, |app, list, deadline| {
                let Some(state) = list.visibility else {
                    return Ok(());
                };
                let window = app.get_webview_window(&label(&list.id));
                if state.hidden {
                    if let Some(window) = window {
                        window.hide().map_err(|error| error.to_string())?;
                        schedule_tray(app);
                    }
                } else if !window.is_some_and(|window| window.is_visible().unwrap_or(false)) {
                    display(app, list, false, false, deadline)?;
                }
                Ok(())
            })
        });
    }
}

#[tauri::command]
pub(crate) async fn hide_widget_window(window: WebviewWindow) -> Result<(), String> {
    crate::background(move || hide(&window)).await
}

#[tauri::command]
pub(crate) async fn set_focus_mode(window: WebviewWindow, enabled: bool) -> Result<(), String> {
    crate::background(move || {
        apply_setting(
            window.app_handle(),
            list_id(window.label()).ok_or("当前窗口不是待办清单")?,
            "focusMode",
            enabled,
        )
    })
    .await
}

#[tauri::command]
pub(crate) async fn set_always_on_top(window: WebviewWindow, enabled: bool) -> Result<(), String> {
    crate::background(move || {
        apply_setting(
            window.app_handle(),
            list_id(window.label()).ok_or("当前窗口不是待办清单")?,
            "alwaysOnTop",
            enabled,
        )
    })
    .await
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
pub(crate) async fn update_tray_locale(app: AppHandle, chinese: bool) -> Result<(), String> {
    crate::background(move || {
        if read_setting_bool(&lists::db(&app)?, "trayLocaleIsChinese", true) != chinese {
            set_widget_bool(&app, DEFAULT_ID, "trayLocaleIsChinese", chinese)?;
        }
        schedule_list_refresh(&app);
        Ok(())
    })
    .await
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
pub(crate) async fn show_todo_list(app: AppHandle, list_id: String) -> Result<(), String> {
    // A hidden list may have no WebView after restart. Creation needs the UI thread free.
    tauri::async_runtime::spawn_blocking(move || show(&app, &list_id, false))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn rename_todo_list(
    window: WebviewWindow,
    name: String,
    target_id: Option<String>,
) -> Result<(), String> {
    crate::background(move || {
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
    })
    .await
}

#[tauri::command]
pub(crate) async fn move_todo(
    window: WebviewWindow,
    todo_id: String,
    target_id: String,
) -> Result<(), String> {
    crate::background(move || {
        let source = list_id(window.label()).ok_or("当前窗口不是待办清单")?;
        let app = window.app_handle();
        lists::move_todo_in_db(&mut lists::db(app)?, &todo_id, source, &target_id)?;
        webdav::queue_sync_after_write(app);
        lists::notify_todos(app, Some(&[source, &target_id]));
        Ok(())
    })
    .await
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
        Ok(window
            .app_handle()
            .webview_windows()
            .into_iter()
            .find_map(|(label, candidate)| {
                (list_id(&label).is_some() && candidate.hwnd().ok() == Some(hit)).then_some(label)
            }))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, x, y);
        Ok(None)
    }
}

#[tauri::command]
pub(crate) async fn delete_todo_list(
    window: WebviewWindow,
    source_id: Option<String>,
    target_id: Option<String>,
) -> Result<(), String> {
    crate::background(move || {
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
    })
    .await
}
