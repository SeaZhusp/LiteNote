use std::fs;
use std::path::Path;
use std::time::Duration;

use chrono::{Datelike, TimeDelta, Timelike, Months, NaiveDate, DateTime};
use rusqlite::Connection;
use tauri::{
    image::Image,
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, LogicalPosition, Manager, PhysicalPosition, PhysicalRect, RunEvent, Runtime,
    WebviewUrl, WebviewWindowBuilder,
};
#[cfg(target_os = "macos")]
use tauri::{ActivationPolicy, TitleBarStyle};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_window_state::StateFlags;

mod lists;
mod todo_appearance;
mod webdav;
mod widget_windows;

/// 背景提醒轮询间隔
const REMINDER_POLL_INTERVAL_SECS: u64 = 30;

/// 持久化窗口位置/大小（不含可见性，避免上次隐藏后被恢复成隐藏态导致「启动打不开」）
fn window_persist_flags() -> StateFlags {
    StateFlags::SIZE | StateFlags::POSITION
}

pub(crate) const SETTINGS_UPDATED_EVENT: &str = "litenote-settings-updated";

/// 循环待办：根据当前截止时间和规则计算下一次截止时间戳
fn compute_next_due(current_due_ms: i64, recurrence_type: &str, config: &str) -> Option<i64> {
    use std::collections::HashMap;

    if current_due_ms <= 0 || recurrence_type == "none" {
        return None;
    }

    let cfg: HashMap<String, serde_json::Value> = serde_json::from_str(config).ok()?;
    let interval = cfg.get("interval").and_then(|v| v.as_i64()).unwrap_or(1).max(1);

    // 毫秒 → NaiveDateTime（注意：前端存储的 due_date 是「本地时间」毫秒戳，
    // 必须用 naive_local() 解析，才能与前端 computeNextDueDate 的 new Date(ms) 保持一致。
    // 若用 naive_utc() 会把本地时间误当 UTC，导致每月/每日的 day/hour 整体偏移。）
    let dt = match DateTime::from_timestamp(current_due_ms / 1000, 0) {
        Some(dt) => dt.naive_local(),
        None => return None,
    };

    let next_dt = match recurrence_type {
        "daily" => {
            dt + TimeDelta::days(interval)
        }
        "weekly" => {
            let days: Vec<i64> = cfg.get("days")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_i64()).collect())
                .unwrap_or_default();

            if days.is_empty() {
                dt + TimeDelta::weeks(interval as i64)
            } else {
                let current_wday = dt.weekday().num_days_from_sunday() as i64;
                let mut sorted = days.clone();
                sorted.sort();

                let next_day = sorted.iter().find(|&&d| d > current_wday);
                let offset_days = match next_day {
                    Some(&nd) => nd - current_wday,
                    None => {
                        let weeks_offset = (interval - 1) * 7;
                        (7 - current_wday) + sorted[0] + weeks_offset
                    }
                };
                dt + TimeDelta::days(offset_days)
            }
        }
        "monthly" => {
            // 多选日期：优先 daysOfMonth，回退 dayOfMonth
            let mut days: Vec<i64> = if let Some(arr) = cfg.get("daysOfMonth").and_then(|v| v.as_array()) {
                arr.iter().filter_map(|x| x.as_i64()).collect()
            } else if let Some(d) = cfg.get("dayOfMonth").and_then(|v| v.as_i64()) {
                vec![d]
            } else {
                vec![dt.day() as i64]
            };
            days.sort_unstable();
            days.dedup();

            let current_day = dt.day() as i64;
            // 先在「当前月」找下一个更大的日期
            if let Some(&nd) = days.iter().find(|&&d| d > current_day) {
                let max_day = dt.date().num_days_in_month() as i64;
                let target_day = nd.min(max_day).max(1);
                let target_date = NaiveDate::from_ymd_opt(dt.year(), dt.month(), target_day as u32)?;
                let candidate = target_date.and_hms_opt(dt.hour(), dt.minute(), dt.second())?;
                if candidate > dt {
                    candidate
                } else {
                    // 退化：跨月处理
                    monthly_next(dt, interval, &days)?
                }
            } else {
                monthly_next(dt, interval, &days)?
            }
        }
        _ => return None,
    };

    Some(next_dt.and_utc().timestamp_millis())
}

