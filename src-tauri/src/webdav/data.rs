use std::collections::HashSet;

use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::{
    lists::{self, TodoList, DEFAULT_ID},
    now_ms,
};

pub(super) const VERSION: u32 = 2;

fn default_list() -> String {
    DEFAULT_ID.into()
}

#[derive(Deserialize, Serialize)]
struct Todo {
    id: String,
    text: String,
    completed: bool,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    color_id: Option<String>,
    #[serde(default)]
    due_date: i64,
    #[serde(default)]
    reminded: bool,
    #[serde(default)]
    is_recurring: bool,
    #[serde(default)]
    recurrence_type: String,
    #[serde(default)]
    recurrence_config: String,
    #[serde(default)]
    update_time: i64,
    #[serde(default)]
    create_time: i64,
    #[serde(default)]
    completed_time: i64,
    #[serde(default)]
    sort_order: f64,
    #[serde(default)]
    note: String,
    #[serde(default)]
    progress: i64,
    #[serde(default = "default_list")]
    list_id: String,
}

#[derive(Deserialize, Serialize)]
struct Deletion {
    id: String,
    list_id: String,
    deleted_at: i64,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Snapshot {
    pub version: u32,
    updated_at: i64,
    #[serde(default)]
    lists: Vec<TodoList>,
    todos: Vec<Todo>,
    #[serde(default)]
    deletions: Vec<Deletion>,
}

impl Snapshot {
    pub fn parse(body: &str, version: u32) -> Result<Self, String> {
        let snapshot: Self =
            serde_json::from_str(body).map_err(|e| format!("解析远端数据失败: {e}"))?;
        if snapshot.version != version {
            return Err(format!("不支持的远端数据版本: {}", snapshot.version));
        }
        if version == VERSION {
            snapshot.validate_lists()?;
        }
        Ok(snapshot)
    }

