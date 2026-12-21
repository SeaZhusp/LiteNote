//! WebDAV 同步模块
//!
//! 设计：
//! - 双向同步：清单、待办和删除记录以时间戳合并，每台设备写入自己的快照
//! - 提供「手动恢复」：拉取远端 JSON 覆盖本地（由前端在用户确认后调用）
//! - 坚果云等兼容 WebDAV 的网盘均可使用
//! - 密码使用 aes-gcm 随机 nonce 加密后存入 settings 表（非明文）

use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use reqwest::{blocking::{Client, Response}, header::{self, HeaderValue}, StatusCode};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::{
    sync::watch,
    time::{timeout_at, Instant},
};

use crate::{
    lists, litenote_db_path, now_ms, open_db, read_setting_bool, read_setting_bool_app, read_setting_string,
    read_setting_string_app, widget_windows, SETTINGS_UPDATED_EVENT,
};

/// 远端文件名（存于用户配置的 remotePath 目录下，默认 /LiteNote/litenote.json）
const DEFAULT_REMOTE_PATH: &str = "/LiteNote/litenote.json";

/// 后台定时同步间隔（秒）
const SYNC_POLL_INTERVAL_SECS: u64 = 300;
const WRITE_SYNC_DELAY: Duration = Duration::from_millis(800);
const FOCUS_SYNC_COOLDOWN: Duration = Duration::from_secs(30);

/// 简单加密密钥派生：基于固定 salt + 应用标识（设备级弱密钥，仅防明文泄漏）
const ENC_KEY_SALT: &[u8] = b"litenote-webdav-salt";
/// AES-GCM nonce 长度必须为 12 字节
const ENC_NONCE_LEN: usize = 12;

mod data;
mod replicas;

#[derive(Clone, Copy)]
enum SyncTrigger {
    Regular,
    WindowFocus,
}

pub(crate) struct SyncState {
    writes: watch::Sender<Instant>,
    last_attempt: Mutex<Instant>,
}

impl Default for SyncState {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            writes: watch::channel(now).0,
            last_attempt: Mutex::new(now),
        }
    }
}

impl SyncState {
    fn begin(&self, trigger: SyncTrigger) -> Result<Option<MutexGuard<'_, Instant>>, String> {
        let mut last_attempt = match trigger {
            SyncTrigger::Regular => self.last_attempt.lock().map_err(|_| "同步任务锁不可用")?,
            SyncTrigger::WindowFocus => match self.last_attempt.try_lock() {
                Ok(guard) if guard.elapsed() >= FOCUS_SYNC_COOLDOWN => guard,
                Ok(_) | Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Poisoned(_)) => return Err("同步任务锁不可用".into()),
            },
        };
        *last_attempt = Instant::now();
        Ok(Some(last_attempt))
    }
}

/// Called only after local data has been committed.
pub(crate) fn queue_sync_after_write<R: Runtime>(app: &AppHandle<R>) {
    if cfg!(target_os = "windows") {
        app.state::<SyncState>()
            .writes
            .send_modify(|deadline| *deadline = Instant::now() + WRITE_SYNC_DELAY);
    }
}

#[tauri::command]
pub fn webdav_queue_sync(app: AppHandle) {
    queue_sync_after_write(&app);
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebdavStatus {
    enabled: bool,
    last_sync: i64,
    last_error: String,
}

// ──────────────── 加密（密码存储用） ────────────────

fn derive_key() -> [u8; 32] {
    // 简单派生：固定 salt + 固定串，取前 32 字节。仅用于「不落明文」，非高安全场景。
    use std::io::Write;
    let mut data = Vec::new();
    let _ = data.write_all(b"litenote-webdav-secret");
    let _ = data.write_all(ENC_KEY_SALT);
    let mut key = [0u8; 32];
    for (i, b) in data.iter().cycle().take(32).enumerate() {
        key[i] = *b;
    }
    key
}

fn encrypt_secret(plain: &str) -> Result<String, String> {
    let cipher =
        Aes256Gcm::new_from_slice(&derive_key()).map_err(|e| format!("加密初始化失败: {e}"))?;
    // 每次加密使用随机 nonce，避免固定 nonce 复用的密码学缺陷
    let mut nonce_bytes = [0u8; ENC_NONCE_LEN];
    // 使用 rand 的线程安全 RNG 生成随机数
    use rand::RngCore;
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let mut ciphertext = cipher
        .encrypt(nonce, plain.as_bytes())
        .map_err(|e| format!("加密失败: {e}"))?;
    // 存储格式：nonce(12字节) ++ ciphertext，再整体 base64
    let mut out = Vec::with_capacity(ENC_NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.append(&mut ciphertext);
    Ok(B64.encode(out))
}

fn decrypt_secret(cipher_b64: &str) -> Result<String, String> {
    let cipher =
        Aes256Gcm::new_from_slice(&derive_key()).map_err(|e| format!("解密初始化失败: {e}"))?;
    let bytes = B64.decode(cipher_b64).map_err(|e| format!("密文解码失败: {e}"))?;
    if bytes.len() < ENC_NONCE_LEN {
        return Err("密文长度不足（缺少 nonce）".to_string());
    }
    let (nonce_bytes, ciphertext) = bytes.split_at(ENC_NONCE_LEN);
    let nonce = Nonce::from_slice(nonce_bytes);
    let plain = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| "密码解密失败（可能已损坏）".to_string())?;
    String::from_utf8(plain).map_err(|e| format!("密码编码失败: {e}"))
}

// ──────────────── settings 读写 ────────────────

fn write_setting_string<R: Runtime>(app: &AppHandle<R>, key: &str, value: &str) -> Result<(), String> {
    let db_path = litenote_db_path(app).ok_or_else(|| "无法获取数据库路径".to_string())?;
    write_setting(&open_db(&db_path)?, key, value)
}

fn write_setting(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value],
    )
    .map_err(|e| format!("写入设置失败: {e}"))?;
    Ok(())
}