/// 每月多选：当前月已无更大日期时，跨 interval 个月取列表最小值
fn monthly_next(dt: chrono::NaiveDateTime, interval: i64, days: &[i64]) -> Option<chrono::NaiveDateTime> {
    let mut y = dt.year();
    let mut m = dt.month() as i32 + interval as i32;
    while m > 12 {
        m -= 12;
        y += 1;
    }
    let max_day = NaiveDate::from_ymd_opt(y, m as u32, 1)
        .and_then(|d| d.checked_add_months(Months::new(1)))
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(31);
    let target_day = (days[0] as u32).min(max_day).max(1);
    let target_date = NaiveDate::from_ymd_opt(y, m as u32, target_day)?;
    target_date.and_hms_opt(dt.hour(), dt.minute(), dt.second())
}


/// 检查并自动推进循环待办（过期时间滚动到下一轮）
fn advance_recurring_todos(conn: &Connection, now_ms: i64) -> bool {
    // 先用块作用域收集结果以释放 conn 借用
    let rows: Vec<(String, i64, String, String)> = {
        let mut stmt = match conn.prepare(
            "SELECT id, due_date, recurrence_type, recurrence_config FROM todos WHERE is_recurring = 1 AND due_date > 0 AND due_date < ?1",
        ) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[LiteNote] 循环推进查询失败: {e}");
                return false;
            }
        };

        let mapped = match stmt.query_map(rusqlite::params![now_ms], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        }) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("[LiteNote] 循环推进查询失败: {e}");
                return false;
            }
        };

        mapped.filter_map(|r| r.ok()).collect()
    }; // stmt 在此释放，conn 借用结束

    let mut changed = false;
    for (id, due_date, rec_type, rec_config) in &rows {
        if let Some(next_due) = compute_next_due(*due_date, rec_type, rec_config) {
            match conn.execute(
                "UPDATE todos SET due_date = ?2, reminded = 0, update_time = MAX(?3,update_time+1)
                 WHERE id = ?1 AND due_date = ?4 AND is_recurring = 1
                   AND recurrence_type = ?5 AND recurrence_config = ?6",
                rusqlite::params![id, next_due, now_ms, due_date, rec_type, rec_config],
            ) {
                Ok(count) => changed |= count > 0,
                Err(e) => eprintln!("[LiteNote] 循环推进更新失败 (id={id}): {e}"),
            }
        }
    }
    changed
}

/// 与前端 `tauri-plugin-sql` 一致：数据库位于 app_config_dir/litenote.db
pub(crate) fn litenote_db_path<R: Runtime>(app: &AppHandle<R>) -> Option<std::path::PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join("litenote.db"))
}

fn todos_table_exists(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='todos' LIMIT 1",
        [],
        |_| Ok(()),
    )
    .is_ok()
}

/// 待办行的最小字段集合（Rust 端开窗所需）
struct ReminderRow {
    id: String,
    text: String,
    due_date: i64,
}

/// 查询到当前应当弹出提醒的待办
/// - 命中条件：due_date > 0 且 due_date <= now + advance_ms 且 reminded = 0
///   即「距离到期不足 advance_ms 即触发」。注意 advance_ms 只参与一次比较，
///   不可用 `due_date - advance_ms <= now + advance_ms`，那样会变成 2 倍提前量。
fn query_due_reminders(conn: &Connection, now: i64, advance_ms: i64) -> Vec<ReminderRow> {
    let threshold = now + advance_ms;

    let mut stmt = match conn.prepare(
        "SELECT id, text, due_date \
         FROM todos \
         WHERE due_date > 0 \
           AND due_date <= ?1 \
           AND reminded = 0",
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[LiteNote] 提醒查询 SQL 准备失败: {e}");
            return Vec::new();
        }
    };

    let rows = match stmt.query_map(
        rusqlite::params![threshold],
        |row| {
            Ok(ReminderRow {
                id: row.get(0)?,
                text: row.get(1)?,
                due_date: row.get(2)?,
            })
        },
    ) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[LiteNote] 提醒查询失败: {e}");
            return Vec::new();
        }
    };

    rows.filter_map(|r| r.ok()).collect()
}

/// 标记某条待办「本轮已提醒」，避免同一周期内重复弹
fn mark_reminded(conn: &Connection, id: &str) {
    if let Err(e) = conn.execute(
        "UPDATE todos SET reminded = 1 WHERE id = ?1",
        rusqlite::params![id],
    ) {
        eprintln!("[LiteNote] 标记已提醒失败 (id={}): {e}", id);
    }
}

