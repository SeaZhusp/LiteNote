use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime};

use crate::{litenote_db_path, now_ms, open_db};

pub(crate) const DEFAULT_ID: &str = "default";
pub(crate) const LISTS_EVENT: &str = "litenote-lists-updated";
pub(crate) const TODOS_EVENT: &str = "litenote-todos-updated";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct TodoList {
    pub id: String,
    pub name: String,
    pub updated_at: i64,
    pub deleted: bool,
    pub replacement_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<ListVisibility>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct ListVisibility {
    pub hidden: bool,
    pub updated_at: i64,
}

pub(crate) fn db<R: Runtime>(app: &AppHandle<R>) -> Result<Connection, String> {
    open_db(&litenote_db_path(app).ok_or("无法获取数据库路径")?)
}

pub(crate) fn initialize<R: Runtime>(app: &AppHandle<R>) -> Result<(), Box<dyn std::error::Error>> {
    let path = litenote_db_path(app).ok_or("无法获取数据库路径")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut conn = db(app)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    migrate(&mut conn)?;
    Ok(())
}

pub(crate) fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS lists (
           id TEXT PRIMARY KEY, name TEXT NOT NULL, updated_at INTEGER NOT NULL,
           deleted INTEGER NOT NULL DEFAULT 0, replacement_id TEXT
         );
         INSERT OR IGNORE INTO lists (id,name,updated_at) VALUES ('default','',0);
         CREATE TABLE IF NOT EXISTS list_visibility (
           list_id TEXT PRIMARY KEY, hidden INTEGER NOT NULL, updated_at INTEGER NOT NULL
         );
         INSERT OR IGNORE INTO list_visibility (list_id,hidden,updated_at)
           SELECT id,1,0 FROM lists WHERE deleted=0 AND EXISTS (
             SELECT 1 FROM settings WHERE (key='mobileHiddenList:' || lists.id AND value='true')
               OR (key=CASE WHEN lists.id='default' THEN 'widgetVisible' ELSE 'window:' || lists.id || ':widgetVisible' END
                   AND value='false')
           );
         CREATE TABLE IF NOT EXISTS todos (
           id TEXT PRIMARY KEY, text TEXT NOT NULL DEFAULT '', color_id TEXT NOT NULL DEFAULT 'none',
           pinned INTEGER NOT NULL DEFAULT 0, completed INTEGER NOT NULL DEFAULT 0,
           completed_time INTEGER NOT NULL DEFAULT 0, sort_order INTEGER NOT NULL DEFAULT 0,
           create_time INTEGER NOT NULL DEFAULT 0, update_time INTEGER NOT NULL DEFAULT 0
         );",
    )?;
    let columns = {
        let mut stmt = tx.prepare("PRAGMA table_info(todos)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()?
    };
    for (name, definition) in [
        ("text", "TEXT NOT NULL DEFAULT ''"),
        ("color_id", "TEXT NOT NULL DEFAULT 'none'"),
        ("pinned", "INTEGER NOT NULL DEFAULT 0"),
        ("completed", "INTEGER NOT NULL DEFAULT 0"),
        ("completed_time", "INTEGER NOT NULL DEFAULT 0"),
        ("sort_order", "INTEGER NOT NULL DEFAULT 0"),
        ("create_time", "INTEGER NOT NULL DEFAULT 0"),
        ("update_time", "INTEGER NOT NULL DEFAULT 0"),
        ("due_date", "INTEGER NOT NULL DEFAULT 0"),
        ("reminded", "INTEGER NOT NULL DEFAULT 0"),
        ("is_recurring", "INTEGER NOT NULL DEFAULT 0"),
        ("recurrence_type", "TEXT NOT NULL DEFAULT 'none'"),
        ("recurrence_config", "TEXT NOT NULL DEFAULT ''"),
        ("note", "TEXT NOT NULL DEFAULT ''"),
        ("progress", "INTEGER NOT NULL DEFAULT 0"),
        ("list_id", "TEXT NOT NULL DEFAULT 'default'"),
    ] {
        if !columns.contains(name) {
            tx.execute_batch(&format!("ALTER TABLE todos ADD COLUMN {name} {definition}"))?;
        }
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS todos_by_list ON todos (list_id, sort_order);
         CREATE TABLE IF NOT EXISTS todo_deletions (
           id TEXT PRIMARY KEY, list_id TEXT NOT NULL, deleted_at INTEGER NOT NULL
         );
         CREATE TRIGGER IF NOT EXISTS record_todo_deletion AFTER DELETE ON todos BEGIN
           INSERT INTO todo_deletions (id,list_id,deleted_at)
           VALUES (old.id,old.list_id,MAX(old.update_time + 1,
             CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)))
           ON CONFLICT(id) DO UPDATE SET list_id=excluded.list_id,
             deleted_at=MAX(deleted_at,excluded.deleted_at);
         END;",
    )?;
    tx.commit()
}