// ──────────────── WebDAV 客户端 ────────────────

fn build_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        // 坚果云等使用有效 SSL 证书；此处不跳过校验
        .build()
        .map_err(|e| format!("HTTP 客户端创建失败: {e}"))
}

fn normalize_remote_url(base: &str, remote_path: &str) -> String {
    let base = base.trim_end_matches('/');
    let rp = remote_path.trim_start_matches('/');
    format!("{base}/{rp}")
}

fn basic_auth_header(user: &str, pass: &str) -> Result<reqwest::header::HeaderValue, String> {
    let raw = format!("{}:{}", user, pass);
    let encoded = B64.encode(raw);
    reqwest::header::HeaderValue::from_str(&format!("Basic {encoded}")).map_err(|e| format!("认证头构造失败: {e}"))
}

struct ConfigOverride {
    url: Option<String>,
    user: Option<String>,
    pass: Option<String>,
    remote_path: Option<String>,
}

fn get_config(
    conn: &Connection,
    ov: Option<&ConfigOverride>,
) -> Result<(String, String, String, String), String> {
    let enabled = read_setting_bool(conn, "webdavEnabled", false);
    if !enabled {
        return Err("WebDAV 同步未启用".into());
    }
    let url = ov.and_then(|o| o.url.clone()).filter(|s| !s.is_empty())
        .unwrap_or_else(|| read_setting_string(conn, "webdavUrl", ""));
    let user = ov.and_then(|o| o.user.clone()).filter(|s| !s.is_empty())
        .unwrap_or_else(|| read_setting_string(conn, "webdavUser", ""));
    // 优先用传入的明文密码；否则回退已保存（加密）的密码
    let pass = if let Some(p) = ov.and_then(|o| o.pass.clone()).filter(|s| !s.is_empty()) {
        p
    } else {
        let pass_enc = read_setting_string(conn, "webdavPass", "");
        if pass_enc.is_empty() {
            return Err("WebDAV 配置不完整，请先在设置中填写服务器地址、账号和密码".into());
        }
        decrypt_secret(&pass_enc)?
    };
    let remote_path = ov.and_then(|o| o.remote_path.clone()).filter(|s| !s.is_empty())
        .unwrap_or_else(|| read_setting_string(conn, "webdavRemotePath", DEFAULT_REMOTE_PATH));

    if url.is_empty() || user.is_empty() {
        return Err("WebDAV 配置不完整，请先在设置中填写服务器地址、账号和密码".into());
    }

    Ok((url, user, pass, remote_path))
}

fn v2_path(path: &str) -> String {
    match path.strip_suffix(".json") {
        Some(stem) => format!("{stem}.v2.json"),
        None => format!("{path}.v2.json"),
    }
}

struct Remote {
    client: Client,
    auth: HeaderValue,
    base: String,
    legacy_path: String,
}