    fn validate_lists(&self) -> Result<(), String> {
        let mut list_ids = HashSet::new();
        let mut active_ids = HashSet::new();
        for list in &self.lists {
            if !lists::valid_id(&list.id) || !list_ids.insert(list.id.as_str()) {
                return Err("远端清单 ID 无效或重复".into());
            }
            if list.id != DEFAULT_ID || !list.name.is_empty() {
                lists::name(&list.name)?;
            }
            if !list.deleted {
                active_ids.insert(list.id.as_str());
            }
        }
        if !active_ids.contains(DEFAULT_ID)
            || self
                .todos
                .iter()
                .any(|todo| !active_ids.contains(todo.list_id.as_str()))
        {
            return Err("远端备份缺少待办所属的清单".into());
        }
        let mut todo_ids = HashSet::new();
        if self
            .todos
            .iter()
            .any(|todo| !todo_ids.insert(todo.id.as_str()))
        {
            return Err("远端待办 ID 重复".into());
        }
        Ok(())
    }
}

fn read_snapshot(conn: &Connection) -> rusqlite::Result<Snapshot> {
    let lists = lists::read_lists(conn)?;
    let mut stmt = conn.prepare(
        "SELECT id,text,completed,pinned,color_id,due_date,reminded,is_recurring,recurrence_type,
           recurrence_config,update_time,create_time,completed_time,sort_order,note,progress,list_id
         FROM todos ORDER BY id",
    )?;
    let todos = stmt
        .query_map([], |row| {
            Ok(Todo {
                id: row.get(0)?,
                text: row.get(1)?,
                completed: row.get(2)?,
                pinned: row.get(3)?,
                color_id: row.get(4)?,
                due_date: row.get(5)?,
                reminded: row.get(6)?,
                is_recurring: row.get(7)?,
                recurrence_type: row.get(8)?,
                recurrence_config: row.get(9)?,
                update_time: row.get(10)?,
                create_time: row.get(11)?,
                completed_time: row.get(12)?,
                sort_order: row.get(13)?,
                note: row.get(14)?,
                progress: row.get(15)?,
                list_id: row.get(16)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = conn.prepare("SELECT id,list_id,deleted_at FROM todo_deletions ORDER BY id")?;
    let deletions = stmt
        .query_map([], |row| {
            Ok(Deletion {
                id: row.get(0)?,
                list_id: row.get(1)?,
                deleted_at: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Snapshot {
        version: VERSION,
        updated_at: now_ms(),
        lists,
        todos,
        deletions,
    })
}

fn upsert_todo(conn: &Connection, todo: &Todo) -> rusqlite::Result<usize> {
    let changed = conn.execute(
        "INSERT INTO todos (id,text,completed,pinned,color_id,due_date,reminded,is_recurring,recurrence_type,
           recurrence_config,update_time,create_time,completed_time,sort_order,note,progress,list_id)
         SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17
         WHERE NOT EXISTS (SELECT 1 FROM todo_deletions WHERE id=?1 AND deleted_at>=?11)
         ON CONFLICT(id) DO UPDATE SET text=excluded.text,completed=excluded.completed,pinned=excluded.pinned,
           color_id=excluded.color_id,due_date=excluded.due_date,reminded=excluded.reminded,
           is_recurring=excluded.is_recurring,recurrence_type=excluded.recurrence_type,
           recurrence_config=excluded.recurrence_config,update_time=excluded.update_time,
           create_time=excluded.create_time,completed_time=excluded.completed_time,sort_order=excluded.sort_order,
           note=excluded.note,progress=excluded.progress,list_id=excluded.list_id
         WHERE excluded.update_time>todos.update_time",
        params![todo.id, todo.text, todo.completed, todo.pinned, todo.color_id.as_deref().unwrap_or("none"),
            todo.due_date, todo.reminded, todo.is_recurring, todo.recurrence_type, todo.recurrence_config,
            todo.update_time, todo.create_time, todo.completed_time, todo.sort_order, todo.note, todo.progress,
            todo.list_id],
    )?;
    if changed != 0 {
        conn.execute("DELETE FROM todo_deletions WHERE id=?1", [&todo.id])?;
    }
    Ok(changed)
}

fn apply_deletion(conn: &Connection, deletion: &Deletion) -> rusqlite::Result<usize> {
    let eligible: bool = conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM todos WHERE id=?1 AND update_time>?2)
           AND NOT EXISTS(SELECT 1 FROM todo_deletions WHERE id=?1 AND deleted_at>=?2)",
        params![deletion.id, deletion.deleted_at],
        |row| row.get(0),
    )?;
    if !eligible {
        return Ok(0);
    }
    let removed = conn.execute("DELETE FROM todos WHERE id=?1", [&deletion.id])?;
    // Replication uses the original deletion timestamp rather than the SQLite trigger's local time.
    conn.execute(
        "INSERT INTO todo_deletions (id,list_id,deleted_at) VALUES (?1,?2,?3)
         ON CONFLICT(id) DO UPDATE SET list_id=excluded.list_id,deleted_at=excluded.deleted_at",
        params![deletion.id, deletion.list_id, deletion.deleted_at],
    )?;
    Ok(removed)
}

fn apply(conn: &Connection, snapshot: &Snapshot) -> rusqlite::Result<(bool, bool)> {
    let mut lists_changed = false;
    for list in &snapshot.lists {
        lists_changed |= lists::upsert_list(conn, list)? != 0;
    }
    let mut todos_changed = false;
    for deletion in &snapshot.deletions {
        todos_changed |= apply_deletion(conn, deletion)? != 0;
    }
    for todo in &snapshot.todos {
        todos_changed |= upsert_todo(conn, todo)? != 0;
    }
    // A peer may add or move a task into a list removed on this device before it receives the removal.
    todos_changed |= conn.execute(
        "UPDATE todos SET list_id=COALESCE(
           (SELECT target.id FROM lists removed JOIN lists target ON target.id=removed.replacement_id
             WHERE removed.id=todos.list_id AND target.deleted=0), 'default'),
           update_time=MAX(update_time+1,COALESCE((SELECT updated_at FROM lists WHERE id=todos.list_id),0))
         WHERE NOT EXISTS (SELECT 1 FROM lists WHERE id=todos.list_id AND deleted=0)", [],
    )? != 0;
    Ok((lists_changed, todos_changed))
}

pub(super) fn merge(
    conn: &mut Connection,
    remote: Option<&Snapshot>,
) -> rusqlite::Result<(Snapshot, bool, bool)> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (lists_changed, todos_changed) = if let Some(remote) = remote {
        apply(&tx, remote)?
    } else {
        (false, false)
    };
    let result = read_snapshot(&tx)?;
    tx.commit()?;
    Ok((result, lists_changed, todos_changed))
}

pub(super) fn restore(conn: &mut Connection, mut snapshot: Snapshot) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if snapshot.version == VERSION {
        tx.execute_batch("DELETE FROM todos; DELETE FROM todo_deletions; DELETE FROM lists;")?;
        apply(&tx, &snapshot)?;
    } else {
        tx.execute("DELETE FROM todos WHERE list_id=?1", [DEFAULT_ID])?;
        for todo in &mut snapshot.todos {
            let in_other_list: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM todos WHERE id=?1 AND list_id<>?2)",
                params![todo.id, DEFAULT_ID],
                |row| row.get(0),
            )?;
            if !in_other_list {
                todo.list_id = DEFAULT_ID.into();
                tx.execute("DELETE FROM todo_deletions WHERE id=?1", [&todo.id])?;
                upsert_todo(&tx, todo)?;
            }
        }
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        lists::migrate(&mut db).unwrap();
        db
    }

