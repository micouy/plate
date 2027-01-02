//! SQLite event store. Every change is an appended event; state is the replay of the log.
//!
//! Materialized tables (projects, items) are written in the same transaction as each event so the database can
//! be inspected directly; the daemon itself serves from the in-memory replay.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::model::{self, iso, parse_time, Actor, CardState, Event, PlateError, Result, State};
use crate::attention_span;

mod cards;
mod events;
mod images;
mod presence;
mod projects;
mod queries;
mod schema;
mod stream;


/// The largest image the daemon takes.
pub const IMAGE_MAX_BYTES: usize = 20 * 1024 * 1024;


pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;
/// Whether the display is on now (see `attention_span::screen_on`).
pub type Screen = Arc<dyn Fn() -> bool + Send + Sync>;

/// The database: `$PLATE_DB`, else `~/.plate/plate.db`. A set but empty `PLATE_DB` is a mistake, not the default.
pub fn db_path() -> std::result::Result<PathBuf, String> {
    match std::env::var_os("PLATE_DB") {
        Some(p) if p.is_empty() => Err("PLATE_DB is set but empty; unset it for ~/.plate/plate.db".into()),
        Some(p) => Ok(PathBuf::from(p)),
        None => Ok(home().join(".plate").join("plate.db")),
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn db_err(e: rusqlite::Error) -> PlateError {
    PlateError::internal(format!("database: {e}"))
}

/// A write in progress: the database, the state it changes, and the envelopes of the transaction.
struct StoreState {
    db: queries::Db,
    state: State,
    last_ts: Option<String>,
    /// Envelopes of the transaction in progress, published once it commits.
    pending: Vec<Value>,
}

impl StoreState {
    /// Run `f` as one write: a transaction that materializes the state's tables and commits, or rolls back.
    fn write<T>(&mut self, f: impl FnOnce(&mut StoreState, &dyn Fn() -> String) -> Result<T>, clock: &Clock) -> Result<T> {
        let snapshot = self.state.clone();
        let last_ts = self.last_ts.clone();
        self.pending.clear();
        self.db.begin().map_err(db_err)?;
        let ts_cell = std::cell::RefCell::new(last_ts.clone());
        let next_ts = || {
            // keep the log monotonic even if the clock steps back
            let mut last = ts_cell.borrow_mut();
            let ts = iso(clock());
            let ts = match last.as_ref() {
                Some(prev) if &ts < prev => prev.clone(),
                _ => ts,
            };
            *last = Some(ts.clone());
            ts
        };
        let result = f(self, &next_ts).and_then(|r| {
            self.db.materialize(&self.state).map_err(db_err)?;
            self.db.commit().map_err(db_err)?;

            Ok(r)
        });
        match result {
            Ok(r) => {
                self.last_ts = ts_cell.into_inner();

                Ok(r)
            }
            Err(e) => {
                let _ = self.db.rollback();
                self.state = snapshot;
                self.last_ts = last_ts;
                self.pending.clear();

                Err(e)
            }
        }
    }
}

/// Envelopes (see docs/api.md) of every committed event, in id order, for /api/stream replay.
struct Feed {
    envelopes: Vec<Value>,
    ids: Vec<i64>,
    closed: bool,
}

pub struct Store {
    pub path: PathBuf,
    clock: Clock,
    screen: Screen,
    inner: Mutex<StoreState>,
    feed: Mutex<Feed>,
    /// The number of envelopes so far; stream subscribers wait on its changes.
    published: watch::Sender<usize>,
    /// Label -> the last event id its stream was sent (mirrors the cursors table).
    cursors: Mutex<HashMap<String, i64>>,
    /// Label -> the number of its streams open now.
    listeners: Mutex<HashMap<String, usize>>,
    /// Bumped when who listens changes: the web UI refreshes on it.
    presence: watch::Sender<u64>,
    pages: Mutex<Pages>,
}

/// The web pages open now, and the presence span they keep open: its row and its last beat.
struct Pages {
    open: usize,
    span: Option<(i64, DateTime<Utc>)>,
}

/// One open web page; dropping it (the page closed) ends the presence span once no page is left.
pub struct PageOpen {
    store: Arc<Store>,
}

impl Drop for PageOpen {
    fn drop(&mut self) {
        let mut pages = self.store.pages();
        pages.open -= 1;
        if pages.open == 0 {
            self.store.beat_span(&mut pages);
            pages.span = None;
        }
    }
}

/// One labeled stream subscription; dropping it (the connection closed) stops counting the label as listening.
pub struct Listening {
    store: Arc<Store>,
    actor: String,
}

impl Drop for Listening {
    fn drop(&mut self) {
        {
            let mut listeners = self.store.listeners.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = listeners.get_mut(&self.actor) {
                *n -= 1;
                if *n == 0 {
                    listeners.remove(&self.actor);
                }
            }
        }
        self.store.presence.send_modify(|n| *n += 1);
    }
}

impl Store {
    pub fn open(path: Option<PathBuf>) -> std::result::Result<Store, String> {
        Ok(Self::open_with_clock(path, Arc::new(Utc::now))?.with_screen(Arc::new(attention_span::screen_on)))
    }

    /// With an injected clock (tests), and a display that is always on until `with_screen` says otherwise.
    pub fn open_with_clock(path: Option<PathBuf>, clock: Clock) -> std::result::Result<Store, String> {
        let path = match path {
            Some(p) => p,
            None => db_path()?,
        };
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            private_dir(dir)?;
        }
        let db = queries::Db::open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        private_file(&path)?; // before WAL: SQLite gives its -wal and -shm files the database's permissions
        let events = db.read_events(0, i64::MAX).map_err(|e| e.to_string())?;
        let (state, envelopes) = replay_with_envelopes(&events)?;
        let inner = StoreState { db, state, last_ts: None, pending: vec![] };
        // the tables may lag behind a schema change; bring them in step
        inner.db.begin().map_err(|e| e.to_string())?;
        inner.db.materialize(&inner.state).map_err(|e| e.to_string())?;
        inner.db.commit().map_err(|e| e.to_string())?;
        let ids = envelopes.iter().map(envelope_id).collect();
        let (published, _) = watch::channel(envelopes.len());
        let cursors = inner.db.read_cursors().map_err(|e| e.to_string())?;
        Ok(Store {
            path,
            clock,
            screen: Arc::new(|| true),
            inner: Mutex::new(inner),
            feed: Mutex::new(Feed { envelopes, ids, closed: false }),
            published,
            cursors: Mutex::new(cursors),
            listeners: Mutex::new(HashMap::new()),
            presence: watch::channel(0).0,
            pages: Mutex::new(Pages { open: 0, span: None }),
        })
    }

    pub fn with_screen(mut self, screen: Screen) -> Store {
        self.screen = screen;

        self
    }

    fn inner(&self) -> MutexGuard<'_, StoreState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn feed(&self) -> MutexGuard<'_, Feed> {
        self.feed.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pages(&self) -> MutexGuard<'_, Pages> {
        self.pages.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cursors(&self) -> MutexGuard<'_, HashMap<String, i64>> {
        self.cursors.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ends every stream subscription.
    pub fn close(&self) {
        self.feed().closed = true;
        self.published.send_modify(|_| {});
        self.presence.send_modify(|n| *n += 1);
    }

    pub fn state(&self) -> State {
        self.inner().state.clone()
    }

    pub fn read_events(&self) -> Vec<Event> {
        self.inner().db.read_events(0, i64::MAX).expect("events are readable")
    }

    /// Recompute state and the materialized tables from the event log.
    pub fn rebuild(&self) -> std::result::Result<State, String> {
        let mut inner = self.inner();
        let events = inner.db.read_events(0, i64::MAX).map_err(|e| e.to_string())?;
        let (state, envelopes) = replay_with_envelopes(&events)?;
        inner.state = state;
        {
            let mut feed = self.feed();
            feed.ids = envelopes.iter().map(envelope_id).collect();
            feed.envelopes = envelopes;
        }
        inner.db.begin().map_err(|e| e.to_string())?;
        inner.db.clear_views().map_err(|e| e.to_string())?;
        inner.db.materialize(&inner.state).map_err(|e| e.to_string())?;
        inner.db.commit().map_err(|e| e.to_string())?;

        Ok(inner.state.clone())
    }

    /// Run `f` as one write: a transaction that materializes the state's tables and commits.
    fn tx<T>(&self, f: impl FnOnce(&mut StoreState, &dyn Fn() -> String) -> Result<T>) -> Result<T> {
        let mut inner = self.inner();
        let r = inner.write(f, &self.clock)?;
        let pending = std::mem::take(&mut inner.pending);
        drop(inner);
        self.publish(pending);

        Ok(r)
    }

    /// Hand the committed transaction's envelopes to stream subscribers.
    fn publish(&self, pending: Vec<Value>) {
        if pending.is_empty() {
            return;
        }
        let n = {
            let mut feed = self.feed();
            feed.ids.extend(pending.iter().map(envelope_id));
            feed.envelopes.extend(pending);
            feed.envelopes.len()
        };
        self.published.send_replace(n);
    }

    // -------------------------------------------------------------- cards
}

// ------------------------------------------------------------------ helpers

fn item<'a>(state: &'a State, item_id: &str) -> Result<&'a model::Item> {
    state.items.get(item_id).ok_or_else(|| PlateError::not_found(format!("no card '{item_id}'")))
}