impl Remote {
    fn new(conn: &Connection, config: Option<&ConfigOverride>) -> Result<Self, String> {
        let (base, user, pass, legacy_path) = get_config(conn, config)?;
        let url = reqwest::Url::parse(base.trim()).map_err(|_| "WebDAV 服务器地址无效")?;
        if url.scheme() != "https" || url.host_str().is_none() || url.query().is_some()
            || url.fragment().is_some() || !url.username().is_empty() || url.password().is_some()
        {
            return Err("请输入不含账号、密码或查询参数的 HTTPS WebDAV 地址".into());
        }
        if legacy_path.trim_matches('/').is_empty() || legacy_path.contains(['?', '#', '\\'])
            || legacy_path.chars().any(char::is_control)
            || legacy_path.split('/').any(|segment| matches!(segment, "." | "..") || segment.contains('%'))
        {
            return Err("WebDAV 远端文件路径无效，请输入未转义的文件路径".into());
        }
        Ok(Self { client: build_client()?, auth: basic_auth_header(user.trim(), &pass)?, base: url.to_string(), legacy_path })
    }

    fn get(&self, path: &str) -> Result<Option<Response>, String> {
        let response = self.client.get(normalize_remote_url(&self.base, path))
            .header(header::AUTHORIZATION, self.auth.clone()).send()
            .map_err(|e| format!("下载请求失败: {e}"))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(format!("下载失败，服务器返回 {}", response.status()));
        }
        Ok(Some(response))
    }

}

fn read_remote(response: Response, version: u32) -> Result<data::Snapshot, String> {
    let body = response.text().map_err(|e| format!("读取响应失败: {e}"))?;
    data::Snapshot::parse(&body, version)
}

fn sync_database(
    conn: &mut Connection,
    config: Option<&ConfigOverride>,
    import_legacy: bool,
    on_merge: impl FnOnce(bool, bool, Vec<String>),
) -> Result<(), String> {
    let result = Remote::new(conn, config)
        .and_then(|remote| replicas::sync(conn, &remote, import_legacy, on_merge));
    let last_error = result.as_ref().err().map(String::as_str).unwrap_or_default();
    write_setting(conn, "webdavLastError", last_error)?;
    result
}

fn sync_to_webdav<R: Runtime>(app: &AppHandle<R>, config: Option<&ConfigOverride>, trigger: SyncTrigger) -> Result<(), String> {
    let state = app.state::<SyncState>();
    let Some(attempt) = state.begin(trigger)? else {
        return Ok(());
    };
    let result = sync_database(&mut lists::db(app)?, config, cfg!(desktop), |lists_changed, todos_changed, visibility| {
        if lists_changed {
            widget_windows::schedule_list_refresh(app);
            widget_windows::schedule_visibility_refresh(app, visibility);
        }
        if todos_changed {
            lists::notify_todos(app, None);
        }
    });
    drop(attempt);
    notify_settings(app);
    result
}

fn download_from_webdav<R: Runtime>(app: &AppHandle<R>, config: Option<&ConfigOverride>, legacy: bool) -> Result<(), String> {
    let state = app.state::<SyncState>();
    let _attempt = state.begin(SyncTrigger::Regular)?;
    let mut conn = lists::db(app)?;
    let remote = Remote::new(&conn, config)?;
    let current = if legacy { None } else { remote.get(&v2_path(&remote.legacy_path))? };
    let snapshot = match current {
        Some(response) => read_remote(response, data::VERSION)?,
        None => read_remote(remote.get(&remote.legacy_path)?.ok_or("找不到云端备份")?, 1)?,
    };
    let visibility = data::restore(&mut conn, snapshot).map_err(lists::db_error)?;
    widget_windows::schedule_list_refresh(app);
    widget_windows::schedule_visibility_refresh(app, visibility);
    lists::notify_todos(app, None);
    notify_settings(app);
    Ok(())
}

fn notify_settings<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.emit(
        SETTINGS_UPDATED_EVENT,
        serde_json::json!({ "ts": now_ms(), "source": "webdav" }),
    );
}

/// 后台双向同步（仅 enabled 时执行）
fn sync_tick<R: Runtime>(app: &AppHandle<R>, trigger: SyncTrigger) {
    if !read_setting_bool_app(app, "webdavEnabled", false) {
        return;
    }
    if let Err(e) = sync_to_webdav(app, None, trigger) {
        eprintln!("[LiteNote] WebDAV 后台同步失败: {e}");
    }
    // set_last_sync 由 sync_to_webdav 内部在成功时调用
}

#[cfg(target_os = "windows")]
pub(crate) fn sync_on_window_focus<R: Runtime>(app: &AppHandle<R>) {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || sync_tick(&handle, SyncTrigger::WindowFocus));
}

async fn wait_for_sync(writes: &mut watch::Receiver<Instant>, next_poll: Instant) -> bool {
    let mut deadline = next_poll;
    while deadline > Instant::now() {
        match timeout_at(deadline, writes.changed()).await {
            Ok(Ok(())) => deadline = next_poll.min(*writes.borrow_and_update()),
            Ok(Err(_)) => return false,
            Err(_) => break,
        }
    }

    // A write already committed when the timer fires can join this sync.
    let _ = writes.borrow_and_update();
    true
}

