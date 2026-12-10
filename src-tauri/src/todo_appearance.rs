use std::{cmp::Reverse, collections::BTreeMap};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Deserializer, Serialize};
use tauri::{AppHandle, Emitter};

use crate::{lists, now_ms, webdav, SETTINGS_UPDATED_EVENT};

const COLORS_KEY: &str = "todoPriorityColors";
const RING_WIDTH_KEY: &str = "todoPriorityRingWidth";
const PRIORITIES: [&str; 4] = ["none", "attention", "important", "urgent"];

#[derive(Clone, Deserialize, PartialEq, Serialize)]
pub(crate) struct ColorRecord {
    color: Option<String>,
    updated_at: i64,
}

pub(crate) type ColorRecords = BTreeMap<String, ColorRecord>;

#[derive(Deserialize, PartialEq, Serialize)]
pub(crate) struct RingWidthRecord {
    width: u8,
    updated_at: i64,
}

impl RingWidthRecord {
    fn is_valid(&self) -> bool {
        (1..=3).contains(&self.width) && self.updated_at > 0
    }
}

fn valid_color(color: &str) -> bool {
    color
        .as_bytes()
        .split_first()
        .is_some_and(|(&prefix, digits)| {
            prefix == b'#' && digits.len() == 6 && digits.iter().all(u8::is_ascii_hexdigit)
        })
}

pub(crate) fn deserialize_colors<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ColorRecords, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let entries =
        serde_json::from_value::<BTreeMap<String, serde_json::Value>>(value).unwrap_or_default();
    Ok(entries
        .into_iter()
        .filter_map(|(priority, value)| {
            if !PRIORITIES.contains(&priority.as_str()) {
                return None;
            }
            value.get("color")?;
            let mut record: ColorRecord = serde_json::from_value(value).ok()?;
            if record.updated_at <= 0 {
                return None;
            }
            if let Some(color) = &mut record.color {
                if !valid_color(color) {
                    return None;
                }
                color.make_ascii_lowercase();
            }
            Some((priority, record))
        })
        .collect())
}

pub(crate) fn deserialize_ring_width<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RingWidthRecord>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value::<RingWidthRecord>(value)
        .ok()
        .filter(RingWidthRecord::is_valid))
}

fn read_setting(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM settings WHERE key=?1", [key], |row| {
        row.get(0)
    })
    .optional()
}

pub(crate) fn read_colors(conn: &Connection) -> rusqlite::Result<ColorRecords> {
    Ok(read_setting(conn, COLORS_KEY)?
        .and_then(|value| {
            let mut decoder = serde_json::Deserializer::from_str(&value);
            deserialize_colors(&mut decoder).ok()
        })
        .unwrap_or_default())
}

pub(crate) fn read_ring_width(conn: &Connection) -> rusqlite::Result<Option<RingWidthRecord>> {
    Ok(read_setting(conn, RING_WIDTH_KEY)?
        .and_then(|value| {
            serde_json::from_str::<RingWidthRecord>(&value)
                .ok()
                .or_else(|| {
                    let width = value.parse().ok()?;
                    Some(RingWidthRecord {
                        width,
                        updated_at: 1,
                    })
                })
        })
        .filter(RingWidthRecord::is_valid))
}

