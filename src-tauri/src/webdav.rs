//! WebDAV 同步模块
//!
//! 设计：
//! - 双向同步：清单、待办和删除记录以时间戳合并，写入独立的 v2 文件
//! - 提供「手动恢复」：拉取远端 JSON 覆盖本地（由前端在用户确认后调用）
//! - 坚果云等兼容 WebDAV 的网盘均可使用
//! - 密码使用 aes-gcm 随机 nonce 加密后存入 settings 表（非明文）

use std::sync::Mutex;
use std::time::Duration;

use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use reqwest::{blocking::{Client, Response}, header::{self, HeaderValue}, StatusCode};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime};

use crate::{
    lists, litenote_db_path, now_ms, open_db, read_setting_bool, read_setting_bool_app, read_setting_string,
    read_setting_string_app, widget_windows, SETTINGS_UPDATED_EVENT,
};

/// 远端文件名（存于用户配置的 remotePath 目录下，默认 /LiteNote/litenote.json）
const DEFAULT_REMOTE_PATH: &str = "/LiteNote/litenote.json";

/// 后台定时同步间隔（秒）
const SYNC_POLL_INTERVAL_SECS: u64 = 300;

/// 简单加密密钥派生：基于固定 salt + 应用标识（设备级弱密钥，仅防明文泄漏）
const ENC_KEY_SALT: &[u8] = b"litenote-webdav-salt";
/// AES-GCM nonce 长度必须为 12 字节
const ENC_NONCE_LEN: usize = 12;

mod data;

static SYNC_LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct WebdavStatus {
    enabled: bool,
    last_sync: i64,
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
    let conn = open_db(&db_path)?;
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
        // 坚果云等使用有效 SSL 证书；此处不跳过校验
        .build()
        .map_err(|e| format!("HTTP 客户端创建失败: {e}"))
}