fn live_project<'a>(state: &'a State, project_id: &str) -> Result<&'a model::Project> {
    state
        .projects
        .get(project_id)
        .filter(|p| model::is_live(Some(p)))
        .ok_or_else(|| PlateError::not_found(format!("no project '{project_id}'")))
}

fn any_project<'a>(state: &'a State, project_id: &str) -> Result<&'a model::Project> {
    state.projects.get(project_id).ok_or_else(|| PlateError::not_found(format!("no project '{project_id}'")))
}

/// A project with its open card ids, and every card it ever had (oldest first) with how it ended.
fn project_json(state: &State, project: &model::Project) -> Result<Value> {
    let mut cards: Vec<&model::Item> = state.items.values().filter(|i| i.project == project.id).collect();
    cards.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    let open: Vec<&str> = cards.iter().filter(|i| i.state == CardState::Open).map(|i| i.id.as_str()).collect();
    let all: Vec<Value> = cards
        .iter()
        .map(|i| json!({"id": i.id, "task": i.task, "state": i.state, "created_at": i.created_at,
                        "closed_at": i.closed_at, "response": i.response, "cancel_reason": i.cancel_reason}))
        .collect();
    let mut v = json!(project);
    let obj = v.as_object_mut().expect("a project is an object");
    obj.insert("open_items".into(), json!(open));
    obj.insert("cards".into(), json!(all));

    Ok(v)
}