fn write_setting(conn: &Connection, key: &str, value: &impl Serialize) -> rusqlite::Result<()> {
    let value = serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    conn.execute(
        "INSERT INTO settings (key,value) VALUES (?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub(crate) fn merge_colors(conn: &Connection, incoming: &ColorRecords) -> rusqlite::Result<()> {
    if incoming.is_empty() {
        return Ok(());
    }
    let mut colors = read_colors(conn)?;
    let mut changed = false;
    for (priority, record) in incoming {
        // Resolve equal timestamps consistently, with a reset winning over a color.
        let order = |record: &ColorRecord| (record.updated_at, record.color.is_none());
        if colors
            .get(priority)
            .is_none_or(|current| (order(record), &record.color) > (order(current), &current.color))
        {
            colors.insert(priority.clone(), record.clone());
            changed = true;
        }
    }
    if changed {
        write_setting(conn, COLORS_KEY, &colors)?;
    }
    Ok(())
}

pub(crate) fn merge_ring_width(
    conn: &Connection,
    incoming: Option<&RingWidthRecord>,
) -> rusqlite::Result<()> {
    if let Some(record) = incoming {
        let order = |width: &RingWidthRecord| (width.updated_at, Reverse(width.width));
        if read_ring_width(conn)?
            .as_ref()
            .is_none_or(|current| order(record) > order(current))
        {
            write_setting(conn, RING_WIDTH_KEY, record)?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppearancePatch {
    ring_width: Option<u8>,
    #[serde(default)]
    colors: BTreeMap<String, Option<String>>,
}

fn save_appearance(conn: &mut Connection, patch: AppearancePatch) -> Result<(), String> {
    if patch
        .ring_width
        .is_some_and(|width| !(1..=3).contains(&width))
    {
        return Err("圆环粗细必须为 1 至 3 像素".into());
    }
    if patch.colors.iter().any(|(priority, color)| {
        !PRIORITIES.contains(&priority.as_str())
            || color.as_deref().is_some_and(|color| !valid_color(color))
    }) {
        return Err("无效的待办优先级颜色".into());
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(lists::db_error)?;
    let now = now_ms();
    if let Some(width) = patch.ring_width {
        let updated_at = read_ring_width(&tx)
            .map_err(lists::db_error)?
            .map_or(now, |record| now.max(record.updated_at.saturating_add(1)));
        write_setting(&tx, RING_WIDTH_KEY, &RingWidthRecord { width, updated_at })
            .map_err(lists::db_error)?;
    }
    if !patch.colors.is_empty() {
        let mut colors = read_colors(&tx).map_err(lists::db_error)?;
        for (priority, color) in patch.colors {
            let updated_at = colors
                .get(&priority)
                .map_or(now, |record| now.max(record.updated_at.saturating_add(1)));
            colors.insert(
                priority,
                ColorRecord {
                    color: color.map(|color| color.to_ascii_lowercase()),
                    updated_at,
                },
            );
        }
        write_setting(&tx, COLORS_KEY, &colors).map_err(lists::db_error)?;
    }
    tx.commit().map_err(lists::db_error)
}

#[tauri::command]
pub(crate) async fn set_todo_priority_appearance(
    app: AppHandle,
    patch: AppearancePatch,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        save_appearance(&mut lists::db(&app)?, patch)?;
        let _ = app.emit(
            SETTINGS_UPDATED_EVENT,
            serde_json::json!({ "ts": now_ms(), "source": "rust" }),
        );
        webdav::queue_sync_after_write(&app);
        Ok(())
    })
    .await
    .map_err(|error| format!("后台任务失败: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_implicit_and_reset_supersedes_stale_appearance() {
        let mut db = Connection::open_in_memory().unwrap();
        lists::migrate(&mut db).unwrap();
        assert!(read_colors(&db).unwrap().is_empty());
        assert!(read_ring_width(&db).unwrap().is_none());

        let patch = |json| serde_json::from_str::<AppearancePatch>(json).unwrap();
        save_appearance(&mut db, patch(r#"{"ringWidth":3}"#)).unwrap();
        assert!(read_colors(&db).unwrap().is_empty());
        save_appearance(
            &mut db,
            patch(r##"{"ringWidth":2,"colors":{"attention":"#AABBCC"}}"##),
        )
        .unwrap();
        let stale = read_colors(&db).unwrap();
        let stale_width = read_ring_width(&db).unwrap().unwrap();
        assert_eq!(stale["attention"].color.as_deref(), Some("#aabbcc"));

        save_appearance(
            &mut db,
            patch(r#"{"ringWidth":1,"colors":{"attention":null}}"#),
        )
        .unwrap();
        merge_colors(&db, &stale).unwrap();
        merge_ring_width(&db, Some(&stale_width)).unwrap();
        let saved = read_colors(&db).unwrap();
        assert!(saved["attention"].color.is_none());
        assert!(saved["attention"].updated_at > stale["attention"].updated_at);

        assert!(save_appearance(
            &mut db,
            patch(r#"{"ringWidth":3,"colors":{"attention":"blue"}}"#)
        )
        .is_err());
        assert_eq!(read_ring_width(&db).unwrap().unwrap().width, 1);
    }
}