pub(crate) fn read_lists(conn: &Connection) -> rusqlite::Result<Vec<TodoList>> {
    let mut stmt = conn.prepare(
        "SELECT lists.id,name,lists.updated_at,deleted,replacement_id,list_visibility.hidden,list_visibility.updated_at
         FROM lists LEFT JOIN list_visibility ON list_visibility.list_id=lists.id
         ORDER BY lists.id != 'default', lists.rowid",
    )?;
    let rows = stmt.query_map([], |row| {
        let hidden: Option<bool> = row.get(5)?;
        let updated_at: Option<i64> = row.get(6)?;
        Ok(TodoList {
            id: row.get(0)?,
            name: row.get(1)?,
            updated_at: row.get(2)?,
            deleted: row.get(3)?,
            replacement_id: row.get(4)?,
            visibility: hidden.zip(updated_at).map(|(hidden, updated_at)| ListVisibility { hidden, updated_at }),
        })
    })?;
    rows.collect()
}

pub(crate) fn upsert_list(conn: &Connection, list: &TodoList) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO lists (id,name,updated_at,deleted,replacement_id) VALUES (?1,?2,?3,?4,?5)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name,updated_at=excluded.updated_at,
           deleted=excluded.deleted,replacement_id=excluded.replacement_id
         WHERE excluded.updated_at > lists.updated_at
           OR (excluded.updated_at = lists.updated_at AND
               (excluded.deleted, excluded.name, COALESCE(excluded.replacement_id, '')) >
               (lists.deleted, lists.name, COALESCE(lists.replacement_id, '')))",
        params![
            list.id,
            list.name,
            list.updated_at,
            list.deleted,
            list.replacement_id
        ],
    )
}

pub(crate) fn upsert_visibility(conn: &Connection, id: &str, state: ListVisibility) -> rusqlite::Result<()> {
    // Both sides converge even if independent edits have the same timestamp.
    conn.execute(
        "INSERT INTO list_visibility (list_id,hidden,updated_at) VALUES (?1,?2,?3)
         ON CONFLICT(list_id) DO UPDATE SET hidden=excluded.hidden,updated_at=excluded.updated_at
         WHERE (excluded.updated_at,excluded.hidden)>(list_visibility.updated_at,list_visibility.hidden)",
        params![id, state.hidden, state.updated_at],
    )?;
    Ok(())
}

pub(crate) fn set_hidden(conn: &Connection, id: &str, hidden: bool) -> Result<(), String> {
    let changed = conn.execute(
        "INSERT INTO list_visibility (list_id,hidden,updated_at)
         SELECT id,?2,?3 FROM lists WHERE id=?1 AND deleted=0
         ON CONFLICT(list_id) DO UPDATE SET hidden=excluded.hidden,updated_at=MAX(excluded.updated_at,list_visibility.updated_at+1)",
        params![id, hidden, now_ms()],
    ).map_err(db_error)?;
    if changed == 0 {
        return Err("清单不存在或已删除".into());
    }
    Ok(())
}

pub(crate) fn name(input: &str) -> Result<&str, String> {
    let input = input.trim();
    if input.is_empty() || input.chars().count() > 48 || input.chars().any(char::is_control) {
        return Err("清单名称须为 1–48 个字符，且不能包含控制字符".into());
    }
    Ok(input)
}

pub(crate) fn valid_id(id: &str) -> bool {
    id == DEFAULT_ID || (id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub(crate) fn active(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM lists WHERE id=?1 AND deleted=0)",
        [id],
        |row| row.get(0),
    )
}

pub(crate) fn new_id() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn move_todo_in_db(
    conn: &mut Connection,
    todo_id: &str,
    source: &str,
    target: &str,
) -> Result<(), String> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    if source == target || !active(&tx, target).map_err(db_error)? {
        return Err("目标清单不存在或已删除".into());
    }
    let changed = tx.execute(
        "UPDATE todos SET list_id=?3, sort_order=1 + (SELECT COALESCE(MAX(sort_order),0) FROM todos WHERE list_id=?3),
           update_time=MAX(?4,update_time+1) WHERE id=?1 AND list_id=?2",
        params![todo_id, source, target, now_ms()],
    ).map_err(db_error)?;
    if changed == 0 {
        return Err("待办已移动或删除".into());
    }
    tx.commit().map_err(db_error)
}