/// 计算窗口显示位置：屏幕右上角（钉钉式），距离右边 16px、顶部 60px
///
/// 拿不到 monitor 信息时退回到左上 (60, 60)。
fn compute_reminder_position<R: Runtime>(app: &AppHandle<R>) -> (f64, f64) {
    // 默认右上角，跨平台安全值
    let win_w = 380.0_f64;
    let margin_right = 16.0_f64;
    let margin_top = 60.0_f64;

    if let Ok(Some(monitor)) = app.primary_monitor() {
        let size = monitor.size();
        let scale = monitor.scale_factor();
        let lw = size.width as f64 / scale;
        // 屏幕宽减去弹窗宽再减右边距；不低于 0
        let x = (lw - win_w - margin_right).max(0.0);
        return (x, margin_top);
    }
    (60.0, 60.0)
}

/// 格式化通知正文：`待办内容 —— 还有 X 分钟到期`
fn format_due_text(text: &str, due_date_ms: i64, now_ms: i64) -> String {
    if due_date_ms <= 0 {
        return text.to_string();
    }
    let diff_ms = due_date_ms - now_ms;
    let abs_ms = diff_ms.abs();
    let total_min = abs_ms / 60_000;

    let time_part = if abs_ms < 30_000 {
        "已到截止时间".to_string()
    } else if diff_ms > 0 {
        if total_min < 60 {
            format!("还有 {} 分钟到期", total_min)
        } else {
            let h = total_min / 60;
            let m = total_min % 60;
            if m == 0 {
                format!("还有 {} 小时到期", h)
            } else {
                format!("还有 {} 小时 {} 分钟到期", h, m)
            }
        }
    } else {
        if total_min < 60 {
            format!("已逾期 {} 分钟", total_min)
        } else {
            let h = total_min / 60;
            let m = total_min % 60;
            if m == 0 {
                format!("已逾期 {} 小时", h)
            } else {
                format!("已逾期 {} 小时 {} 分钟", h, m)
            }
        }
    };
    format!("{} —— {}", text, time_part)
}

/// 从 settings 表读取 reminderMode 配置，默认 "popup"
fn read_reminder_mode(conn: &Connection) -> String {
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings' LIMIT 1",
            [],
            |_| Ok(()),
        )
        .is_ok();
    if !has_table {
        return "popup".to_string();
    }
    conn.query_row(
        "SELECT value FROM settings WHERE key = 'reminderMode'",
        [],
        |row| row.get::<_, String>(0),
    )
    .unwrap_or_else(|_| "popup".to_string())
}

/// 从 settings 表读取提醒提前量（分钟），默认 15
fn read_remind_advance_min(conn: &Connection) -> i64 {
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings' LIMIT 1",
            [],
            |_| Ok(()),
        )
        .is_ok();
    if !has_table {
        return 15;
    }
    let raw: String = match conn.query_row(
        "SELECT value FROM settings WHERE key = 'remindAdvanceMin'",
        [],
        |row| row.get::<_, String>(0),
    ) {
        Ok(v) => v,
        Err(_) => return 15,
    };
    // 前端 saveSetting 对数字用 JSON.stringify 存储（如 "15"，带引号），
    // 去掉首尾引号再解析，否则 parse::<i64>() 会失败而回退默认值。
    let trimmed = raw.trim().trim_matches('"');
    trimmed
        .parse::<i64>()
        .ok()
        .map(|m| m.clamp(1, 1440))
        .unwrap_or(15)
}

/// 统一打开数据库连接并启用 WAL + busy_timeout，降低与前端 tauri-plugin-sql
/// 及 webdav 模块并发访问同一文件时的锁竞争。
pub(crate) fn open_db(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("打开 DB 失败: {e}"))?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(|e| format!("设置 DB 超时失败: {e}"))?;
    Ok(conn)
}

pub(crate) fn read_setting_string(conn: &Connection, key: &str, default: &str) -> String {
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings' LIMIT 1",
            [],
            |_| Ok(()),
        )
        .is_ok();
    if !has_table {
        return default.to_string();
    }
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        [key],
        |row| row.get::<_, String>(0),
    )
    .unwrap_or_else(|_| default.to_string())
}

pub(crate) fn read_setting_bool(conn: &Connection, key: &str, default: bool) -> bool {
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings' LIMIT 1",
            [],
            |_| Ok(()),
        )
        .is_ok();
    if !has_table {
        return default;
    }
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        [key],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|v| serde_json::from_str::<bool>(&v).ok())
    .unwrap_or(default)
}

