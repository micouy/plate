//! The database schema.

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts TEXT NOT NULL,
  actor TEXT NOT NULL CHECK (json_valid(actor)),
  project_id TEXT REFERENCES projects(id) DEFERRABLE INITIALLY DEFERRED,
  item_id TEXT REFERENCES items(id) DEFERRABLE INITIALLY DEFERRED,
  type TEXT NOT NULL,
  data_json TEXT NOT NULL,
  CHECK ((project_id IS NULL) <> (item_id IS NULL))
);
CREATE INDEX IF NOT EXISTS events_project ON events(project_id, id);
CREATE INDEX IF NOT EXISTS events_item ON events(item_id, id);
CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY, data_json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY, data_json TEXT NOT NULL);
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
-- when the person could see the plate: a page open, the machine awake and its display on (see attention_span.rs); not history
CREATE TABLE IF NOT EXISTS attention_span (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  start TEXT NOT NULL,
  end TEXT NOT NULL
);
";