    #[test]
    fn syncs_lists_and_moves_then_replicates_deletion_without_reviving_tasks() {
        let mut first = database();
        let mut second = database();
        let id = lists::new_id();
        first
            .execute(
                "INSERT INTO lists (id,name,updated_at) VALUES (?1,'Work',1)",
                [&id],
            )
            .unwrap();
        first.execute_batch("INSERT INTO todos (id,text,sort_order,note,progress) VALUES ('a','Task',3,'Details',40);").unwrap();
        lists::move_todo_in_db(&mut first, "a", DEFAULT_ID, &id).unwrap();
        let original = Snapshot::parse(
            &serde_json::to_string(&read_snapshot(&first).unwrap()).unwrap(),
            VERSION,
        )
        .unwrap();
        merge(&mut second, Some(&original)).unwrap();
        let imported = read_snapshot(&second).unwrap();
        assert_eq!(imported.lists[1].name, "Work");
        assert_eq!(imported.todos[0].list_id, id);
        assert_eq!(imported.todos[0].note, "Details");
        assert_eq!(imported.todos[0].progress, 40);

        lists::move_todo_in_db(&mut second, "a", &id, DEFAULT_ID).unwrap();
        merge(&mut first, Some(&read_snapshot(&second).unwrap())).unwrap();
        assert_eq!(read_snapshot(&first).unwrap().todos[0].list_id, DEFAULT_ID);

        first.execute("DELETE FROM todos WHERE id='a'", []).unwrap();
        merge(&mut second, Some(&read_snapshot(&first).unwrap())).unwrap();
        merge(&mut second, Some(&original)).unwrap();
        assert!(read_snapshot(&second).unwrap().todos.is_empty());
    }

    #[test]
    fn legacy_restore_replaces_only_the_default_list() {
        let mut db = database();
        let id = lists::new_id();
        db.execute(
            "INSERT INTO lists (id,name,updated_at) VALUES (?1,'Work',1)",
            [&id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO todos (id,text,list_id) VALUES ('moved','Current version',?1)",
            [&id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO todos (id,text) VALUES ('old','Old default task')",
            [],
        )
        .unwrap();
        let legacy = Snapshot::parse(
            r#"{
            "version":1,"updated_at":10,"todos":[
                {"id":"moved","text":"Previous version","completed":false},
                {"id":"new","text":"Restored","completed":false}
            ]
        }"#,
            1,
        )
        .unwrap();
        restore(&mut db, legacy).unwrap();
        let todos = read_snapshot(&db).unwrap().todos;
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[0].list_id, id);
        assert_eq!(todos[0].text, "Current version");
        assert_eq!(todos[1].list_id, DEFAULT_ID);
    }
}
