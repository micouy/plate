//! Every SQL statement the store runs: the schema's queries, in one place, so the store logic
//! reads as logic.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::attention_span::Span;
use crate::model::{self, iso, parse_time, Actor, Event, State};

use super::schema::SCHEMA;

/// Settings and schema a database is opened with.
pub fn init(db: &Connection) -> rusqlite::Result<()> {
    db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;

    db.execute_batch(SCHEMA)
}

pub fn begin(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("BEGIN IMMEDIATE")
}

pub fn commit(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("COMMIT")
}

pub fn rollback(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("ROLLBACK")
}

/// The materialized tables about to be rebuilt from the log.
pub fn clear_views(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("DELETE FROM projects; DELETE FROM items;")
}

pub fn materialize(db: &Connection, state: &State) -> rusqlite::Result<()> {
    // serde_json keeps object keys sorted, so the stored JSON is stable
    db.execute_batch("DELETE FROM project_watchers; DELETE FROM item_watchers;")?;

    for (id, project) in &state.projects {
        let mut v = json!(project);
        if let Some(o) = v.as_object_mut() {
            o.remove("watchers"); // in project_watchers
        }

        db.execute("INSERT OR REPLACE INTO projects (id, data_json) VALUES (?1, ?2)", params![id, v.to_string()])?;

        for label in &project.watchers {
            db.execute("INSERT OR REPLACE INTO project_watchers (project_id, label) VALUES (?1, ?2)", params![id, label])?;
        }
    }

    for (id, item) in &state.items {
        let mut v = json!(item);
        if let Some(o) = v.as_object_mut() {
            o.remove("watchers"); // in item_watchers
        }

        db.execute("INSERT OR REPLACE INTO items (id, data_json) VALUES (?1, ?2)", params![id, v.to_string()])?;

        for label in &item.watchers {
            db.execute("INSERT OR REPLACE INTO item_watchers (item_id, label) VALUES (?1, ?2)", params![id, label])?;
        }
    }

    Ok(())
}

/// Append an event; returns its id.
pub fn insert_event(db: &Connection, ts: &str, actor: &Actor, entity: &model::Entity, kind: &str, data: &Value) -> rusqlite::Result<i64> {
    let (project_id, item_id) = match entity {
        model::Entity::Project { project_id } => (Some(project_id.as_str()), None),
        model::Entity::Item { item_id } => (None, Some(item_id.as_str())),
    };

    db.execute(
        "INSERT INTO events (ts, actor, project_id, item_id, type, data_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![ts, serde_json::to_string(actor).unwrap(), project_id, item_id, kind, data.to_string()],
    )?;

    Ok(db.last_insert_rowid())
}

pub fn read_events(db: &Connection, since: i64, limit: i64) -> rusqlite::Result<Vec<Event>> {
    let mut stmt = db.prepare(
        "SELECT id, ts, actor, project_id, item_id, type, data_json FROM events WHERE id > ?1 ORDER BY id LIMIT ?2",
    )?;

    let rows = stmt.query_map(params![since, limit], |r| {
        let data: String = r.get(6)?;

        Ok(Event {
            id: r.get(0)?,
            ts: r.get(1)?,
            actor: serde_json::from_str(&r.get::<_, String>(2)?).map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))?,
            entity: match (r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?) {
                (Some(id), _) => model::Entity::Project { project_id: id },
                (None, Some(id)) => model::Entity::Item { item_id: id },
                (None, None) => return Err(rusqlite::Error::InvalidColumnType(3, "entity".into(), rusqlite::types::Type::Null)),
            },
            kind: r.get(5)?,
            data: serde_json::from_str(&data).unwrap_or(Value::Null),
        })
    })?;

    rows.collect()
}

pub fn read_cursors(db: &Connection) -> rusqlite::Result<HashMap<String, i64>> {
    let mut stmt = db.prepare("SELECT actor, last_id FROM cursors")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;

    rows.collect()
}

pub fn save_cursor(db: &Connection, actor: &str, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO cursors (actor, last_id) VALUES (?1, ?2) ON CONFLICT(actor) DO UPDATE SET last_id = excluded.last_id",
        params![actor, id],
    )
    .map(|_| ())
}

pub fn read_spans(db: &Connection) -> rusqlite::Result<Vec<Span>> {
    let mut stmt = db.prepare("SELECT start, end FROM attention_span ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;

    Ok(rows
        .filter_map(|r| r.ok())
        .filter_map(|(start, end)| Some(Span { start: parse_time(&start)?, end: parse_time(&end)? }))
        .collect())
}

pub fn start_span(db: &Connection, now: DateTime<Utc>) -> Option<i64> {
    db.execute("INSERT INTO attention_span (start, end) VALUES (?1, ?1)", params![iso(now)]).ok()?;

    Some(db.last_insert_rowid())
}

pub fn end_span(db: &Connection, id: i64, now: DateTime<Utc>) {
    let _ = db.execute("UPDATE attention_span SET end = ?1 WHERE id = ?2", params![iso(now), id]);
}

pub fn last_event_id(db: &Connection) -> i64 {
    db.query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0)).unwrap_or(0)
}

pub fn insert_image(db: &Connection, id: &str, mime: &str, bytes: &[u8], at: &str, actor: &Actor) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO images (id, mime, bytes, ts, actor) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, mime, bytes, at, serde_json::to_string(actor).unwrap()],
    )
    .map(|_| ())
}

pub fn image(db: &Connection, id: &str) -> rusqlite::Result<Option<(String, Vec<u8>)>> {
    db.query_row("SELECT mime, bytes FROM images WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()
}

pub fn image_exists(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(db.query_row("SELECT 1 FROM images WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).optional()?.is_some())
}
