//! Plate's data: the domain model and the request models, with serde.
//!
//! Types only; behaviour lives in `reducer`, `plate`, `requests` and `time`.

use std::fmt;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const TASK_MAX: usize = 240; // a card is tweet-sized
pub const OPEN_MAX: usize = 7; // open cards on the plate at once: more would overwhelm the person
pub const NAME_MAX: usize = 120;
pub const RESPONSE_MAX: usize = 2000;
pub const CHART_POINTS: usize = 24;
pub const IMAGES_MAX: usize = 8; // images on one response or message

/// The actor of what the person does (through the web UI). Agents act under labels, which can't start with `@`.
pub const PERSON: &str = "@person";
/// The actor of what the daemon does by itself: bringing a card onto the plate.
pub const DAEMON: &str = "@plate";
pub const LABEL_MAX: usize = 80;

// ------------------------------------------------------------------ errors

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Invalid,
    NotFound,
    Conflict,
    /// Not this actor's to change: a card belongs to whoever asked and its watchers, a project to its watchers.
    Forbidden,
    Internal,
}

#[derive(Debug, Clone)]
pub struct PlateError {
    pub kind: ErrorKind,
    pub message: String,
    /// Extra fields for the error response.
    pub details: Map<String, Value>,
}

impl PlateError {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        PlateError { kind, message: message.into(), details: Map::new() }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, message)
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Conflict, message)
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Forbidden, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, message)
    }
    pub fn status(&self) -> u16 {
        match self.kind {
            ErrorKind::Invalid => 400,
            ErrorKind::Forbidden => 403,
            ErrorKind::NotFound => 404,
            ErrorKind::Conflict => 409,
            ErrorKind::Internal => 500,
        }
    }
}

impl fmt::Display for PlateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PlateError {}

pub type Result<T> = std::result::Result<T, PlateError>;
// ------------------------------------------------------------------ state

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardState {
    Open,
    /// Added (or replied to) while the plate was full: waits off the plate and comes on by itself, in arrival
    /// order, once a slot frees (see `next_onto_plate`). Not counted in OPEN_MAX.
    Queued,
    /// Off the plate until `deferred_until`, then back by itself (see `due_deferred`). Not counted in OPEN_MAX.
    Deferred,
    SentBack,
    Cancelled,
}

impl CardState {
    pub fn as_str(self) -> &'static str {
        match self {
            CardState::Open => "open",
            CardState::Queued => "queued",
            CardState::Deferred => "deferred",
            CardState::SentBack => "sent_back",
            CardState::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// The person's answer (a send back).
    Response,
    /// Whoever asked answering the person's response.
    Reply,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Message {
    pub kind: MessageKind,
    pub text: Option<String>,
    /// Ids of pasted images (see `Store::add_image`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    pub by: String,
    pub at: String,
}

/// A message from the person to a project: whoever works on it hears it (see `audience`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectMessage {
    /// The id of its `project.message` event, so delivery can be told from the stream's cursors.
    pub id: i64,
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    pub by: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub watchers: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub created_by: String,
    /// Set while archived: an archived project keeps everything (its cards, their threads, its messages) but is off
    /// the plate and takes no new cards or messages until it is unarchived. Its id stays taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    pub messages: Vec<ProjectMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    pub id: String,
    pub task: String,
    pub link: Option<Link>,
    pub project: String,
    #[serde(rename = "from")]
    pub from_: Option<String>,
    pub watchers: Vec<String>,
    pub state: CardState,
    pub created_at: String,
    pub updated_at: String,
    pub created_by: String,
    /// When it last came onto the plate: created, or back with a reply (while queued: when it joined the queue).
    pub waiting_since: String,
    pub thread: Vec<Message>,
    pub closed_at: Option<String>,
    pub closed_by: Option<String>,
    pub response: Option<String>,
    pub cancel_reason: Option<String>,
    /// While deferred: when it comes back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deferred_until: Option<String>,
    /// The person's note when they deferred it, kept until the card is answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub defer_note: Option<String>,
    /// Back on the plate from a defer and not answered since: it goes to the front of its project.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub came_back: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub projects: IndexMap<String, Project>,
    pub items: IndexMap<String, Item>,
}

/// One entry of the append-only log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: i64,
    pub ts: String,
    pub actor: String,
    pub entity_type: String,
    pub entity_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Value,
}

// ------------------------------------------------------------------ request models

/// A patched field: absent (leave it), null (clear it) or a value.
#[derive(Default)]
pub enum Field<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

/// A card's one link (`{label, url}`).
pub struct LinkBody(pub Link);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkRequest {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemCreate {
    #[serde(default)]
    pub task: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub link: Option<LinkBody>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub watchers: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemPatch {
    #[serde(default)]
    pub task: Field<String>,
    #[serde(default)]
    pub project: Field<String>,
    #[serde(default)]
    pub link: Field<LinkBody>,
    #[serde(default)]
    pub from: Field<String>,
    #[serde(default)]
    pub watchers: Field<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplyBody {
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendBack {
    #[serde(default)]
    pub response: Option<String>,
    #[serde(default)]
    pub images: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelBody {
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeferBody {
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectCreate {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub watchers: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPatch {
    #[serde(default)]
    pub name: Field<String>,
    #[serde(default)]
    pub watchers: Field<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectMessageBody {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub images: Option<Vec<String>>,
}

/// A card's validated fields, from a create or a patch.
#[derive(Debug, Default)]
pub struct ItemFields {
    pub task: Option<String>,
    pub link: Option<Option<Link>>,
    pub project: Option<String>,
    pub from_: Option<Option<String>>,
    pub watchers: Option<Vec<String>>,
}