/// Run periodic and post-write syncs on one worker. Writes committed while it
/// is busy stay pending for the next pass.
pub fn start_webdav_sync_poll<R: Runtime>(app: &AppHandle<R>) {
    let handle = app.clone();
    let mut writes = app.state::<SyncState>().writes.subscribe();
    tauri::async_runtime::spawn(async move {
        let mut next_poll = Instant::now() + Duration::from_secs(10);
        while wait_for_sync(&mut writes, next_poll).await {
            let now = Instant::now();
            if now >= next_poll {
                next_poll = now + Duration::from_secs(SYNC_POLL_INTERVAL_SECS);
            }
            let handle = handle.clone();
            let _ = tokio::task::spawn_blocking(move || sync_tick(&handle, SyncTrigger::Regular)).await;
        }
    });
}

#[cfg(test)]
mod scheduler_tests {
    use super::*;
    use tokio::time::sleep;

    #[test]
    fn focus_sync_skips_recent_and_in_flight_attempts() {
        let state = SyncState::default();
        assert!(state.begin(SyncTrigger::WindowFocus).unwrap().is_none());

        let mut running = state.begin(SyncTrigger::Regular).unwrap().unwrap();
        *running = Instant::now() - FOCUS_SYNC_COOLDOWN;
        assert!(state.begin(SyncTrigger::WindowFocus).unwrap().is_none());
        drop(running);

        assert!(state.begin(SyncTrigger::WindowFocus).unwrap().is_some());
        assert!(state.begin(SyncTrigger::WindowFocus).unwrap().is_none());
        assert!(state.begin(SyncTrigger::Regular).unwrap().is_some());
    }

    #[test]
    fn coalesces_consecutive_writes_and_keeps_writes_received_during_sync() {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let start = Instant::now();
                let next_poll = start + Duration::from_secs(10);
                let (changes, mut writes) = watch::channel(start);
                changes.send_replace(start + WRITE_SYNC_DELAY);

                let more_changes = changes.clone();
                let second_write = Duration::from_millis(400);
                tokio::spawn(async move {
                    sleep(second_write).await;
                    more_changes.send_replace(Instant::now() + WRITE_SYNC_DELAY);
                });
                assert!(wait_for_sync(&mut writes, next_poll).await);
                assert!(Instant::now() >= start + second_write + WRITE_SYNC_DELAY);
                assert!(Instant::now() < next_poll);

                let next_write = Instant::now() + WRITE_SYNC_DELAY;
                changes.send_replace(next_write);
                // The worker does not listen for writes until its current sync finishes.
                sleep(WRITE_SYNC_DELAY + Duration::from_millis(50)).await;
                assert!(wait_for_sync(&mut writes, next_poll).await);
                assert!(Instant::now() < next_poll);

                // With all writes consumed, the periodic pull still runs.
                assert!(wait_for_sync(&mut writes, next_poll).await);
                assert!(Instant::now() >= next_poll);
            });
    }
}

// ──────────────── Tauri Commands ────────────────

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebdavConfigPayload {
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub user: Option<String>,
    pub pass: Option<String>,
    pub remote_path: Option<String>,
}