/// 确保远端目录存在（逐级 MKCOL）。remote_path 形如 /LiteNote/litenote.json
fn ensure_remote_dir(client: &reqwest::blocking::Client, base: &str, auth: &reqwest::header::HeaderValue, remote_path: &str) -> Result<(), String> {
    // 取目录部分：去掉 remote_path 末尾的文件名
    let dir = match remote_path.trim_start_matches('/').rsplit_once('/') {
        Some((d, _)) if !d.is_empty() => d.to_string(),
        _ => return Ok(()), // 没有子目录，无需创建
    };
    let base = base.trim_end_matches('/');
    // 逐级拼接 remote_path 的目录分段并 MKCOL（已存在的目录返回 405/409，忽略）
    let mut cur = base.to_string();
    for seg in dir.split('/') {
        if seg.is_empty() {
            continue;
        }
        cur.push('/');
        cur.push_str(seg);
        let mkcol = http::Method::from_bytes(b"MKCOL")
            .map_err(|e| format!("构造 MKCOL 方法失败: {e}"))?;
        let resp = client
            .request(mkcol, &cur)
            .header(reqwest::header::AUTHORIZATION, auth.clone())
            .send();
        match resp {
            Ok(r) => {
                let s = r.status();
                // 201 创建成功；405/409 已存在，可接受；其他错误打印日志
                if !s.is_success() && s.as_u16() != 405 && s.as_u16() != 409 {
                    eprintln!("[webdav] MKCOL {} -> {}", cur, s);
                }
            }
            Err(e) => eprintln!("[webdav] MKCOL {} 请求失败: {}", cur, e),
        }
    }
    Ok(())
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

fn get_config<R: Runtime>(
    app: &AppHandle<R>,
    ov: Option<&ConfigOverride>,
) -> Result<(String, String, String, String, bool), String> {
    let enabled = read_setting_bool_app(app, "webdavEnabled", false);
    if !enabled {
        return Err("WebDAV 同步未启用".into());
    }
    let url = ov.and_then(|o| o.url.clone()).filter(|s| !s.is_empty())
        .unwrap_or_else(|| read_setting_string_app(app, "webdavUrl", ""));
    let user = ov.and_then(|o| o.user.clone()).filter(|s| !s.is_empty())
        .unwrap_or_else(|| read_setting_string_app(app, "webdavUser", ""));
    // 优先用传入的明文密码；否则回退已保存（加密）的密码
    let pass = if let Some(p) = ov.and_then(|o| o.pass.clone()).filter(|s| !s.is_empty()) {
        p
    } else {
        let pass_enc = read_setting_string_app(app, "webdavPass", "");
        if pass_enc.is_empty() {
            return Err("WebDAV 配置不完整，请先在设置中填写服务器地址、账号和密码".into());
        }
        decrypt_secret(&pass_enc)?
    };
    let remote_path = ov.and_then(|o| o.remote_path.clone()).filter(|s| !s.is_empty())
        .unwrap_or_else(|| read_setting_string_app(app, "webdavRemotePath", DEFAULT_REMOTE_PATH));

    if url.is_empty() || user.is_empty() {
        return Err("WebDAV 配置不完整，请先在设置中填写服务器地址、账号和密码".into());
    }

    Ok((url, user, pass, remote_path, enabled))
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
    fn new<R: Runtime>(app: &AppHandle<R>, config: Option<&ConfigOverride>) -> Result<Self, String> {
        let (base, user, pass, legacy_path, _) = get_config(app, config)?;
        Ok(Self { client: build_client()?, auth: basic_auth_header(&user, &pass)?, base, legacy_path })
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

    fn put(
        &self,
        path: &str,
        snapshot: &data::Snapshot,
        condition: Option<(header::HeaderName, HeaderValue)>,
    ) -> Result<(), String> {
        ensure_remote_dir(&self.client, &self.base, &self.auth, path)?;
        let mut request = self.client.put(normalize_remote_url(&self.base, path))
            .header(header::AUTHORIZATION, self.auth.clone()).json(snapshot);
        if let Some((name, value)) = condition {
            request = request.header(name, value);
        }
        let response = request.send().map_err(|e| format!("上传请求失败: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("上传失败，服务器返回 {}", response.status()));
        }
        Ok(())
    }
}

fn read_remote(response: Response, version: u32) -> Result<data::Snapshot, String> {
    let body = response.text().map_err(|e| format!("读取响应失败: {e}"))?;
    data::Snapshot::parse(&body, version)
}

fn upload_to_webdav<R: Runtime>(app: &AppHandle<R>, config: Option<&ConfigOverride>) -> Result<(), String> {
    let _guard = SYNC_LOCK.lock().map_err(|_| "同步任务锁不可用")?;
    let remote = Remote::new(app, config)?;
    let (snapshot, _, _) = data::merge(&mut lists::db(app)?, None).map_err(lists::db_error)?;
    remote.put(&v2_path(&remote.legacy_path), &snapshot, None)?;
    set_last_sync(app, now_ms())
}

fn sync_to_webdav<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let _guard = SYNC_LOCK.lock().map_err(|_| "同步任务锁不可用")?;
    let remote = Remote::new(app, None)?;
    let path = v2_path(&remote.legacy_path);
    let (download, condition) = match remote.get(&path)? {
        Some(response) => {
            let etag = response.headers().get(header::ETAG).cloned();
            let condition = etag.filter(|value| !value.as_bytes().starts_with(b"W/"))
                .map(|value| (header::IF_MATCH, value));
            (Some(read_remote(response, data::VERSION)?), condition)
        }
        None => (None, Some((header::IF_NONE_MATCH, HeaderValue::from_static("*")))),
    };
    let (snapshot, lists_changed, todos_changed) =
        data::merge(&mut lists::db(app)?, download.as_ref()).map_err(lists::db_error)?;
    if lists_changed {
        widget_windows::schedule_list_refresh(app);
    }
    if todos_changed {
        lists::notify_todos(app, None);
    }
    remote.put(&path, &snapshot, condition)?;
    set_last_sync(app, now_ms())
}

fn download_from_webdav<R: Runtime>(app: &AppHandle<R>, config: Option<&ConfigOverride>, legacy: bool) -> Result<(), String> {
    let _guard = SYNC_LOCK.lock().map_err(|_| "同步任务锁不可用")?;
    let remote = Remote::new(app, config)?;
    let current = if legacy { None } else { remote.get(&v2_path(&remote.legacy_path))? };
    let snapshot = match current {
        Some(response) => read_remote(response, data::VERSION)?,
        None => read_remote(remote.get(&remote.legacy_path)?.ok_or("找不到云端备份")?, 1)?,
    };
    data::restore(&mut lists::db(app)?, snapshot).map_err(lists::db_error)?;
    widget_windows::schedule_list_refresh(app);
    lists::notify_todos(app, None);
    set_last_sync(app, now_ms())
}

fn set_last_sync<R: Runtime>(app: &AppHandle<R>, ts: i64) -> Result<(), String> {
    write_setting_string(app, "webdavLastSync", &ts.to_string())?;
    // 通知前端更新
    let _ = app.emit(
        SETTINGS_UPDATED_EVENT,
        serde_json::json!({ "ts": now_ms(), "source": "webdav" }),
    );
    Ok(())
}

/// 后台定时双向同步（仅 enabled 时执行）
fn sync_tick<R: Runtime>(app: &AppHandle<R>) {
    if !read_setting_bool_app(app, "webdavEnabled", false) {
        return;
    }
    if let Err(e) = sync_to_webdav(app) {
        eprintln!("[LiteNote] WebDAV 后台同步失败: {e}");
    }
    // set_last_sync 由 sync_to_webdav 内部在成功时调用
}

/// 启动 Rust 端后台同步轮询（异步运行时内循环，仅在启用时执行同步）
pub fn start_webdav_sync_poll<R: Runtime>(app: &AppHandle<R>) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        // 启动 10 秒后首轮检查
        tokio::time::sleep(Duration::from_secs(10)).await;

        let mut interval = tokio::time::interval(Duration::from_secs(SYNC_POLL_INTERVAL_SECS));
        interval.tick().await; // 跳过首个即时 tick

        loop {
            interval.tick().await;
            // 仅在启用时执行；禁用时空转跳过（无网络/IO 开销）
            if !read_setting_bool_app(&handle, "webdavEnabled", false) {
                continue;
            }
            let handle = handle.clone();
            let _ = tokio::task::spawn_blocking(move || {
                sync_tick(&handle);
            })
            .await;
        }
    });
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

