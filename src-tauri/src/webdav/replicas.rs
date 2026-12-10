use quick_xml::{events::Event, Reader};
use reqwest::{blocking::Response, header, Method, StatusCode, Url};
use rusqlite::Connection;

use super::{data, read_remote, v2_path, Remote};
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
    let mut complete = false;
    loop {
        match reader.read_event().map_err(|error| format!("无法解析同步目录: {error}"))? {
            Event::Start(tag) if tag.local_name().as_ref() == b"multistatus" => multistatus = true,
            Event::End(tag) if tag.local_name().as_ref() == b"multistatus" => complete = true,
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
    if !multistatus || !complete {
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
    fn list_collection(&self, collection: &str) -> Result<Response, String> {
        let url = self.url(&format!("{collection}/"))?;
        self.client.request(Method::from_bytes(b"PROPFIND").unwrap(), url)
            .header(header::AUTHORIZATION, self.auth.clone())
            .header("Depth", "1")
            .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
            .body(r#"<propfind xmlns="DAV:"><prop><resourcetype/></prop></propfind>"#)
            .send().map_err(|error| format!("读取同步目录 {collection} 失败: {error}"))
    }

    fn list_replicas(&self, collection: &str) -> Result<Vec<String>, String> {
        let mut response = self.list_collection(collection)?;
        if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::CONFLICT) {
            self.create_collection(collection)?;
            // Another device may already have published while we were creating the directory.
            response = self.list_collection(collection)?;
        }
        if response.status() != StatusCode::MULTI_STATUS {
            return Err(format!("读取同步目录 {collection} 失败，服务器返回 {}", response.status()));
        }
        parse_listing(&response.text().map_err(|error| format!("读取同步目录响应失败: {error}"))?)
    }

    fn create_collection(&self, collection: &str) -> Result<(), String> {
        let mkcol = Method::from_bytes(b"MKCOL").unwrap();
        let mut path = String::new();
        for segment in collection.split('/').filter(|segment| !segment.is_empty()) {
            path.push('/');
            path.push_str(segment);
            let response = self.client.request(mkcol.clone(), self.url(&path)?)
                .header(header::AUTHORIZATION, self.auth.clone())
                .send().map_err(|error| format!("创建同步目录 {path} 失败: {error}"))?;
            let status = response.status();
            // MKCOL returns 405 for an existing resource. The final PROPFIND verifies the directory.
            if !status.is_success() && status != StatusCode::METHOD_NOT_ALLOWED {
                return Err(format!("创建同步目录 {path} 失败，服务器返回 {status}"));
            }
        }
        Ok(())
    }

    fn url(&self, path: &str) -> Result<Url, String> {
        Url::parse(&super::normalize_remote_url(&self.base, path)).map_err(|_| "WebDAV 文件路径无效".into())
    }

    fn put_snapshot(&self, url: Url, snapshot: &data::Snapshot) -> Result<(), String> {
        let response = self.client.put(url)
            .header(header::AUTHORIZATION, self.auth.clone())
            .json(snapshot).send().map_err(|error| format!("上传同步快照失败: {error}"))?;
        expect_success(response, "上传同步快照")
    }

    fn publish(&self, path: &str, snapshot: &data::Snapshot, already_exists: bool) -> Result<(), String> {
        let destination = self.url(path)?;
        // Some WebDAV servers refuse MOVE onto an existing file even with Overwrite enabled.
        // The existing destination was read as this device's own snapshot before merging.
        if already_exists {
            return self.put_snapshot(destination, snapshot);
        }

        let pending = self.url(&format!("{path}.pending"))?;
        self.put_snapshot(pending.clone(), snapshot)?;

        let response = self.client.request(Method::from_bytes(b"MOVE").unwrap(), pending)
            .header(header::AUTHORIZATION, self.auth.clone())
            .header("Destination", destination.as_str())
            .header("Overwrite", "F")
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
    on_merge: impl FnOnce(bool, bool, Vec<String>),
) -> Result<(), String> {
    let id = device_id(conn)?;
    let collection = collection_path(&remote.legacy_path);
    let published = format!("{collection}/{id}.json");
    let listed = remote.list_replicas(&collection)?;
    let mut snapshots = Vec::new();
    let mut own_snapshot = None;
    for replica in listed {
        let path = format!("{collection}/{replica}.json");
        let response = remote.get(&path)?.ok_or("同步文件在读取期间被移除，请重试")?;
        let snapshot = read_remote(response, data::VERSION)?;
        if replica == id {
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

    let (merged, lists_changed, todos_changed, visibility) = data::merge(conn, &snapshots).map_err(lists::db_error)?;
    on_merge(lists_changed, todos_changed, visibility);
    if !own_snapshot.is_some_and(|index| merged.same_data(&snapshots[index])) {
        remote.publish(&published, &merged, own_snapshot.is_some())?;
    }
    if import_legacy && read_setting_string(conn, &migrated_key, "") != "1" {
        super::write_setting(conn, &migrated_key, "1")?;
    }
    super::write_setting(conn, "webdavLastSync", &now_ms().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, io::{BufRead, BufReader, Read, Write}, net::{TcpListener, TcpStream}, thread};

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
        assert!(parse_listing(r#"<D:multistatus xmlns:D="DAV:">"#).is_err());
    }

    #[test]
    fn two_devices_publish_independently_and_merge_a_deletion() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/dav", listener.local_addr().unwrap());
        let legacy = r#"{"version":2,"updated_at":1,"lists":[{"id":"default","name":"","updated_at":0,"deleted":false,"replacement_id":null}],"todos":[{"id":"legacy","text":"Existing backup","completed":false}]}"#;
        let server = thread::spawn(move || {
            let mut files = BTreeMap::from([("/dav/LiteNote/litenote.v2.json".to_owned(), legacy.to_owned())]);
            let mut collections = vec!["/dav/LiteNote".to_owned()];
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (method, path, destination, body) = request(&mut stream);
                let (status, response) = match method.as_str() {
                    "END" => break,
                    "MKCOL" if collections.contains(&path) || path.ends_with("/conflict.sync") =>
                        ("405 Method Not Allowed", String::new()),
                    "MKCOL" => {
                        let parent = path.rsplit_once('/').unwrap().0;
                        assert!(collections.iter().any(|entry| entry == parent));
                        collections.push(path);
                        ("201 Created", String::new())
                    }
                    "PROPFIND" if !collections.contains(&path.trim_end_matches('/').to_owned()) =>
                        ("409 Conflict", String::new()),
                    "PROPFIND" => {
                        let mut xml = String::from(r#"<D:multistatus xmlns:D="DAV:">"#);
                        for file in files.keys().filter(|file| file.starts_with(&path)) {
                            xml.push_str(&format!("<D:response><D:href>{file}</D:href></D:response>"));
                        }
                        xml.push_str("</D:multistatus>");
                        ("207 Multi-Status", xml)
                    }
                    "GET" => files.get(&path).cloned().map(|body| ("200 OK", body))
                        .unwrap_or(("404 Not Found", String::new())),
                    "PUT" if path.ends_with(".pending") => {
                        files.insert(path, body);
                        ("201 Created", String::new())
                    }
                    "PUT" => {
                        let previous = files.get_mut(&path).expect("Only an existing snapshot may be updated directly");
                        *previous = body;
                        ("204 No Content", String::new())
                    }
                    "MOVE" => {
                        let target = Url::parse(&destination).unwrap().path().to_owned();
                        if files.contains_key(&target) {
                            ("409 Conflict", String::new())
                        } else {
                            let snapshot = files.remove(&path).unwrap();
                            files.insert(target, snapshot);
                            ("201 Created", String::new())
                        }
                    }
                    _ => panic!("Unexpected WebDAV method: {method}"),
                };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
            }
            files
        });
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let remote = Remote {
            client,
            auth: header::HeaderValue::from_static("Basic dGVzdDp0ZXN0"),
            base,
            legacy_path: "/LiteNote/litenote.json".into(),
        };
        let mut windows = Connection::open_in_memory().unwrap();
        let mut android = Connection::open_in_memory().unwrap();
        lists::migrate(&mut windows).unwrap();
        lists::migrate(&mut android).unwrap();
        windows.execute("INSERT INTO todos (id,text) VALUES ('win','Windows')", []).unwrap();
        android.execute("INSERT INTO todos (id,text) VALUES ('android','Android')", []).unwrap();
        sync(&mut windows, &remote, true, |_, _, _| {}).unwrap();
        sync(&mut android, &remote, false, |_, _, _| {}).unwrap();
        sync(&mut windows, &remote, false, |_, _, _| {}).unwrap();

        // Each client edits a different priority before seeing the other client's edit.
        super::super::write_setting(&windows, "todoPriorityColors", r##"{"attention":{"color":"#ffff00","updated_at":10}}"##).unwrap();
        super::super::write_setting(&windows, "todoPriorityRingWidth", r#"{"width":3,"updated_at":10}"#).unwrap();
        super::super::write_setting(&android, "todoPriorityColors", r##"{"urgent":{"color":"#ff0000","updated_at":11}}"##).unwrap();
        sync(&mut windows, &remote, false, |lists, todos, _| assert!(!lists && !todos)).unwrap();
        sync(&mut android, &remote, false, |lists, todos, _| assert!(!lists && !todos)).unwrap();
        sync(&mut windows, &remote, false, |lists, todos, _| assert!(!lists && !todos)).unwrap();
        let read_preference = |db: &Connection, key| {
            serde_json::from_str::<serde_json::Value>(&read_setting_string(db, key, "")).unwrap()
        };
        let read_palette = |db: &Connection| read_preference(db, "todoPriorityColors");
        let read_width = |db: &Connection| read_preference(db, "todoPriorityRingWidth")["width"].as_u64().unwrap();
        assert_eq!(read_palette(&windows), read_palette(&android));
        assert_eq!(read_palette(&windows)["urgent"]["color"], "#ff0000");
        assert_eq!(read_palette(&android)["attention"]["color"], "#ffff00");
        assert_eq!(read_width(&android), 3);

        let mut newcomer = Connection::open_in_memory().unwrap();
        lists::migrate(&mut newcomer).unwrap();
        assert!(read_setting_string(&newcomer, "todoPriorityRingWidth", "").is_empty());
        sync(&mut newcomer, &remote, false, |_, _, _| {}).unwrap();
        assert_eq!(read_palette(&newcomer), read_palette(&windows));
        assert_eq!(read_width(&newcomer), 3);

        super::super::write_setting(&android, "todoPriorityColors", r##"{
            "attention":{"color":null,"updated_at":12},"urgent":{"color":"#ff0000","updated_at":11}
        }"##).unwrap();
        sync(&mut android, &remote, false, |_, _, _| {}).unwrap();
        super::super::write_setting(&windows, "todoPriorityRingWidth", r#"{"width":1,"updated_at":13}"#).unwrap();
        sync(&mut windows, &remote, false, |_, _, _| {}).unwrap();
        sync(&mut newcomer, &remote, false, |_, _, _| {}).unwrap();
        assert!(read_palette(&windows)["attention"]["color"].is_null());
        assert!(read_palette(&newcomer)["attention"]["color"].is_null());
        assert_eq!(read_width(&newcomer), 1);

        lists::set_hidden(&android, lists::DEFAULT_ID, true).unwrap();
        sync(&mut android, &remote, false, |_, _, _| {}).unwrap();
        sync(&mut windows, &remote, false, |lists, todos, visibility| {
            assert!(lists);
            assert!(!todos);
            assert_eq!(visibility, [crate::lists::DEFAULT_ID]);
        }).unwrap();
        assert!(lists::read_lists(&windows).unwrap()[0].visibility.unwrap().hidden);
        lists::set_hidden(&windows, lists::DEFAULT_ID, false).unwrap();
        sync(&mut windows, &remote, false, |_, _, _| {}).unwrap();
        sync(&mut android, &remote, false, |_, _, visibility| {
            assert_eq!(visibility, [crate::lists::DEFAULT_ID]);
        }).unwrap();
        assert!(!lists::read_lists(&android).unwrap()[0].visibility.unwrap().hidden);
        android.execute("DELETE FROM todos WHERE id='win'", []).unwrap();
        sync(&mut android, &remote, false, |_, _, _| {}).unwrap();
        sync(&mut windows, &remote, false, |_, _, _| {}).unwrap();
        let (win, _, _, _) = data::merge(&mut windows, None).unwrap();
        let (phone, _, _, _) = data::merge(&mut android, None).unwrap();
        assert!(win.same_data(&phone));
        let mut tasks = windows.prepare("SELECT id FROM todos ORDER BY id").unwrap();
        let ids = tasks.query_map([], |row| row.get::<_, String>(0)).unwrap()
            .collect::<rusqlite::Result<Vec<_>>>().unwrap();
        assert_eq!(ids, ["android", "legacy"]);
        drop(tasks);
        let conflict = Remote {
            client: remote.client.clone(),
            auth: remote.auth.clone(),
            base: remote.base.clone(),
            legacy_path: "/LiteNote/conflict.json".into(),
        };
        let error = sync(&mut windows, &conflict, false, |_, _, _| unreachable!()).unwrap_err();
        assert!(error.contains("/LiteNote/conflict.sync") && error.contains("409 Conflict"));

        let mut end = TcpStream::connect(Url::parse(&remote.base).unwrap().socket_addrs(|| None).unwrap()[0]).unwrap();
        end.write_all(b"END / HTTP/1.1\r\n\r\n").unwrap();
        let cloud = server.join().unwrap();
        assert_eq!(cloud.len(), 4);
        assert_eq!(cloud["/dav/LiteNote/litenote.v2.json"], legacy);
    }

    fn request(stream: &mut TcpStream) -> (String, String, String, String) {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut request_line = line.split_whitespace();
        let method = request_line.next().unwrap().to_owned();
        let path = request_line.next().unwrap().to_owned();
        let mut length = 0;
        let mut destination = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            } else if name.eq_ignore_ascii_case("destination") {
                destination = value.trim().to_owned();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (method, path, destination, String::from_utf8(body).unwrap())
    }
}