/// Every image a response or message names must have been uploaded.
fn check_images(db: &queries::Db, data: &Value) -> Result<()> {
    for id in labels(&data["images"]) {
        if !db.image_exists(id).map_err(db_err)? {
            return Err(PlateError::invalid(format!("no image '{id}'; upload it first (POST /api/images)")));
        }
    }

    Ok(())
}

/// The content type of a PNG, JPEG, GIF or WebP image, by its first bytes.
fn image_mime(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// A new card id: "p-" and 4 hex digits while they last, then more.
fn new_item_id(state: &State) -> Result<String> {
    for digits in [4, 6, 8] {
        for _ in 0..1000 {
            let n = rand::random::<u32>() & ((1u64 << (4 * digits)) - 1) as u32;
            let id = format!("p-{n:0digits$x}");
            if !state.items.contains_key(&id) {
                return Ok(id);
            }
        }
    }

    Err(PlateError::internal("no free card id"))
}

fn envelope_id(env: &Value) -> i64 {
    env["id"].as_i64().unwrap_or_default()
}

fn labels(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str)
}


/// The watchers of the entity an event is about, in `state`.
fn watchers_of(ev: &Event, state: &State) -> Vec<String> {
    let found = match &ev.entity {
        model::Entity::Project { project_id } => state.projects.get(project_id).map(|p| p.watchers.clone()),
        model::Entity::Item { item_id } => state.items.get(item_id).map(|i| i.watchers.clone()),
    };

    found.unwrap_or_default()
}