/// 获取当前配置（密码解密后以明文返回，方便前端回填输入框）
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
        // 解密容错：损坏的密文返回空，不阻断获取配置
        let pass = if pass_enc.is_empty() {
            String::new()
        } else {
            decrypt_secret(&pass_enc).unwrap_or_default()
        };
        let last_sync: i64 = read_setting_string(&conn, "webdavLastSync", "0")
            .parse()
            .unwrap_or(0);

        Ok(serde_json::json!({
            "enabled": enabled,
            "url": url,
            "user": user,
            "remotePath": remote_path,
            "pass": pass,
            "lastSync": last_sync,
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
        let root = url.trim_end_matches('/').to_string();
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

/// 立即同步（本地强制覆盖云端，单向上传）。
/// 可传入当前输入框的临时配置覆盖已保存配置。
#[tauri::command]
pub async fn webdav_sync_now(app: AppHandle, payload: Option<WebdavTestPayload>) -> Result<String, String> {
    let ov = payload.map(|p| ConfigOverride {
        url: Some(p.url),
        user: Some(p.user),
        pass: Some(p.pass),
        remote_path: p.remote_path,
    });
    tauri::async_runtime::spawn_blocking(move || match upload_to_webdav(&app, ov.as_ref()) {
        Ok(_) => Ok("已覆盖云端".into()),
        Err(e) => Err(e),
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
        })
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}
