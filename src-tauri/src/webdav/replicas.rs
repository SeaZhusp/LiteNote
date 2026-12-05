use quick_xml::{events::Event, Reader};
use reqwest::{blocking::Response, header, Method, StatusCode, Url};
use rusqlite::Connection;

use super::{data, ensure_remote_dir, read_remote, v2_path, Remote};
use crate::{lists, now_ms, read_setting_string};

pub(super) fn collection_path(document_path: &str) -> String {
    let stem = document_path.strip_suffix(".json").unwrap_or(document_path);
    format!("{stem}.sync")
}

fn replica_name(id: &str) -> Option<&str> {
    let id = id.strip_suffix(".json")?;
    (id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(id)
}

fn parse_listing(body: &str) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_str(body);
    let mut replicas = Vec::new();
    let mut multistatus = false;
    loop {
        match reader.read_event().map_err(|error| format!("无法解析同步目录: {error}"))? {
            Event::Start(tag) if tag.local_name().as_ref() == b"multistatus" => multistatus = true,
            Event::Start(tag) if tag.local_name().as_ref() == b"href" && multistatus => {
                let href = reader.read_text(tag.name()).map_err(|error| format!("无法读取同步文件路径: {error}"))?;
                if let Some(id) = href.rsplit('/').next().and_then(replica_name) {
                    replicas.push(id.to_owned());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !multistatus {
        return Err("服务器未返回 WebDAV 同步目录".into());
    }
    replicas.sort_unstable();
    replicas.dedup();
    Ok(replicas)
}

fn expect_success(response: Response, action: &str) -> Result<(), String> {
    if response.status().is_success() {
        return Ok(());
    }
    Err(format!("{action}失败，服务器返回 {}", response.status()))
}

impl Remote {
    fn list_replicas(&self, collection: &str) -> Result<Option<Vec<String>>, String> {
        let url = self.url(&format!("{collection}/"))?;
        let response = self.client.request(Method::from_bytes(b"PROPFIND").unwrap(), url)
            .header(header::AUTHORIZATION, self.auth.clone())
            .header("Depth", "1")
            .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
            .body(r#"<propfind xmlns="DAV:"><prop><resourcetype/></prop></propfind>"#)
            .send().map_err(|error| format!("读取同步目录失败: {error}"))?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(None),
            StatusCode::MULTI_STATUS => parse_listing(&response.text().map_err(|error| error.to_string())?).map(Some),
            status => Err(format!("读取同步目录失败，服务器返回 {status}")),
        }
    }

    fn url(&self, path: &str) -> Result<Url, String> {
        Url::parse(&super::normalize_remote_url(&self.base, path)).map_err(|_| "WebDAV 文件路径无效".into())
    }

    fn publish(&self, path: &str, snapshot: &data::Snapshot) -> Result<(), String> {
        let destination = self.url(path)?;
        let pending = self.url(&format!("{path}.pending"))?;
        let response = self.client.put(pending.clone())
            .header(header::AUTHORIZATION, self.auth.clone())
            .json(snapshot).send().map_err(|error| format!("上传同步快照失败: {error}"))?;
        expect_success(response, "上传同步快照")?;

        let response = self.client.request(Method::from_bytes(b"MOVE").unwrap(), pending)
            .header(header::AUTHORIZATION, self.auth.clone())
            .header("Destination", destination.as_str())
            .header("Overwrite", "T")
            .send().map_err(|error| format!("发布同步快照失败: {error}"))?;
        expect_success(response, "发布同步快照")
    }
}

fn device_id(conn: &Connection) -> Result<String, String> {
    let stored = read_setting_string(conn, "webdavDeviceId", "");
    if stored.len() == 32 && stored.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(stored);
    }
    let new = lists::new_id();
    super::write_setting(conn, "webdavDeviceId", &new)?;
    Ok(new)
}

pub(super) fn sync(
    conn: &mut Connection,
    remote: &Remote,
    import_legacy: bool,
    on_merge: impl FnOnce(bool, bool),
) -> Result<(), String> {
    let id = device_id(conn)?;
    let collection = collection_path(&remote.legacy_path);
    let published = format!("{collection}/{id}.json");
    let listed = remote.list_replicas(&collection)?;
    let mut snapshots = Vec::new();
    let mut own_snapshot = None;
    for replica in listed.iter().flatten() {
        let path = format!("{collection}/{replica}.json");
        let response = remote.get(&path)?.ok_or("同步文件在读取期间被移除，请重试")?;
        let snapshot = read_remote(response, data::VERSION)?;
        if *replica == id {
            own_snapshot = Some(snapshots.len());
        }
        snapshots.push(snapshot);
    }

    let migrated_key = format!("webdavMigrated:{}", remote.url(&collection)?);
    if import_legacy && read_setting_string(conn, &migrated_key, "") != "1" {
        if let Some(legacy) = remote.get(&v2_path(&remote.legacy_path))? {
            snapshots.push(read_remote(legacy, data::VERSION)?);
        }
    }

    let (merged, lists_changed, todos_changed) = data::merge(conn, &snapshots).map_err(lists::db_error)?;
    on_merge(lists_changed, todos_changed);
    if !own_snapshot.is_some_and(|index| merged.same_data(&snapshots[index])) {
        if listed.is_none() {
            ensure_remote_dir(&remote.client, &remote.base, &remote.auth, &published)?;
        }
        remote.publish(&published, &merged)?;
    }
    if import_legacy && read_setting_string(conn, &migrated_key, "") != "1" {
        super::write_setting(conn, &migrated_key, "1")?;
    }
    super::write_setting(conn, "webdavLastSync", &now_ms().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_only_published_replica_files() {
        let a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let xml = format!(r#"<D:multistatus xmlns:D="DAV:">
            <D:response><D:href>/LiteNote/litenote.sync/</D:href></D:response>
            <D:response><D:href>https://example.org/LiteNote/litenote.sync/{b}.json</D:href></D:response>
            <D:response><D:href>/LiteNote/litenote.sync/{a}.json.pending</D:href></D:response>
            <D:response><D:href>/LiteNote/litenote.sync/{a}.json</D:href></D:response>
        </D:multistatus>"#);
        assert_eq!(parse_listing(&xml).unwrap(), [a, b]);
        assert!(parse_listing("<html>permission denied</html>").is_err());
    }
}
