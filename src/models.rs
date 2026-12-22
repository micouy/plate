//! Plate's data: the domain model and the request models, with serde.
//!
//! Types only: constants, errors, structs, enums and their impls. Behaviour lives in `logic`.
//! A request field is its own type, validated as it parses (shape: trimmed, length, hidden
//! characters, and one line where the field is one). Whether a field may be empty, and how fields
//! combine, is the endpoint's business and stays in `logic`.

use std::fmt;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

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

/// Trimmed, within `max` characters, no control (but newlines and tabs), bidi or zero-width characters.
fn text_shape(raw: &str, name: &str, max: usize) -> Result<String> {
    let s = raw.trim();
    let n = s.chars().count();
    if n > max {
        return Err(PlateError::invalid(format!("{name} is {n} characters; the limit is {max}")));
    }
    if let Some(c) = s.chars().find(|&c| {
        (c.is_control() && c != '\n' && c != '\t')
            || ('\u{202A}'..='\u{202E}').contains(&c)
            || ('\u{2066}'..='\u{2069}').contains(&c)
            || ('\u{200B}'..='\u{200D}').contains(&c)
            || c == '\u{2060}'
            || c == '\u{FEFF}'
    }) {
        return Err(PlateError::invalid(format!("{name} holds U+{:04X}, an invisible or control character; remove it", c as u32)));
    }
    Ok(s.to_string())
}

/// As `text_shape`, and one line (a name, label or link part).
fn line_shape(raw: &str, name: &str, max: usize) -> Result<String> {
    let s = text_shape(raw, name, max)?;
    if s.contains(['\n', '\t']) {
        return Err(PlateError::invalid(format!("{name} must be one line, without tabs")));
    }
    Ok(s)
}

/// As `line_shape`, and a label can't start with `@` (`@person` and `@plate` are reserved).
fn label_shape(raw: &str, name: &str, max: usize) -> Result<String> {
    let s = line_shape(raw, name, max)?;
    if s.starts_with('@') {
        return Err(PlateError::invalid(format!("{name} '{s}': a label can't start with @ (@person and @plate are reserved)")));
    }
    Ok(s)
}

macro_rules! text_field {
    ($(#[$m:meta])* $name:ident, $label:literal, $max:expr, $shape:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = PlateError;
            fn try_from(raw: String) -> Result<Self> {
                Ok($name($shape(&raw, $label, $max)?))
            }
        }
    };
}

text_field!(/// A label: one line, at most `LABEL_MAX`, not starting with `@` (`@person` and `@plate` are reserved).
    Label, "label", LABEL_MAX, label_shape);
text_field!(/// A project or card name: one line, at most `NAME_MAX`.
    Name, "name", NAME_MAX, line_shape);
text_field!(/// A card's message text: at most `TASK_MAX`.
    MessageText, "text", TASK_MAX, text_shape);
text_field!(/// A person's response or note: at most `RESPONSE_MAX`.
    Response, "response", RESPONSE_MAX, text_shape);
text_field!(/// A note left with a defer: at most `RESPONSE_MAX`.
    Note, "note", RESPONSE_MAX, text_shape);
text_field!(/// A cancellation reason: at most 2000 characters.
    Reason, "reason", 2000, text_shape);
text_field!(/// The id of a project a card points at: at most 64 characters.
    ProjectRef, "project", 64, text_shape);
text_field!(/// The id of an uploaded image: at most 64 characters.
    ImageId, "image id", 64, text_shape);
text_field!(/// When a deferred card comes back, as written by the person: at most 200 characters.
    When, "when", 200, text_shape);
text_field!(/// A link's label: one line, at most 80 characters.
    LinkLabel, "link label", 80, line_shape);

macro_rules! card_text {
    ($(#[$m:meta])* $name:ident, $label:literal, $holds:literal) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = PlateError;
            fn try_from(raw: String) -> Result<Self> {
                let s = text_shape(&raw, $label, usize::MAX)?;
                let n = s.chars().count();
                if n > TASK_MAX {
                    return Err(PlateError::invalid(format!("{} is {n} characters; a {} holds at most {TASK_MAX}", $label, $holds)));
                }
                Ok($name(s))
            }
        }
    };
}

card_text!(/// What the person must do: at most `TASK_MAX`.
    Task, "task", "card");
card_text!(/// An agent's answer to the person: at most `TASK_MAX`.
    Reply, "text", "reply");

/// A link url: one line, at most 2000 characters, `http://` or `https://`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Url(String);

impl Url {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn into_string(self) -> String {
        self.0
    }
}