/// 创建并展示一条独立提醒弹窗（置顶 / 不可被主窗口遮挡）
fn show_reminder_window<R: Runtime>(app: &AppHandle<R>, row: &ReminderRow) {
    let label = format!("reminder-{}", row.id);

    if let Some(existing) = app.get_webview_window(&label) {
        let _ = existing.unminimize();
        let _ = existing.show();
        return;
    }

    let text_param = urlencoding_simple(&row.text);
    let url = format!(
        "index.html?window=reminder&todoId={}&text={}&dueDate={}",
        urlencoding_simple(&row.id),
        text_param,
        row.due_date,
    );

    let (x, y) = compute_reminder_position(app);

    // 先以不可见方式创建，避免 build() 时窗口管理器将其放到屏幕中央
    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into()))
        .title("提醒")
        .inner_size(380.0, 160.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)            // 配合 WebView 透明背景，彻底去掉 1px 边
        .shadow(false)                // 卡片自带 box-shadow，不需要窗口级阴影
        .always_on_top(true)
        .skip_taskbar(true)
        .maximizable(false)
        .focused(false)               // 关键：首次弹出也不抢焦点，让用户主动点
        .visible(false);              // 先不可见，设好位置后再显示

    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(TitleBarStyle::Transparent)
        .hidden_title(true);

    let result = builder.build();

    match result {
        Ok(win) => {
            // 设好位置再显示，确保窗口出现在正确位置（屏幕右上角）
            let _ = win.set_position(LogicalPosition::new(x, y));

            // 针对不同系统进行「不抢焦点」的显示
            #[cfg(target_os = "windows")]
            {
                if let Ok(hwnd) = win.hwnd() {
                    unsafe {
                        // SW_SHOWNOACTIVATE = 4 : 显示但不激活
                        extern "system" {
                            fn ShowWindow(hwnd: isize, nCmdShow: i32) -> i32;
                        }
                        ShowWindow(hwnd.0 as isize, 4);
                    }
                } else {
                    let _ = win.show();
                }
            }

            #[cfg(target_os = "macos")]
            {
                // macOS 上 .show() 配合 focused(false) 通常不抢焦点
                let _ = win.show();
            }

            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            {
                let _ = win.show();
            }

            println!("[LiteNote] 提醒弹窗已创建: label={}", label);
        }
        Err(e) => {
            eprintln!("[LiteNote] 创建提醒弹窗失败: {e}");
        }
    }
}

/// 极简 URL 编码（不引外部 crate），仅处理中文 / 空格 / 特殊字符
fn urlencoding_simple(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

/// 检查并发送到期提醒（从 Rust 端直接操作 SQLite）
fn check_and_notify(app: &AppHandle, db_path: &std::path::Path) {
    if !db_path.exists() {
        return;
    }

    let conn = match Connection::open(db_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[LiteNote] 提醒检查：无法打开数据库: {e}");
            return;
        }
    };

    if !todos_table_exists(&conn) {
        return;
    }

    // 读取用户设置的提醒方式与提前量
    let reminder_mode = read_reminder_mode(&conn);
    let advance_ms = read_remind_advance_min(&conn) * 60 * 1000;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;

    // 1. 提醒检查
    let rows = query_due_reminders(&conn, now, advance_ms);
    if !rows.is_empty() {
        println!(
            "[LiteNote] 发现 {} 条待办需要提醒 (mode={})",
            rows.len(),
            reminder_mode
        );
        for row in &rows {
            match reminder_mode.as_str() {
                "system" => {
                    // 系统通知：使用 tauri-plugin-notification
                    let body = format_due_text(&row.text, row.due_date, now);
                    if let Err(e) = app
                        .notification()
                        .builder()
                        .title("LiteNote 提醒")
                        .body(&body)
                        .show()
                    {
                        eprintln!("[LiteNote] 发送系统通知失败: {e}");
                    } else {
                        println!(
                            "[LiteNote] 系统通知已发送: label={}",
                            row.id
                        );
                    }
                }
                _ => {
                    // 默认弹窗
                    show_reminder_window(app, row);
                }
            }
            mark_reminded(&conn, &row.id);
        }
    }

    // 2. 循环待办自动推进
    if advance_recurring_todos(&conn, now) {
        webdav::queue_sync_after_write(app);
        lists::notify_todos(app, None);
    }
}

// ──────────────── 前端调用的 Tauri Commands ────────────────

