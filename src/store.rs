//! SQLite event store. Every change is an appended event; state is the replay of the log.
//!
//! Materialized tables (projects, items) are written in the same transaction as each event so the database can
//! be inspected directly; the daemon itself serves from the in-memory replay.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::model::{self, iso, parse_time, CardState, Event, PlateError, Result, State, DAEMON, PERSON};
use crate::presence::{self, Span};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  actor TEXT NOT NULL,
  entity_type TEXT NOT NULL,
  entity_id TEXT NOT NULL,
  type TEXT NOT NULL,
  data_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS events_entity ON events(entity_type, entity_id, id);
CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  created_by TEXT NOT NULL,
  archived_at TEXT
);
CREATE TABLE IF NOT EXISTS items (
  id TEXT PRIMARY KEY,
  task TEXT NOT NULL,
  link_label TEXT,
  link_url TEXT,
  project_id TEXT NOT NULL,
  from_label TEXT,
  state TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  created_by TEXT NOT NULL,
  waiting_since TEXT NOT NULL,
  closed_at TEXT,
  closed_by TEXT,
  response TEXT,
  cancel_reason TEXT,
  deferred_until TEXT,
  defer_note TEXT,
  came_back INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS item_messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  text TEXT,
  images TEXT NOT NULL,
  by TEXT NOT NULL,
  at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS project_messages (
  id INTEGER PRIMARY KEY,
  project_id TEXT NOT NULL,
  text TEXT NOT NULL,
  images TEXT NOT NULL,
  by TEXT NOT NULL,
  at TEXT NOT NULL
);
-- who wants to hear about a project or a card: one row per watcher label (order is lost; state keeps it)
CREATE TABLE IF NOT EXISTS project_watchers (
  project_id TEXT NOT NULL,
  label TEXT NOT NULL,
  PRIMARY KEY (project_id, label)
);
CREATE TABLE IF NOT EXISTS item_watchers (
  item_id TEXT NOT NULL,
  label TEXT NOT NULL,
  PRIMARY KEY (item_id, label)
);
-- delivery, not history: the last event id each label's stream was sent, so a new subscription resumes there
CREATE TABLE IF NOT EXISTS cursors (actor TEXT PRIMARY KEY, last_id INTEGER NOT NULL);
-- pasted images, by content: events refer to them by id; never changed or deleted
CREATE TABLE IF NOT EXISTS images (
  id TEXT PRIMARY KEY,
  mime TEXT NOT NULL,
  bytes BLOB NOT NULL,
  ts TEXT NOT NULL,
  actor TEXT NOT NULL
);
-- when the person could see the plate: a page open, the machine awake and its display on (see presence.rs); not history
CREATE TABLE IF NOT EXISTS presence (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  start TEXT NOT NULL,
  end TEXT NOT NULL
);
";

/// The largest image the daemon takes.
pub const IMAGE_MAX_BYTES: usize = 20 * 1024 * 1024;


pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;
/// Whether the display is on now (see `presence::screen_on`).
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

struct Inner {
    db: Connection,
    state: State,
    last_ts: Option<String>,
    /// Envelopes of the transaction in progress, published once it commits.
    pending: Vec<Value>,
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
    inner: Mutex<Inner>,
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
        Ok(Self::open_with_clock(path, Arc::new(Utc::now))?.with_screen(Arc::new(presence::screen_on)))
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
        let db = Connection::open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        private_file(&path)?; // before WAL: SQLite gives its -wal and -shm files the database's permissions
        db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).map_err(|e| e.to_string())?;
        db.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        let events = read_events(&db, 0, i64::MAX).map_err(|e| e.to_string())?;
        let (state, envelopes) = replay_with_envelopes(&events)?;
        materialize(&db, &state).map_err(|e| e.to_string())?; // keeps the tables in step after a schema change
        let ids = envelopes.iter().map(envelope_id).collect();
        let (published, _) = watch::channel(envelopes.len());
        let cursors = read_cursors(&db).map_err(|e| e.to_string())?;
        Ok(Store {
            path,
            clock,
            screen: Arc::new(|| true),
            inner: Mutex::new(Inner { db, state, last_ts: None, pending: vec![] }),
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

    fn inner(&self) -> MutexGuard<'_, Inner> {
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
        read_events(&self.inner().db, 0, i64::MAX).expect("events are readable")
    }

    /// Recompute state and the materialized tables from the event log.
    pub fn rebuild(&self) -> std::result::Result<State, String> {
        let mut inner = self.inner();
        let events = read_events(&inner.db, 0, i64::MAX).map_err(|e| e.to_string())?;
        let (state, envelopes) = replay_with_envelopes(&events)?;
        inner.state = state;
        {
            let mut feed = self.feed();
            feed.ids = envelopes.iter().map(envelope_id).collect();
            feed.envelopes = envelopes;
        }
        let db = &inner.db;
        db.execute_batch("BEGIN IMMEDIATE; DELETE FROM projects; DELETE FROM items;").map_err(|e| e.to_string())?;
        materialize(db, &inner.state).map_err(|e| e.to_string())?;
        db.execute_batch("COMMIT").map_err(|e| e.to_string())?;
        Ok(inner.state.clone())
    }

    /// Run `f` inside one SQLite transaction; roll back both the database and memory on error.
    fn tx<T>(&self, f: impl FnOnce(&mut Inner, &dyn Fn() -> String) -> Result<T>) -> Result<T> {
        let mut inner = self.inner();
        let snapshot = inner.state.clone();
        let last_ts = inner.last_ts.clone();
        inner.db.execute_batch("BEGIN IMMEDIATE").map_err(db_err)?;
        inner.pending.clear();
        let ts_cell = std::cell::RefCell::new(last_ts.clone());
        let next_ts = || {
            // keep the log monotonic even if the clock steps back
            let mut last = ts_cell.borrow_mut();
            let ts = iso((self.clock)());
            let ts = match last.as_ref() {
                Some(prev) if &ts < prev => prev.clone(),
                _ => ts,
            };
            *last = Some(ts.clone());
            ts
        };
        let result = f(&mut inner, &next_ts).and_then(|r| {
            materialize(&inner.db, &inner.state).map_err(db_err)?;
            inner.db.execute_batch("COMMIT").map_err(db_err)?;
            Ok(r)
        });
        match result {
            Ok(r) => {
                inner.last_ts = ts_cell.into_inner();
                let pending = std::mem::take(&mut inner.pending);
                drop(inner);
                self.publish(pending);
                Ok(r)
            }
            Err(e) => {
                let _ = inner.db.execute_batch("ROLLBACK");
                inner.state = snapshot;
                inner.last_ts = last_ts;
                inner.pending.clear();
                Err(e)
            }
        }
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

    /// Add a card; on a full plate it joins the queue and comes on by itself (see `model::next_onto_plate`).
    pub fn create_item(&self, body: &Value, actor: &str) -> Result<Value> {
        let id = self.tx(|inner, ts| {
            let data = model::validate_item_create(body, &inner.state, actor)?;
            let id = new_item_id(&inner.state)?;
            append(inner, ts(), actor, "item", &id, "item.created", data)?;
            resurface(inner, ts)?;
            Ok(id)
        })?;
        Ok(json!({"item": self.get_item(&id)?}))
    }

    pub fn patch_item(&self, item_id: &str, body: &Value, actor: &str) -> Result<Value> {
        self.tx(|inner, ts| {
            let item = item(&inner.state, item_id)?.clone();
            model::may_change_item(&item, actor)?;
            let fields = model::validate_item_patch(body, &item, &inner.state)?;
            if let Some(data) = fields.update_data() {
                append(inner, ts(), actor, "item", item_id, "item.updated", data)?;
            }
            if let Some(watchers) = fields.watchers.filter(|w| *w != item.watchers) {
                append(inner, ts(), actor, "item", item_id, "item.watchers", json!({"watchers": watchers}))?;
            }
            Ok(())
        })?;
        Ok(json!({"item": self.get_item(item_id)?}))
    }

    /// The person's answer (only the web UI sends it).
    pub fn send_back_item(&self, item_id: &str, body: &Value) -> Result<Value> {
        self.tx(|inner, ts| {
            let data = model::validate_send_back(body, item(&inner.state, item_id)?)?;
            check_images(&inner.db, &data)?;
            append(inner, ts(), PERSON, "item", item_id, "item.sent_back", data)?;
            resurface(inner, ts)
        })?;
        Ok(json!({"item": self.get_item(item_id)?}))
    }

    /// A reply (by whoever asked or watches the card) brings it back onto the plate, or into the queue.
    pub fn reply_item(&self, item_id: &str, body: &Value, actor: &str) -> Result<Value> {
        self.tx(|inner, ts| {
            let it = item(&inner.state, item_id)?;
            model::may_change_item(it, actor)?;
            let data = model::validate_reply(body, it, &inner.state)?;
            append(inner, ts(), actor, "item", item_id, "item.replied", data)?;
            resurface(inner, ts)
        })?;
        Ok(json!({"item": self.get_item(item_id)?}))
    }

    pub fn cancel_item(&self, item_id: &str, body: &Value, actor: &str) -> Result<Value> {
        self.tx(|inner, ts| {
            let it = item(&inner.state, item_id)?;
            let mut body = body.clone();
            let not_mine = body.as_object_mut().and_then(|b| b.remove("not_mine")) == Some(Value::Bool(true));
            if !not_mine {
                model::may_cancel_item(it, actor)?;
            }
            let data = model::validate_cancel(&body, it)?;
            append(inner, ts(), actor, "item", item_id, "item.cancelled", data)?;
            resurface(inner, ts)
        })?;
        Ok(json!({"item": self.get_item(item_id)?}))
    }

    /// The person takes a card off the plate until `when` (see when.rs); the daemon brings it back (`resurface_due`).
    pub fn defer_item(&self, item_id: &str, body: &Value) -> Result<Value> {
        let now = (self.clock)().with_timezone(&chrono::Local);
        self.tx(|inner, ts| {
            let data = model::validate_defer(body, item(&inner.state, item_id)?, &now)?;
            append(inner, ts(), PERSON, "item", item_id, "item.deferred", data)?;
            resurface(inner, ts) // "defer now", or room for a card that was due
        })?;
        Ok(json!({"item": self.get_item(item_id)?}))
    }

    /// Bring the due reminders and queued cards onto the plate, as far as it has room. The daemon calls it on every
    /// beat; a card that leaves the plate makes room for them at once (see `resurface`).
    pub fn resurface_due(&self) {
        let now = iso((self.clock)());
        if model::next_onto_plate(&self.inner().state, &now).is_empty() {
            return;
        }
        let _ = self.tx(|inner, ts| resurface(inner, ts));
    }

    /// The defer command `text` ends with ("…, remind me fri 14:00"), if any: the page shows it before you send.
    pub fn read_defer(&self, body: &Value) -> Result<Value> {
        let text = body.get("text").and_then(Value::as_str).unwrap_or_default();
        let now = (self.clock)().with_timezone(&chrono::Local);
        Ok(json!({"defer": crate::when::command_at_end(text, &now).map(|c| json!({
            "note": c.note, "command": c.command, "when": c.when, "deferred_until": iso(c.until),
        }))}))
    }

    pub fn get_item(&self, item_id: &str) -> Result<Value> {
        let inner = self.inner();
        let it = item(&inner.state, item_id)?;
        let mut v = json!(it);
        let name = inner.state.projects.get(&it.project).map(|p| p.name.clone());
        v.as_object_mut().expect("an item is an object").insert("project_name".into(), json!(name));
        Ok(v)
    }

    /// The plate view, with what only the daemon knows: per project, who of its agents is listening now, and per
    /// card, `attended_secs`: how long it has waited while a page was open, the machine awake and its display on.
    pub fn plate(&self) -> Value {
        self.beat();
        let inner = self.inner();
        let now = iso((self.clock)());
        let mut view = model::plate_view(&inner.state, &now);
        let spans = read_spans(&inner.db).unwrap_or_default();
        let listening: Vec<String> = self.listeners.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        for project in view["projects"].as_array_mut().expect("projects are a list") {
            let id = project["id"].as_str().unwrap_or_default().to_string();
            let mut here: Vec<String> =
                model::agents_on(&inner.state, &id).into_iter().filter(|l| listening.contains(l)).collect();
            here.sort();
            let obj = project.as_object_mut().expect("a project is an object");
            obj.insert("listening".into(), json!(here));
            obj.remove("messages"); // what was said is in the log and `plate project show`; the page doesn't keep it
            for card in obj.get_mut("cards").and_then(Value::as_array_mut).expect("a project has cards") {
                let since = card["waiting_since"].as_str().and_then(parse_time).unwrap_or_default();
                card["attended_secs"] = json!(presence::attended(&spans, since));
            }
        }
        let obj = view.as_object_mut().expect("the plate is an object");
        obj.insert("last_event_id".into(), json!(last_event_id(&inner.db)));
        obj.insert("now".into(), json!(now));
        view
    }

    // -------------------------------------------------------------- projects

    pub fn create_project(&self, body: &Value, actor: &str) -> Result<Value> {
        let id = self.tx(|inner, ts| {
            let (id, data) = model::validate_project_create(body, &inner.state, actor)?;
            append(inner, ts(), actor, "project", &id, "project.created", data)?;
            Ok(id)
        })?;
        Ok(json!({"project": self.get_project(&id)?}))
    }

    pub fn patch_project(&self, project_id: &str, body: &Value, actor: &str) -> Result<Value> {
        self.tx(|inner, ts| {
            let project = live_project(&inner.state, project_id)?.clone();
            model::may_change_project(&project, actor)?;
            let (name, watchers) = model::validate_project_patch(body)?;
            if let Some(name) = name.filter(|n| *n != project.name) {
                append(inner, ts(), actor, "project", project_id, "project.updated", json!({"name": name}))?;
            }
            if let Some(watchers) = watchers.filter(|w| *w != project.watchers) {
                append(inner, ts(), actor, "project", project_id, "project.watchers", json!({"watchers": watchers}))?;
            }
            Ok(())
        })?;
        Ok(json!({"project": self.get_project(project_id)?}))
    }

    /// The person says something to whoever works on a project (only the web UI sends it).
    pub fn message_project(&self, project_id: &str, body: &Value) -> Result<Value> {
        let id = self.tx(|inner, ts| {
            live_project(&inner.state, project_id)?;
            let data = model::validate_project_message(body)?;
            check_images(&inner.db, &data)?;
            append(inner, ts(), PERSON, "project", project_id, "project.message", data)?;
            Ok(inner.db.last_insert_rowid())
        })?;
        let state = self.inner().state.clone();
        let message = state.projects[project_id].messages.iter().find(|m| m.id == id).cloned();
        Ok(json!({"message": message, "audience": model::audience(&state, project_id)}))
    }

    /// Take a project off the plate, keeping everything about it.
    pub fn archive_project(&self, project_id: &str, actor: &str) -> Result<Value> {
        self.tx(|inner, ts| {
            model::may_change_project(live_project(&inner.state, project_id)?, actor)?;
            model::validate_project_archive(project_id, &inner.state)?;
            append(inner, ts(), actor, "project", project_id, "project.archived", json!({}))
        })?;
        Ok(json!({"project": self.get_project(project_id)?}))
    }

    pub fn unarchive_project(&self, project_id: &str, actor: &str) -> Result<Value> {
        self.tx(|inner, ts| {
            let project = any_project(&inner.state, project_id)?;
            model::may_change_project(project, actor)?;
            if project.archived_at.is_none() {
                return Err(PlateError::conflict(format!("project '{project_id}' is not archived")));
            }
            append(inner, ts(), actor, "project", project_id, "project.unarchived", json!({}))
        })?;
        Ok(json!({"project": self.get_project(project_id)?}))
    }

    /// A project, archived or not, with every card it ever had.
    pub fn get_project(&self, project_id: &str) -> Result<Value> {
        let inner = self.inner();
        project_json(&inner.state, any_project(&inner.state, project_id)?)
    }

    /// The live projects, or the archived ones.
    pub fn list_projects(&self, archived: bool) -> Vec<Value> {
        let inner = self.inner();
        let mut list: Vec<&model::Project> =
            inner.state.projects.values().filter(|p| model::is_live(Some(p)) != archived).collect();
        list.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        list.into_iter().map(|p| project_json(&inner.state, p).expect("a project")).collect()
    }

    // -------------------------------------------------------------- images

    /// Keep an image the person pasted; the same bytes always get the same id. Only raster formats: the page shows them.
    pub fn add_image(&self, bytes: &[u8]) -> Result<Value> {
        let actor = PERSON;
        let mime = image_mime(bytes).ok_or_else(|| PlateError::invalid("not a PNG, JPEG, GIF or WebP image"))?;
        if bytes.len() > IMAGE_MAX_BYTES {
            return Err(PlateError::invalid(format!("the image is over {} MB", IMAGE_MAX_BYTES / 1024 / 1024)));
        }
        let hash: String = Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect();
        let id = format!("img-{hash}");
        let at = iso((self.clock)());
        self.inner()
            .db
            .execute(
                "INSERT OR IGNORE INTO images (id, mime, bytes, ts, actor) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, mime, bytes, at, actor],
            )
            .map_err(db_err)?;
        Ok(json!({"image": {"id": id, "mime": mime, "url": format!("/api/images/{id}")}}))
    }

    /// An image's content type and bytes.
    pub fn image(&self, id: &str) -> Result<(String, Vec<u8>)> {
        self.inner()
            .db
            .query_row("SELECT mime, bytes FROM images WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| PlateError::not_found(format!("no image '{id}'")))
    }

    // -------------------------------------------------------------- events

    pub fn last_event_id(&self) -> i64 {
        last_event_id(&self.inner().db)
    }

    /// The newest `limit` events after `since`, oldest first, as the stream sends them (envelopes, see docs/api.md).
    pub fn events(&self, since: i64, limit: usize) -> Value {
        let feed = self.feed();
        let from = feed.ids.partition_point(|&id| id <= since);
        let events = &feed.envelopes[from.max(feed.envelopes.len().saturating_sub(limit))..];
        let last_id = events.last().map_or(since, envelope_id);
        json!({"events": events, "last_id": last_id})
    }

    // -------------------------------------------------------------- stream (docs/api.md)

    /// Index into the envelopes of the first event with id > since (None: only new events).
    pub fn stream_position(&self, since: Option<i64>) -> usize {
        let feed = self.feed();
        match since {
            None => feed.envelopes.len(),
            Some(since) => feed.ids.partition_point(|&id| id <= since),
        }
    }

    /// The envelopes from index `pos` on, the position after them, and whether the store is closed.
    pub fn envelopes_from(&self, pos: usize) -> (Vec<Value>, usize, bool) {
        let feed = self.feed();
        let out = feed.envelopes.get(pos..).map(<[Value]>::to_vec).unwrap_or_default();
        let next = pos + out.len();
        (out, next, feed.closed)
    }

    /// Changes whenever envelopes are published (or the store closes).
    pub fn subscribe(&self) -> watch::Receiver<usize> {
        self.published.subscribe()
    }

    /// Changes whenever who listens changes (or the store closes).
    pub fn subscribe_presence(&self) -> watch::Receiver<u64> {
        self.presence.subscribe()
    }

    /// Count `actor` as listening until the returned guard is dropped.
    pub fn listen(self: &Arc<Self>, actor: &str) -> Listening {
        *self.listeners.lock().unwrap_or_else(|e| e.into_inner()).entry(actor.to_string()).or_default() += 1;
        self.presence.send_modify(|n| *n += 1);
        Listening { store: self.clone(), actor: actor.to_string() }
    }

    // -------------------------------------------------------------- presence

    /// Count a web page as open, which keeps a presence span open, until the returned guard is dropped.
    pub fn page_open(self: &Arc<Self>) -> PageOpen {
        let mut pages = self.pages();
        pages.open += 1;
        if pages.span.is_none() && (self.screen)() {
            pages.span = self.start_span();
        }
        PageOpen { store: self.clone() }
    }

    /// Push the open presence span to now, or start a new one after a sleep or once the display is back on; end it
    /// while the display is off. The daemon calls it every `presence::BEAT`.
    pub fn beat(&self) {
        let mut pages = self.pages();
        if pages.open == 0 {
            return;
        }
        if !(self.screen)() {
            pages.span = None; // the span ends at its last beat
        } else if pages.span.is_none() {
            pages.span = self.start_span();
        } else {
            self.beat_span(&mut pages);
        }
    }

    fn beat_span(&self, pages: &mut Pages) {
        let Some((id, end)) = pages.span else { return };
        let now = (self.clock)();
        pages.span = match presence::beat(end, now) {
            presence::Beat::Extend => {
                let _ = self.inner().db.execute("UPDATE presence SET end = ?1 WHERE id = ?2", params![iso(now), id]);
                Some((id, now))
            }
            presence::Beat::Restart => self.start_span(),
        };
    }

    fn start_span(&self) -> Option<(i64, DateTime<Utc>)> {
        let now = (self.clock)();
        let db = &self.inner().db;
        db.execute("INSERT INTO presence (start, end) VALUES (?1, ?1)", params![iso(now)]).ok()?;
        Some((db.last_insert_rowid(), now))
    }

    /// Where a subscription by `actor` without a starting id begins: after the last event its streams were sent.
    /// A label never seen before starts from now, after the messages to its projects that nobody received yet.
    pub fn resume(&self, actor: &str) -> (usize, Vec<Value>) {
        let feed = self.feed();
        let cursors = self.cursors();
        if let Some(&last) = cursors.get(actor) {
            return (feed.ids.partition_point(|&id| id <= last), vec![]);
        }
        let undelivered = feed
            .envelopes
            .iter()
            .filter(|e| e["type"] == "project.message" && labels(&e["watchers"]).any(|l| l == actor))
            .filter(|e| {
                let id = envelope_id(e);
                !labels(&e["watchers"]).any(|l| l != e["actor"] && cursors.get(l).is_some_and(|&c| c >= id))
            })
            .cloned()
            .collect();
        (feed.envelopes.len(), undelivered)
    }

    /// Record that `actor`'s stream was sent every event up to `id`.
    pub fn delivered(&self, actor: &str, id: i64) {
        {
            let mut cursors = self.cursors();
            if cursors.get(actor).is_some_and(|&c| c >= id) {
                return;
            }
            cursors.insert(actor.to_string(), id);
        }
        let _ = self.inner().db.execute(
            "INSERT INTO cursors (actor, last_id) VALUES (?1, ?2) ON CONFLICT(actor) DO UPDATE SET last_id = excluded.last_id",
            params![actor, id],
        );
    }

    /// Every envelope so far (for tests and debugging).
    pub fn envelopes(&self) -> Vec<Value> {
        self.feed().envelopes.clone()
    }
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
fn check_images(db: &Connection, data: &Value) -> Result<()> {
    for id in labels(&data["images"]) {
        let known: Option<i64> =
            db.query_row("SELECT 1 FROM images WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db_err)?;
        if known.is_none() {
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

fn read_cursors(db: &Connection) -> rusqlite::Result<HashMap<String, i64>> {
    let mut stmt = db.prepare("SELECT actor, last_id FROM cursors")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

/// The watchers of the entity an event is about, in `state`.
fn watchers_of(ev: &Event, state: &State) -> Vec<String> {
    let found = if ev.entity_type == "project" {
        state.projects.get(&ev.entity_id).map(|p| p.watchers.clone())
    } else {
        state.items.get(&ev.entity_id).map(|i| i.watchers.clone())
    };
    found.unwrap_or_default()
}

/// Who an event is for (its envelope's `watchers`), from the state before and after it: the entity's watchers;
/// for a change of watchers, only the labels it added or removed; for a message to a project, its audience.
fn addressed(ev: &Event, before: &[String], state: &State) -> Vec<String> {
    match ev.kind.as_str() {
        "project.message" => model::audience(state, &ev.entity_id),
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
        "id": ev.id, "ts": ev.ts, "type": ev.kind, "entity": ev.entity_type, "entity_id": ev.entity_id,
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
    inner: &mut Inner,
    ts: String,
    actor: &str,
    entity_type: &str,
    entity_id: &str,
    kind: &str,
    data: Value,
) -> Result<()> {
    inner
        .db
        .execute(
            "INSERT INTO events (ts, actor, entity_type, entity_id, type, data_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![ts, actor, entity_type, entity_id, kind, data.to_string()],
        )
        .map_err(db_err)?;
    let ev = Event {
        id: inner.db.last_insert_rowid(),
        ts,
        actor: actor.into(),
        entity_type: entity_type.into(),
        entity_id: entity_id.into(),
        kind: kind.into(),
        data,
    };
    let env = apply_with_envelope(&mut inner.state, &ev).map_err(PlateError::internal)?;
    inner.pending.push(env);
    Ok(())
}

/// Inside a transaction: bring the due reminders and queued cards onto the plate, as many as fit
/// (`model::next_onto_plate`).
fn resurface(inner: &mut Inner, ts: &dyn Fn() -> String) -> Result<()> {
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
        append(inner, now.clone(), DAEMON, "item", &id, "item.resurfaced", data)?;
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

fn materialize(db: &Connection, state: &State) -> rusqlite::Result<()> {
    db.execute_batch(
        "DELETE FROM project_watchers; DELETE FROM item_watchers; DELETE FROM item_messages; DELETE FROM project_messages;",
    )?;
    for (id, p) in &state.projects {
        db.execute(
            "INSERT OR REPLACE INTO projects (id, name, created_at, updated_at, created_by, archived_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, p.name, p.created_at, p.updated_at, p.created_by, p.archived_at],
        )?;
        for label in &p.watchers {
            db.execute("INSERT OR REPLACE INTO project_watchers (project_id, label) VALUES (?1, ?2)", params![id, label])?;
        }
        for m in &p.messages {
            db.execute(
                "INSERT OR REPLACE INTO project_messages (id, project_id, text, images, by, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![m.id, id, m.text, json!(m.images).to_string(), m.by, m.at],
            )?;
        }
    }
    for (id, it) in &state.items {
        let (link_label, link_url) = match &it.link {
            Some(l) => (Some(l.label.clone()), Some(l.url.clone())),
            None => (None, None),
        };
        db.execute(
            "INSERT OR REPLACE INTO items (id, task, link_label, link_url, project_id, from_label, state, created_at, \
             updated_at, created_by, waiting_since, closed_at, closed_by, response, cancel_reason, deferred_until, \
             defer_note, came_back) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                id, it.task, link_label, link_url, it.project, it.from_, it.state.as_str(), it.created_at,
                it.updated_at, it.created_by, it.waiting_since, it.closed_at, it.closed_by, it.response,
                it.cancel_reason, it.deferred_until, it.defer_note, it.came_back as i64
            ],
        )?;
        for label in &it.watchers {
            db.execute("INSERT OR REPLACE INTO item_watchers (item_id, label) VALUES (?1, ?2)", params![id, label])?;
        }
        for m in &it.thread {
            db.execute(
                "INSERT INTO item_messages (item_id, kind, text, images, by, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, m.kind.as_str(), m.text, json!(m.images).to_string(), m.by, m.at],
            )?;
        }
    }
    Ok(())
}

fn read_events(db: &Connection, since: i64, limit: i64) -> rusqlite::Result<Vec<Event>> {
    let mut stmt = db.prepare(
        "SELECT id, ts, actor, entity_type, entity_id, type, data_json FROM events WHERE id > ?1 ORDER BY id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![since, limit], |r| {
        let data: String = r.get(6)?;
        Ok(Event {
            id: r.get(0)?,
            ts: r.get(1)?,
            actor: r.get(2)?,
            entity_type: r.get(3)?,
            entity_id: r.get(4)?,
            kind: r.get(5)?,
            data: serde_json::from_str(&data).unwrap_or(Value::Null),
        })
    })?;
    rows.collect()
}

fn read_spans(db: &Connection) -> rusqlite::Result<Vec<Span>> {
    let mut stmt = db.prepare("SELECT start, end FROM presence ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows
        .filter_map(|r| r.ok())
        .filter_map(|(start, end)| Some(Span { start: parse_time(&start)?, end: parse_time(&end)? }))
        .collect())
}

fn last_event_id(db: &Connection) -> i64 {
    db.query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0)).unwrap_or(0)
}