/// 设置 WebDAV 配置（密码加密存储）
#[tauri::command]
pub async fn webdav_set_config(app: AppHandle, config: WebdavConfigPayload) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(enabled) = config.enabled {
            write_setting_string(&app, "webdavEnabled", &serde_json::to_string(&enabled).unwrap())?;
        }
        if let Some(url) = config.url {
            write_setting_string(&app, "webdavUrl", &url)?;
        }
        if let Some(user) = config.user {
            write_setting_string(&app, "webdavUser", &user)?;
        }
        if let Some(pass) = config.pass {
            if !pass.is_empty() {
                let enc = encrypt_secret(&pass)?;
                write_setting_string(&app, "webdavPass", &enc)?;
            }
        }
        if let Some(remote_path) = config.remote_path {
            let rp = if remote_path.trim().is_empty() {
                DEFAULT_REMOTE_PATH.to_string()
            } else {
                remote_path
            };
            write_setting_string(&app, "webdavRemotePath", &rp)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 获取当前配置。保留已保存密码时，前端留空即可。
#[tauri::command]
pub async fn webdav_get_config(app: AppHandle) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let db_path = litenote_db_path(&app).ok_or_else(|| "无法获取数据库路径".to_string())?;
        let conn = open_db(&db_path)?;
        let enabled = read_setting_bool(&conn, "webdavEnabled", false);
        let url = read_setting_string(&conn, "webdavUrl", "");
        let user = read_setting_string(&conn, "webdavUser", "");
        let remote_path = read_setting_string(&conn, "webdavRemotePath", DEFAULT_REMOTE_PATH);
        let pass_enc = read_setting_string(&conn, "webdavPass", "");
        let last_sync: i64 = read_setting_string(&conn, "webdavLastSync", "0")
            .parse()
            .unwrap_or(0);

        Ok(serde_json::json!({
            "enabled": enabled,
            "url": url,
            "user": user,
            "remotePath": remote_path,
            "hasPassword": !pass_enc.is_empty(),
            "lastSync": last_sync,
            "lastError": read_setting_string(&conn, "webdavLastError", ""),
        }))
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 测试连接请求参数（使用当前输入框的临时值，不依赖已保存配置）
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebdavTestPayload {
    pub url: String,
    pub user: String,
    pub pass: String,
    pub remote_path: Option<String>,
}

/// 测试连接（PROPFIND 根目录）。直接使用传入的临时配置，避免把不完整配置写库。
/// 若传入的 pass 为空且数据库已存有密码，则回退使用已保存密码。
#[tauri::command]
pub async fn webdav_test(app: AppHandle, payload: WebdavTestPayload) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let url = payload.url.trim();
        let user = payload.user.trim();
        let mut pass = payload.pass;
        if pass.is_empty() {
            let saved = read_setting_string_app(&app, "webdavPass", "");
            if !saved.is_empty() {
                pass = decrypt_secret(&saved)?;
            }
        }
        if url.is_empty() || user.is_empty() || pass.is_empty() {
            return Err("请先填写服务器地址、账号和密码".into());
        }
        let client = build_client()?;
        let auth = basic_auth_header(&user, &pass)?;
        let root = format!("{}/", url.trim_end_matches('/'));
        eprintln!("[webdav] test: PROPFIND {}", root);
        let propfind = http::Method::from_bytes(b"PROPFIND")
            .map_err(|e| format!("构造 PROPFIND 方法失败: {e}"))?;
        let resp = client
            .request(propfind, &root)
            .header(reqwest::header::AUTHORIZATION, auth)
            .header("Depth", "0")
            .send()
            .map_err(|e| format!("连接测试失败: {e}"))?;
        eprintln!("[webdav] test: 状态码 {}", resp.status());
        if resp.status().is_success() || resp.status().as_u16() == 207 {
            Ok("连接成功".into())
        } else {
            Err(format!("连接失败，服务器返回 {} {}", resp.status(), resp.status()))
        }
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 立即执行一次与自动同步相同的双向合并。
/// 可传入当前输入框的临时配置覆盖已保存配置。
#[tauri::command]
pub async fn webdav_sync_now(app: AppHandle, payload: Option<WebdavTestPayload>) -> Result<String, String> {
    let ov = payload.map(|p| ConfigOverride {
        url: Some(p.url),
        user: Some(p.user),
        pass: Some(p.pass),
        remote_path: p.remote_path,
    });
    tauri::async_runtime::spawn_blocking(move || {
        sync_to_webdav(&app, ov.as_ref(), SyncTrigger::Regular)?;
        Ok("同步成功".into())
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 从云端恢复（下载覆盖本地，危险操作）。可传入当前输入框的临时配置覆盖已保存配置。
#[tauri::command]
pub async fn webdav_restore(app: AppHandle, payload: Option<WebdavTestPayload>, legacy: Option<bool>) -> Result<String, String> {
    let ov = payload.map(|p| ConfigOverride {
        url: Some(p.url),
        user: Some(p.user),
        pass: Some(p.pass),
        remote_path: p.remote_path,
    });
    tauri::async_runtime::spawn_blocking(move || {
        download_from_webdav(&app, ov.as_ref(), legacy.unwrap_or(false))?;
        Ok("已从云端恢复".into())
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

#[tauri::command]
pub async fn webdav_status(app: AppHandle) -> Result<WebdavStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let db_path = litenote_db_path(&app).ok_or_else(|| "无法获取数据库路径".to_string())?;
        let conn = open_db(&db_path)?;
        let enabled = read_setting_bool(&conn, "webdavEnabled", false);
        let last_sync: i64 = read_setting_string(&conn, "webdavLastSync", "0")
            .parse()
            .unwrap_or(0);
        Ok(WebdavStatus {
            enabled,
            last_sync,
            last_error: read_setting_string(&conn, "webdavLastError", ""),
        })
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}