/// Run synchronous SQLite/file work outside both the UI and async executor threads.
async fn background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// 提醒窗口中的用户操作
/// - action = "snooze": 延后 delayMinutes 分钟，关闭弹窗
/// - action = "close" : 仅关闭弹窗（「我知道了」/×，不修改数据）
#[tauri::command]
async fn reminder_action(
    app: AppHandle,
    todo_id: String,
    action: String,
    delay_minutes: Option<i64>,
) -> Result<(), String> {
    background(move || {
        let conn = lists::db(&app)?;

        match action.as_str() {
            "snooze" => {
                let delay = delay_minutes.unwrap_or(5).max(1);
                // 在原有截止时间基础上叠加，不是从「现在」计算
                let current_due: i64 = conn
                    .query_row(
                        "SELECT due_date FROM todos WHERE id = ?1",
                        rusqlite::params![todo_id],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);
                let new_due = if current_due > 0 {
                    current_due + delay * 60_000
                } else {
                    now_ms() + delay * 60_000
                };
                let changed = conn.execute(
                    "UPDATE todos SET due_date = ?2, reminded = 0, update_time = MAX(?3,update_time+1) WHERE id = ?1",
                    rusqlite::params![todo_id, new_due, now_ms()],
                )
                .map_err(|e| format!("更新失败: {e}"))?;
                if changed > 0 {
                    webdav::queue_sync_after_write(&app);
                }
            }
            "close" => {
                // 「我知道了」/× 关闭弹窗，标记本轮已提醒
                conn.execute(
                    "UPDATE todos SET reminded = 1 WHERE id = ?1",
                    rusqlite::params![todo_id],
                )
                .map_err(|e| format!("更新失败: {e}"))?;
            }
            other => {
                return Err(format!("未知 action: {other}"));
            }
        }

        if let Ok(list_id) = conn.query_row(
            "SELECT list_id FROM todos WHERE id=?1", [&todo_id], |row| row.get::<_, String>(0),
        ) {
            lists::notify_todos(&app, Some(&[&list_id]));
        }
        // 让前端自己 close 窗口，Rust 不动（避免 macOS 唤起主窗口）
        Ok(())
    })
    .await
}

/// 重新注册全局快捷键（前端修改快捷键设置后调用）
#[tauri::command]
async fn update_shortcuts(app: AppHandle) -> Result<(), String> {
    static REGISTRATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = REGISTRATION.lock().await;
    background(move || {
        app.global_shortcut()
            .unregister_all()
            .map_err(|e| format!("取消注册快捷键失败: {e}"))?;
        register_all_shortcuts(&app)
    })
    .await
}

// Serialize changes to the shared wallpaper directory across list windows.
static WALLPAPER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 将用户选择的背景图片复制到应用数据目录（background/wallpaper.<ext>），
/// 返回复制后的绝对路径。前端把该路径存入设置，避免把大图以 base64 写进 DB 字段。
#[tauri::command]
async fn save_background_image(app: AppHandle, src: String) -> Result<String, String> {
    let _guard = WALLPAPER.lock().await;
    background(move || {
        let src_path = Path::new(&src);
        if !src_path.is_file() {
            return Err("源文件不存在或不是文件".into());
        }

        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("无法获取应用数据目录: {e}"))?;
        let bg_dir = dir.join("background");
        fs::create_dir_all(&bg_dir).map_err(|e| format!("创建背景目录失败: {e}"))?;

        // 清理旧文件（扩展名可能不同）
        if let Ok(entries) = fs::read_dir(&bg_dir) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }

        let ext = src_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_else(|| "png".to_string());
        let dest = bg_dir.join(format!("wallpaper.{ext}"));

        fs::copy(src_path, &dest).map_err(|e| format!("复制背景图片失败: {e}"))?;

        Ok(dest.to_string_lossy().to_string())
    })
    .await
}

/// 读取已落盘的背景图片并返回 DataURL，供前端在 CSS 中直接渲染。
/// 数据库只存路径，避免把大图 base64 写进设置字段。
#[tauri::command]
async fn read_background_image(path: String) -> Result<String, String> {
    let _guard = WALLPAPER.lock().await;
    background(move || {
        let p = Path::new(&path);
        if !p.is_file() {
            return Err("背景图片文件不存在".into());
        }
        let bytes = fs::read(p).map_err(|e| format!("读取背景图片失败: {e}"))?;
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_else(|| "png".to_string());
        let mime = match ext.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "bmp" => "image/bmp",
            "svg" => "image/svg+xml",
            _ => "image/png",
        };
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Ok(format!("data:{mime};base64,{b64}"))
    })
    .await
}