pub(crate) fn delete_list_in_db(
    conn: &mut Connection,
    source: &str,
    target: Option<&str>,
) -> Result<(), String> {
    if source == DEFAULT_ID {
        return Err("默认清单不能删除".into());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    if !active(&tx, source).map_err(db_error)? {
        return Err("清单不存在或已删除".into());
    }
    if let Some(target) = target {
        if target == source || !active(&tx, target).map_err(db_error)? {
            return Err("目标清单不存在或已删除".into());
        }
        let offset: f64 = tx
            .query_row(
                "SELECT CAST(COALESCE(MAX(sort_order),0) AS REAL) FROM todos WHERE list_id=?1",
                [target],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        tx.execute(
            "WITH ordered AS MATERIALIZED (SELECT id, ROW_NUMBER() OVER (ORDER BY sort_order,id) AS position
             FROM todos WHERE list_id=?1)
             UPDATE todos SET list_id=?2,sort_order=?3+(SELECT position FROM ordered WHERE ordered.id=todos.id),
               update_time=MAX(?4,update_time+1) WHERE list_id=?1",
            params![source, target, offset, now_ms()],
        ).map_err(db_error)?;
    } else if tx
        .query_row(
            "SELECT 1 FROM todos WHERE list_id=?1 LIMIT 1",
            [source],
            |_| Ok(()),
        )
        .optional()
        .map_err(db_error)?
        .is_some()
    {
        return Err("请选择接收待办的清单".into());
    }
    tx.execute(
        "UPDATE lists SET deleted=1,replacement_id=?2,updated_at=MAX(?3,updated_at+1) WHERE id=?1",
        params![source, target, now_ms()],
    )
    .map_err(db_error)?;
    tx.commit().map_err(db_error)
}

pub(crate) fn db_error(error: rusqlite::Error) -> String {
    format!("数据库操作失败: {error}")
}

pub(crate) fn notify_todos<R: Runtime>(app: &AppHandle<R>, list_ids: Option<&[&str]>) {
    let _ = app.emit(
        TODOS_EVENT,
        serde_json::json!({"source": "rust", "listIds": list_ids}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_existing_todos_to_the_default_list_and_preserves_settings() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO settings VALUES ('locked','true');
             CREATE TABLE todos (id TEXT PRIMARY KEY,text TEXT NOT NULL,note TEXT NOT NULL);
             INSERT INTO todos VALUES ('old','Existing task','My note');",
        )
        .unwrap();
        migrate(&mut db).unwrap();
        migrate(&mut db).unwrap();
        let todo: (String, String) = db
            .query_row("SELECT list_id,note FROM todos WHERE id='old'", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(todo, (DEFAULT_ID.into(), "My note".into()));
        assert!(crate::read_setting_bool(&db, "locked", false));
        assert_eq!(read_lists(&db).unwrap().len(), 1);
    }

    #[test]
    fn moves_todos_and_requires_a_destination_before_deleting_a_nonempty_list() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let source = new_id();
        let target = new_id();
        for (id, name) in [(&source, "Work"), (&target, "Home")] {
            db.execute(
                "INSERT INTO lists (id,name,updated_at) VALUES (?1,?2,1)",
                params![id, name],
            )
            .unwrap();
        }
        for (id, list, order) in [
            ("a", &source, 9),
            ("b", &source, 2),
            ("c", &source, 5),
            ("d", &target, 4),
        ] {
            db.execute(
                "INSERT INTO todos (id,list_id,sort_order,note) VALUES (?1,?2,?3,'kept')",
                params![id, list, order],
            )
            .unwrap();
        }
        assert!(delete_list_in_db(&mut db, &source, None).is_err());
        assert!(active(&db, &source).unwrap());
        move_todo_in_db(&mut db, "a", &source, &target).unwrap();
        assert!(move_todo_in_db(&mut db, "a", &source, DEFAULT_ID).is_err());
        delete_list_in_db(&mut db, &source, Some(&target)).unwrap();
        assert!(!active(&db, &source).unwrap());
        let mut query = db
            .prepare("SELECT id FROM todos WHERE list_id=?1 AND note='kept' ORDER BY sort_order")
            .unwrap();
        let ids: Vec<_> = query
            .query_map([target], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(ids, ["d", "a", "b", "c"]);
    }
}