impl TryFrom<String> for Url {
    type Error = PlateError;
    fn try_from(raw: String) -> Result<Self> {
        let s = line_shape(&raw, "link url", 2000)?;
        let scheme = s.get(..8).unwrap_or(&s).to_ascii_lowercase();
        if !(scheme.starts_with("http://") || scheme.starts_with("https://")) {
            return Err(PlateError::invalid(format!("link url must start with http:// or https:// ({s})")));
        }
        Ok(Url(s))
    }
}

/// A project id: a slug (lowercase letters, digits, `-`, `.`, `_`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Slug(String);

impl Slug {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn into_string(self) -> String {
        self.0
    }
}

impl TryFrom<String> for Slug {
    type Error = PlateError;
    fn try_from(raw: String) -> Result<Self> {
        let s = raw.trim();
        let mut chars = s.chars();
        let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if !(first_ok && s.len() <= 63 && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))) {
            return Err(PlateError::invalid("id must be a slug: lowercase letters, digits, '-', '.', '_' (e.g. ci-creds)"));
        }
        Ok(Slug(s.to_string()))
    }
}

/// A patched field: absent (leave it), null (clear it) or a value.
#[derive(Default)]
pub enum Field<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

impl<T> Field<T> {
    pub fn absent(&self) -> bool {
        matches!(self, Field::Absent)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Ok(match Option::<T>::deserialize(d)? {
            Some(v) => Field::Value(v),
            None => Field::Null,
        })
    }
}

/// A card's one link (`{label, url}`); a list, not an object, is refused with its own message.
pub struct LinkBody(pub Link);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkRequest {
    #[serde(default)]
    url: Option<Url>,
    #[serde(default)]
    label: Option<LinkLabel>,
}

impl LinkBody {
    /// The link, refusing one with no url.
    pub fn into_link(self) -> Result<Link> {
        Ok(self.0)
    }
}

impl<'de> Deserialize<'de> for LinkBody {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let value = Value::deserialize(d)?;
        if !value.is_object() {
            return Err(serde::de::Error::custom("link must be an object {label, url} (one link, not a list)"));
        }
        let req: LinkRequest = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        let url = match req.url {
            Some(u) => u.into_string(),
            None => return Err(serde::de::Error::custom("link url is required")),
        };
        let label = req.label.map(LinkLabel::into_string).unwrap_or_else(|| url.clone());
        Ok(LinkBody(Link { label, url }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemCreate {
    #[serde(default)]
    pub task: Option<Task>,
    #[serde(default)]
    pub project: Option<ProjectRef>,
    #[serde(default)]
    pub link: Option<LinkBody>,
    #[serde(default)]
    pub from: Option<Label>,
    #[serde(default)]
    pub watchers: Option<Vec<Label>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemPatch {
    #[serde(default)]
    pub task: Field<Task>,
    #[serde(default)]
    pub project: Field<ProjectRef>,
    #[serde(default)]
    pub link: Field<LinkBody>,
    #[serde(default)]
    pub from: Field<Label>,
    #[serde(default)]
    pub watchers: Field<Vec<Label>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplyBody {
    #[serde(default)]
    pub text: Option<Reply>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendBack {
    #[serde(default)]
    pub response: Option<Response>,
    #[serde(default)]
    pub images: Option<Vec<ImageId>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelBody {
    #[serde(default)]
    pub reason: Option<Reason>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeferBody {
    #[serde(default)]
    pub when: Option<When>,
    #[serde(default)]
    pub note: Option<Note>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectCreate {
    #[serde(default)]
    pub id: Option<Slug>,
    #[serde(default)]
    pub name: Option<Name>,
    #[serde(default)]
    pub watchers: Option<Vec<Label>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPatch {
    #[serde(default)]
    pub name: Field<Name>,
    #[serde(default)]
    pub watchers: Field<Vec<Label>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectMessageBody {
    #[serde(default)]
    pub text: Option<MessageText>,
    #[serde(default)]
    pub images: Option<Vec<ImageId>>,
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

impl ItemFields {
    /// Everything but the watchers, as the data of an `item.updated` event (None if there is nothing).
    pub fn update_data(&self) -> Option<Value> {
        let mut d = Map::new();
        if let Some(task) = &self.task {
            d.insert("task".into(), json!(task));
        }
        if let Some(link) = &self.link {
            d.insert("link".into(), json!(link));
        }
        if let Some(project) = &self.project {
            d.insert("project".into(), json!(project));
        }
        if let Some(from_) = &self.from_ {
            d.insert("from".into(), json!(from_));
        }
        (!d.is_empty()).then_some(Value::Object(d))
    }
}