/// 删除已保存的背景图片目录（用户清除背景时调用）。
#[tauri::command]
async fn clear_background_image(app: AppHandle) -> Result<(), String> {
    let _guard = WALLPAPER.lock().await;
    background(move || {
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("无法获取应用数据目录: {e}"))?;
        let bg_dir = dir.join("background");
        if bg_dir.is_dir() {
            let _ = fs::remove_dir_all(&bg_dir);
        }
        Ok(())
    })
    .await
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// 通过 AppHandle 读取布尔设置（供 webdav 模块使用）
pub(crate) fn read_setting_bool_app<R: Runtime>(app: &AppHandle<R>, key: &str, default: bool) -> bool {
    let Some(db_path) = litenote_db_path(app) else {
        return default;
    };
    if !db_path.exists() {
        return default;
    }
    let Ok(conn) = open_db(&db_path) else {
        return default;
    };
    read_setting_bool(&conn, key, default)
}

/// 通过 AppHandle 读取字符串设置（供 webdav 模块使用）
pub(crate) fn read_setting_string_app<R: Runtime>(
    app: &AppHandle<R>,
    key: &str,
    default: &str,
) -> String {
    let Some(db_path) = litenote_db_path(app) else {
        return default.to_string();
    };
    if !db_path.exists() {
        return default.to_string();
    }
    let Ok(conn) = open_db(&db_path) else {
        return default.to_string();
    };
    read_setting_string(&conn, key, default)
}

/// 从 settings 表读取快捷键配置并注册全局快捷键（空字符串 = 不注册）
fn register_all_shortcuts<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let conn = lists::db(app)?;
    let toggle_window = read_setting_string(&conn, "shortcutToggleWindow", "CmdOrCtrl+Shift+L");
    let mut errors: Vec<String> = Vec::new();

    if !toggle_window.is_empty() {
        let handle = app.clone();
        if let Err(e) = app.global_shortcut().on_shortcut(
            toggle_window.as_str(),
            move |_app, _shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    widget_windows::schedule_action(&handle, widget_windows::toggle_visible);
                }
            },
        ) {
            errors.push(format!("{toggle_window}: {e}"));
        }
    }

    // Windows 上由获得焦点的清单窗口处理专注模式和置顶快捷键。
    #[cfg(not(target_os = "windows"))]
    for (setting, default, action) in [
        ("shortcutFocusMode", "CmdOrCtrl+Shift+F", "focusMode"),
        ("shortcutPin", "CmdOrCtrl+Shift+P", "alwaysOnTop"),
    ] {
        let shortcut = read_setting_string(&conn, setting, default);
        if !shortcut.is_empty() {
            if let Err(e) = app.global_shortcut().on_shortcut(
                shortcut.as_str(),
                move |app, _shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        widget_windows::schedule_action(app, move |app| widget_windows::toggle_setting(app, action));
                    }
                },
            ) {
                errors.push(format!("{shortcut}: {e}"));
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("注册快捷键失败: {}", errors.join("; ")))
    }
}

/// 启动 Rust 端后台提醒轮询（独立于前端，确保 macOS 上窗口隐藏时也能可靠提醒）
fn start_rust_reminder_poll(app: &AppHandle) {
    let handle = app.clone();

    // 获取数据库路径（与 plugin-sql 的 app_config_dir 保持一致）
    let db_path = match litenote_db_path(app) {
        Some(p) => p,
        None => {
            eprintln!("[LiteNote] 无法获取应用配置目录");
            return;
        }
    };

    println!(
        "[LiteNote] 启动 Rust 端提醒轮询，数据库路径: {}",
        db_path.display()
    );

    tauri::async_runtime::spawn(async move {
        // 延迟 5 秒后首次检查，之后每 30 秒一次
        tokio::time::sleep(Duration::from_secs(5)).await;

        let mut interval =
            tokio::time::interval(Duration::from_secs(REMINDER_POLL_INTERVAL_SECS));
        // 跳过第一个即时 tick
        interval.tick().await;

        loop {
            interval.tick().await;
            let db_path = db_path.clone();
            let handle = handle.clone();

            // SQLite 是阻塞操作，放到 spawn_blocking 中执行
            let _ = tokio::task::spawn_blocking(move || {
                check_and_notify(&handle, &db_path);
            })
            .await;
        }
    });
}