/// Who an event is for (its envelope's `watchers`), from the state before and after it: the entity's watchers;
/// for a change of watchers, only the labels it added or removed; for a message to a project, its audience.
fn addressed(ev: &Event, before: &[String], state: &State) -> Vec<String> {
    match ev.kind.as_str() {
        "project.message" => model::audience(state, ev.entity.id()),
        "item.watchers" | "project.watchers" => {
            let after = watchers_of(ev, state);
            let added = after.iter().filter(|w| !before.contains(w));
            let removed = before.iter().filter(|w| !after.contains(w));

            added.chain(removed).cloned().collect()
        }
        _ => watchers_of(ev, state),
    }
}

/// Apply `ev` to `state` and return its envelope (see docs/api.md).
fn apply_with_envelope(state: &mut State, ev: &Event) -> std::result::Result<Value, String> {
    let before = watchers_of(ev, state);
    model::apply(state, ev)?;
    Ok(json!({
        "id": ev.id, "ts": ev.ts, "type": ev.kind, "entity": ev.entity,
        "actor": ev.actor, "watchers": addressed(ev, &before, state), "data": ev.data,
    }))
}

fn replay_with_envelopes(events: &[Event]) -> std::result::Result<(State, Vec<Value>), String> {
    let mut state = State::default();
    let mut envelopes = Vec::with_capacity(events.len());
    for ev in events {
        envelopes.push(apply_with_envelope(&mut state, ev)?);
    }

    Ok((state, envelopes))
}

fn append(
    inner: &mut StoreState,
    ts: String,
    actor: &Actor,
    entity: &model::Entity,
    kind: &str,
    data: Value,
) -> Result<i64> {
    let id = inner.db.insert_event(&ts, actor, entity, kind, &data).map_err(db_err)?;
    let ev = Event {
        id,
        ts,
        actor: actor.clone(),
        entity: entity.clone(),
        kind: kind.into(),
        data,
    };
    let env = apply_with_envelope(&mut inner.state, &ev).map_err(PlateError::internal)?;
    inner.pending.push(env);

    Ok(id)
}

/// Inside a transaction: bring the due reminders and queued cards onto the plate, as many as fit
/// (`model::next_onto_plate`).
fn resurface(inner: &mut StoreState, ts: &dyn Fn() -> String) -> Result<()> {
    let now = ts();
    for id in model::next_onto_plate(&inner.state, &now) {
        // what it waited as: a deferred card carries the person's time and note, for its agent to read
        let it = &inner.state.items[&id];
        let data = match it.state {
            CardState::Deferred => {
                let mut d = json!({"was": "deferred", "deferred_until": it.deferred_until});
                if let Some(note) = &it.defer_note {
                    d["note"] = json!(note);
                }

                d
            }
            _ => json!({"was": "queued"}),
        };
        append(inner, now.clone(), &Actor::Daemon, &model::Entity::item(&id), "item.resurfaced", data)?;
    }

    Ok(())
}

/// Create `dir` if needed; a directory Plate creates is readable by its owner only (it holds the answers).
pub fn private_dir(dir: &std::path::Path) -> std::result::Result<(), String> {
    if dir.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot restrict {}: {e}", dir.display()))?;
    }

    Ok(())
}

/// The database is readable by its owner only.
fn private_file(path: &std::path::Path) -> std::result::Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot restrict {}: {e}", path.display()))?;
    }
    let _ = path;

    Ok(())
}