fn tray_image<R: Runtime>(app: &AppHandle<R>) -> Image<'static> {
    if let Some(icon) = app.default_window_icon() {
        return Image::new_owned(icon.rgba().to_vec(), icon.width(), icon.height());
    }
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for _ in 0..(32 * 32) {
        rgba.extend_from_slice(&[70u8, 140, 190, 255]);
    }
    Image::new_owned(rgba, 32, 32)
}

fn overlaps_axis(start: i32, length: u32, other_start: i32, other_length: u32) -> bool {
    let start = i64::from(start);
    let other_start = i64::from(other_start);
    length > 0
        && other_length > 0
        && start < other_start + i64::from(other_length)
        && other_start < start + i64::from(length)
}

fn fallback_window_position<'a>(
    bounds: PhysicalRect<i32, u32>,
    work_areas: impl Iterator<Item = &'a PhysicalRect<i32, u32>>,
) -> Option<PhysicalPosition<i32>> {
    let mut work_areas = work_areas.filter(|area| area.size.width > 0 && area.size.height > 0);
    let fallback = work_areas.next()?;
    let visible = std::iter::once(fallback).chain(work_areas).any(|area| {
        overlaps_axis(
            bounds.position.x,
            bounds.size.width,
            area.position.x,
            area.size.width,
        ) && overlaps_axis(
            bounds.position.y,
            bounds.size.height,
            area.position.y,
            area.size.height,
        )
    });
    if visible {
        return None;
    }

    // 窗口大于工作区时，将超出的方向对齐到工作区起点，保留可操作的顶部。
    let dx = fallback.size.width.saturating_sub(bounds.size.width) / 2;
    let dy = fallback.size.height.saturating_sub(bounds.size.height) / 2;
    Some(PhysicalPosition::new(
        fallback.position.x.saturating_add_unsigned(dx),
        fallback.position.y.saturating_add_unsigned(dy),
    ))
}

/// 保留与任意显示器工作区相交的位置，窗口离屏时优先移到主屏。
fn ensure_window_on_screen<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    let (Ok(position), Ok(size), Ok(monitors)) = (
        window.outer_position(),
        window.outer_size(),
        window.available_monitors(),
    ) else {
        return;
    };
    let primary = window.primary_monitor().ok().flatten();
    // 窗口和工作区都使用虚拟桌面的物理像素，避免混合 DPI 下的坐标偏移。
    let work_areas = primary.iter().chain(&monitors).map(|m| m.work_area());
    if let Some(position) = fallback_window_position(PhysicalRect { position, size }, work_areas) {
        let _ = window.set_position(position);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
        widget_windows::schedule_action(app, |app| widget_windows::restore_visible(app, true));
    }));
    builder
        .invoke_handler(tauri::generate_handler![
            reminder_action,
            widget_windows::hide_widget_window,
            widget_windows::set_focus_mode,
            widget_windows::set_always_on_top,
            widget_windows::take_list_dialog_request,
            widget_windows::update_tray_locale,
            widget_windows::create_todo_list,
            widget_windows::show_todo_list,
            widget_windows::rename_todo_list,
            widget_windows::delete_todo_list,
            widget_windows::move_todo,
            widget_windows::todo_window_at_point,
            update_shortcuts,
            save_background_image,
            read_background_image,
            clear_background_image,
            webdav::webdav_set_config,
            todo_appearance::set_todo_priority_appearance,
            webdav::webdav_get_config,
            webdav::webdav_test,
            webdav::webdav_queue_sync,
            webdav::webdav_sync_now,
            webdav::webdav_restore,
            webdav::webdav_status,
        ])
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_sql::Builder::new().build())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_persist_flags())
                .with_filter(|label| widget_windows::list_id(label).is_some())
                .build(),
        )
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .manage(widget_windows::WidgetState::default())
        .manage(webdav::SyncState::default())
        .on_window_event(widget_windows::on_window_event)
        .setup(|app| {
            lists::initialize(app.handle())?;

            #[cfg(target_os = "macos")]
            app.set_activation_policy(ActivationPolicy::Accessory);

            let icon = tray_image(app.handle());
            let menu = widget_windows::tray_menu(app.handle()).map_err(std::io::Error::other)?;
            let _tray = TrayIconBuilder::with_id("litenote-tray")
                .icon(icon)
                .tooltip("轻签 LiteNote")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    // Quit must not queue behind window creation or database work.
                    if event.id.as_ref() == "tray_quit" {
                        app.exit(0);
                        return;
                    }
                    widget_windows::schedule_action(app, move |app| {
                        widget_windows::on_tray_menu(app, event.id.as_ref())
                    });
                })
                .on_tray_icon_event(|tray, event| {
                    let app = tray.app_handle();
                    match event {
                        TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        } => {
                            widget_windows::schedule_action(app, |app| widget_windows::restore_visible(app, true));
                        }
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } => {
                            widget_windows::schedule_action(app, |app| widget_windows::restore_visible(app, true));
                        }
                        _ => {}
                    }
                })
                .build(app)?;

            // 启动 Rust 端后台提醒轮询（独立于前端，macOS 窗口隐藏时也能可靠运行）
            start_rust_reminder_poll(app.handle());

            // 启动 Rust 端后台 WebDAV 同步轮询
            webdav::start_webdav_sync_poll(app.handle());

            // 全局快捷键：从设置中读取配置并注册
            if let Err(e) = register_all_shortcuts(app.handle()) {
                eprintln!("[LiteNote] 全局快捷键注册失败: {e}");
            }

            widget_windows::schedule_action(app.handle(), |app| widget_windows::restore_visible(app, false));

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app_handle, event| match event {
            RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => {
                widget_windows::schedule_action(_app_handle, |app| widget_windows::restore_visible(app, true));
            }
            _ => {}
        });
}

#[cfg(test)]
mod window_placement_tests {
    use super::{fallback_window_position, PhysicalPosition, PhysicalRect};
    use tauri::PhysicalSize;

    const PRIMARY: PhysicalRect<i32, u32> = rect(0, 0, 1920, 1040);

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> PhysicalRect<i32, u32> {
        PhysicalRect {
            position: PhysicalPosition::new(x, y),
            size: PhysicalSize::new(width, height),
        }
    }

    #[test]
    fn preserves_windows_on_primary_and_secondary_monitors() {
        assert_eq!(
            fallback_window_position(rect(120, 100, 360, 620), [&PRIMARY].into_iter()),
            None
        );
        for (x, y) in [(-1920, 0), (1920, 0), (0, -1080), (0, 1080)] {
            let secondary = rect(x, y, 1920, 1040);
            let window = rect(x + 120, y + 100, 360, 620);
            assert_eq!(
                fallback_window_position(window, [&PRIMARY, &secondary].into_iter()),
                None
            );
        }
    }

    #[test]
    fn preserves_windows_at_physical_coordinates_on_mixed_dpi_monitors() {
        // 主屏 100%，左侧副屏 150%。副屏的 1920×1080 逻辑分辨率对应 2880×1620 物理像素。
        let secondary = rect(-2880, -180, 2880, 1560);
        let window = rect(-2700, -100, 540, 930);
        assert_eq!(
            fallback_window_position(window, [&PRIMARY, &secondary].into_iter()),
            None
        );
    }

    #[test]
    fn recenters_windows_after_their_monitor_is_disconnected() {
        let window = rect(-1800, 120, 360, 620);
        assert_eq!(
            fallback_window_position(window, [&PRIMARY].into_iter()),
            Some(PhysicalPosition::new(780, 210))
        );
    }

    #[test]
    fn requires_positive_overlap_with_a_work_area() {
        let secondary = rect(1920, 1080, 1920, 1040);
        let areas = [&PRIMARY, &secondary];
        let edge_overlap = rect(1919, 1000, 360, 50);
        let gap = rect(1920, 1000, 360, 50);
        let taskbar_only = rect(500, 1040, 100, 40);
        assert_eq!(
            fallback_window_position(edge_overlap, areas.into_iter()),
            None
        );
        for window in [gap, taskbar_only] {
            assert!(fallback_window_position(window, areas.into_iter()).is_some());
        }
    }

    #[test]
    fn uses_the_first_valid_work_area_and_keeps_oversized_windows_reachable() {
        let invalid = rect(0, 0, 0, 1040);
        let secondary = rect(-800, -600, 800, 560);
        let window = rect(3000, 3000, 1000, 1200);
        assert_eq!(
            fallback_window_position(window, [&invalid, &secondary].into_iter()),
            Some(PhysicalPosition::new(-800, -600))
        );
        assert_eq!(
            fallback_window_position(window, [&invalid].into_iter()),
            None
        );
    }
}
