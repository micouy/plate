//! Pure parts of Plate: time helpers, validation, the event reducer and the plate view.
//!
//! Nothing here touches the database or the network, so it can be tested directly.

use std::fmt;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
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

// ------------------------------------------------------------------ time

pub fn iso(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Parse an ISO date or datetime. Naive values are local time.
pub fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    let value = value.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(value, fmt) {
            return Local.from_local_datetime(&naive).earliest().map(|dt| dt.with_timezone(&Utc));
        }
    }
    let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
    Local.from_local_datetime(&date.and_hms_opt(0, 0, 0)?).earliest().map(|dt| dt.with_timezone(&Utc))
}

fn seconds(ts: &str) -> f64 {
    parse_time(ts).map_or(0.0, |dt| dt.timestamp_micros() as f64 / 1e6)
}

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

pub fn is_live(project: Option<&Project>) -> bool {
    project.is_some_and(|p| p.archived_at.is_none())
}

/// What the card asks the person now: the last reply, else the task.
pub fn latest_ask(item: &Item) -> String {
    item.thread
        .iter()
        .rev()
        .find(|m| m.kind == MessageKind::Reply)
        .and_then(|m| m.text.clone())
        .unwrap_or_else(|| item.task.clone())
}

// ------------------------------------------------------------------ reducer

fn text_of(d: &Value, key: &str) -> Option<String> {
    d.get(key).and_then(Value::as_str).map(str::to_string)
}

fn labels_of(d: &Value, key: &str) -> Vec<String> {
    d.get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn images_of(d: &Value) -> Vec<String> {
    labels_of(d, "images")
}

fn link_of(d: &Value) -> Option<Link> {
    d.get("link").and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// Apply one event to state in place.
pub fn apply(state: &mut State, ev: &Event) -> std::result::Result<(), String> {
    let (d, ts, eid) = (&ev.data, &ev.ts, &ev.entity_id);
    let missing = || format!("event {} ({}) refers to unknown {} '{eid}'", ev.id, ev.kind, ev.entity_type);
    match ev.kind.as_str() {
        "project.created" => {
            let project = Project {
                id: eid.clone(),
                name: text_of(d, "name").unwrap_or_default(),
                watchers: labels_of(d, "watchers"),
                created_at: ts.clone(),
                updated_at: ts.clone(),
                created_by: ev.actor.clone(),
                archived_at: None,
                messages: vec![],
            };
            state.projects.insert(eid.clone(), project);
        }
        "project.updated" => {
            let p = state.projects.get_mut(eid).ok_or_else(missing)?;
            if let Some(name) = text_of(d, "name") {
                p.name = name;
            }
            p.updated_at = ts.clone();
        }
        "project.watchers" => {
            let p = state.projects.get_mut(eid).ok_or_else(missing)?;
            p.watchers = labels_of(d, "watchers");
            p.updated_at = ts.clone();
        }
        "project.message" => {
            let p = state.projects.get_mut(eid).ok_or_else(missing)?;
            let text = text_of(d, "text").unwrap_or_default();
            p.messages.push(ProjectMessage { id: ev.id, text, images: images_of(d), by: ev.actor.clone(), at: ts.clone() });
        }
        "project.archived" => {
            let p = state.projects.get_mut(eid).ok_or_else(missing)?;
            p.archived_at = Some(ts.clone());
            p.updated_at = ts.clone();
        }
        "project.unarchived" => {
            let p = state.projects.get_mut(eid).ok_or_else(missing)?;
            p.archived_at = None;
            p.updated_at = ts.clone();
        }
        "item.created" => {
            let item = Item {
                id: eid.clone(),
                task: text_of(d, "task").unwrap_or_default(),
                link: link_of(d),
                project: text_of(d, "project").unwrap_or_default(),
                from_: text_of(d, "from"),
                watchers: labels_of(d, "watchers"),
                state: if d["queued"] == true { CardState::Queued } else { CardState::Open },
                created_at: ts.clone(),
                updated_at: ts.clone(),
                created_by: ev.actor.clone(),
                waiting_since: ts.clone(),
                thread: vec![],
                closed_at: None,
                closed_by: None,
                response: None,
                cancel_reason: None,
                deferred_until: None,
                defer_note: None,
                came_back: false,
            };
            state.items.insert(eid.clone(), item);
        }
        "item.updated" => {
            let it = state.items.get_mut(eid).ok_or_else(missing)?;
            if let Some(task) = text_of(d, "task") {
                it.task = task;
            }
            if d.get("link").is_some() {
                it.link = link_of(d);
            }
            if let Some(project) = text_of(d, "project") {
                it.project = project;
            }
            if d.get("from").is_some() {
                it.from_ = text_of(d, "from");
            }
            it.updated_at = ts.clone();
        }
        "item.watchers" => {
            let it = state.items.get_mut(eid).ok_or_else(missing)?;
            it.watchers = labels_of(d, "watchers");
            it.updated_at = ts.clone();
        }
        "item.sent_back" => {
            let it = state.items.get_mut(eid).ok_or_else(missing)?;
            let response = text_of(d, "response");
            it.state = CardState::SentBack;
            it.defer_note = None;
            it.came_back = false;
            it.closed_at = Some(ts.clone());
            it.closed_by = Some(ev.actor.clone());
            it.response = response.clone();
            it.updated_at = ts.clone();
            it.thread.push(Message {
                kind: MessageKind::Response,
                text: response,
                images: images_of(d),
                by: ev.actor.clone(),
                at: ts.clone(),
            });
        }
        "item.replied" => {
            let it = state.items.get_mut(eid).ok_or_else(missing)?;
            it.state = if d["queued"] == true { CardState::Queued } else { CardState::Open };
            it.defer_note = None;
            it.came_back = false;
            it.closed_at = None;
            it.closed_by = None;
            it.waiting_since = ts.clone();
            it.updated_at = ts.clone();
            it.thread.push(Message {
                kind: MessageKind::Reply,
                text: text_of(d, "text"),
                images: vec![],
                by: ev.actor.clone(),
                at: ts.clone(),
            });
        }
        "item.deferred" => {
            let it = state.items.get_mut(eid).ok_or_else(missing)?;
            it.state = CardState::Deferred;
            it.deferred_until = text_of(d, "deferred_until");
            it.defer_note = text_of(d, "note");
            it.came_back = false;
            it.updated_at = ts.clone();
        }
        "item.resurfaced" => {
            let it = state.items.get_mut(eid).ok_or_else(missing)?;
            it.came_back = it.state == CardState::Deferred;
            it.state = CardState::Open;
            it.deferred_until = None;
            it.waiting_since = ts.clone();
            it.updated_at = ts.clone();
        }
        "item.cancelled" => {
            let it = state.items.get_mut(eid).ok_or_else(missing)?;
            it.state = CardState::Cancelled;
            it.deferred_until = None;
            it.defer_note = None;
            it.came_back = false;
            it.closed_at = Some(ts.clone());
            it.closed_by = Some(ev.actor.clone());
            it.cancel_reason = text_of(d, "reason");
            it.updated_at = ts.clone();
        }
        other => return Err(format!("unknown event type {other}")),
    }
    Ok(())
}

pub fn replay<'a>(events: impl IntoIterator<Item = &'a Event>) -> std::result::Result<State, String> {
    let mut state = State::default();
    for ev in events {
        apply(&mut state, ev)?;
    }
    Ok(state)
}

// ------------------------------------------------------------------ validation

/// A request body parsed into its struct; unknown fields are refused, so each endpoint names its fields once.
/// A request body read into its struct (`TryFrom<&Value>`, so a handler writes `ItemCreate::try_from(body)?`);
/// unknown fields are refused.
macro_rules! from_body {
    ($body:ty, $what:literal) => {
        impl TryFrom<&Value> for $body {
            type Error = PlateError;
            fn try_from(body: &Value) -> Result<Self> {
                let body = if body.is_null() { json!({}) } else { body.clone() };
                serde_json::from_value(body).map_err(|e| PlateError::invalid(format!("{}: {e}", $what)))
            }
        }
    };
}

from_body!(ItemCreate, "card");
from_body!(ItemPatch, "card update");
from_body!(ReplyBody, "reply");
from_body!(SendBack, "send back");
from_body!(CancelBody, "cancel");
from_body!(DeferBody, "defer");
from_body!(ProjectCreate, "project");
from_body!(ProjectPatch, "project update");
from_body!(ProjectMessageBody, "message");

/// A field a request may omit (leave it), set to null (clear it) or set to a value.
#[derive(Default)]
enum Field<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

impl<T> Field<T> {
    fn absent(&self) -> bool {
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
struct LinkBody(LinkRequest);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkRequest {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    label: Option<String>,
}

impl<'de> Deserialize<'de> for LinkBody {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let value = Value::deserialize(d)?;
        if !value.is_object() {
            return Err(serde::de::Error::custom("link must be an object {label, url} (one link, not a list)"));
        }
        serde_json::from_value(value).map(LinkBody).map_err(serde::de::Error::custom)
    }
}

/// Text the person or an agent writes may hold line breaks and tabs, but nothing that hides or reorders what is
/// shown: no other control characters, no bidi overrides or isolates, no zero-width characters.
fn check_chars(s: &str, name: &str) -> Result<()> {
    let bad = s.chars().find(|&c| {
        (c.is_control() && c != '\n' && c != '\t')
            || ('\u{202A}'..='\u{202E}').contains(&c)
            || ('\u{2066}'..='\u{2069}').contains(&c)
            || ('\u{200B}'..='\u{200D}').contains(&c)
            || c == '\u{2060}'
            || c == '\u{FEFF}'
    });
    match bad {
        Some(c) => Err(PlateError::invalid(format!(
            "{name} holds U+{:04X}, an invisible or control character; remove it",
            c as u32
        ))),
        None => Ok(()),
    }
}

/// Names, labels and links are one line.
fn one_line(s: &str, name: &str) -> Result<()> {
    if s.contains(['\n', '\t']) {
        return Err(PlateError::invalid(format!("{name} must be one line, without tabs")));
    }
    Ok(())
}

/// Trimmed text, validated: present when required, not empty, within `max_len`, no hidden characters.
fn checked_text(value: Option<String>, name: &str, required: bool, max_len: usize) -> Result<Option<String>> {
    let raw = match value {
        None => return if required { Err(PlateError::invalid(format!("{name} is required"))) } else { Ok(None) },
        Some(s) => s,
    };
    let s = raw.trim();
    if s.is_empty() {
        return if required { Err(PlateError::invalid(format!("{name} must not be empty"))) } else { Ok(None) };
    }
    let n = s.chars().count();
    if n > max_len {
        return Err(PlateError::invalid(format!("{name} is {n} characters; the limit is {max_len}")));
    }
    check_chars(s, name)?;
    Ok(Some(s.to_string()))
}

/// One line of text: a name, a link's label or url.
fn checked_line(value: Option<String>, name: &str, required: bool, max_len: usize) -> Result<Option<String>> {
    let s = checked_text(value, name, required, max_len)?;
    if let Some(s) = &s {
        one_line(s, name)?;
    }
    Ok(s)
}

/// A label: one line, within LABEL_MAX, not starting with `@`.
fn checked_label(value: Option<String>, name: &str) -> Result<Option<String>> {
    let s = checked_text(value, name, false, LABEL_MAX)?;
    if let Some(s) = &s {
        check_label(s, name)?;
    }
    Ok(s)
}

impl LinkBody {
    fn into_link(self) -> Result<Link> {
        let url = checked_line(self.0.url, "link url", true, 2000)?.expect("required");
        let scheme = url.get(..8).unwrap_or(&url).to_ascii_lowercase();
        if !(scheme.starts_with("http://") || scheme.starts_with("https://")) {
            return Err(PlateError::invalid(format!("link url must start with http:// or https:// ({url})")));
        }
        let label = checked_line(self.0.label, "link label", false, 80)?.unwrap_or_else(|| url.clone());
        Ok(Link { label, url })
    }
}

/// A label is 1 to LABEL_MAX characters on one line: letters and digits of any script, spaces and punctuation,
/// with no control, bidi or zero-width characters, and not starting with `@` (`@person`, `@plate` are reserved).
fn check_label(label: &str, name: &str) -> Result<()> {
    check_chars(label, name)?;
    one_line(label, name)?;
    if label.starts_with('@') {
        return Err(PlateError::invalid(format!("{name} '{label}': a label can't start with @ (@person and @plate are reserved)")));
    }
    Ok(())
}

/// The label an agent acts under: required, at most LABEL_MAX characters, not starting with `@`.
pub fn agent_label(value: Option<&str>) -> Result<String> {
    let label = value.map(str::trim).unwrap_or_default();
    if !label.is_empty() {
        check_label(label, "label")?;
    }
    if label.is_empty() {
        return Err(PlateError::invalid(
            "who are you? Pass --as LABEL or set PLATE_ACTOR (the CLI), or send X-Plate-Actor (the API): \
             a label for you as an agent, e.g. your project or session name",
        ));
    }
    if label.chars().count() > LABEL_MAX {
        return Err(PlateError::invalid(format!("the label is over {LABEL_MAX} characters")));
    }
    check_label(label, "label")?;
    Ok(label.to_string())
}

/// Whether `actor` may change (edit, cancel, reply on, watch) a card: whoever asked (created it) or watches it.
pub fn may_change_item(item: &Item, actor: &str) -> Result<()> {
    if item.created_by == actor || item.watchers.iter().any(|w| w == actor) {
        return Ok(());
    }
    Err(PlateError::forbidden(format!(
        "{} isn't yours, '{actor}': only whoever added it ({}) or watches it can change or reply on it (to withdraw it, cancel with --not-mine)",
        item.id, item.created_by
    )))
}

/// Whether `actor` may cancel a card without saying it isn't theirs: as `may_change_item`. Anyone else may cancel it
/// with `not_mine` (a card whose agent is gone must not get stuck on the plate); they can never answer it.
pub fn may_cancel_item(item: &Item, actor: &str) -> Result<()> {
    if item.created_by == actor || item.watchers.iter().any(|w| w == actor) {
        return Ok(());
    }
    Err(PlateError::forbidden(format!(
        "{} isn't yours, '{actor}': it was added by {}. If that agent is gone and the card is no longer needed, \
         cancel it anyway with --not-mine",
        item.id, item.created_by
    )))
}

/// Whether `actor` may change (rename, archive, unarchive, watch) a project: whoever created it or watches it.
pub fn may_change_project(project: &Project, actor: &str) -> Result<()> {
    if project.created_by == actor || project.watchers.iter().any(|w| w == actor) {
        return Ok(());
    }
    Err(PlateError::forbidden(format!(
        "project '{}' isn't yours, '{actor}': only whoever created it ({}) or watches it can change it",
        project.id, project.created_by
    )))
}

/// A list of opaque labels; de-duplicated, order kept.
fn checked_watchers(list: Option<Vec<String>>) -> Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for w in list.unwrap_or_default() {
        let w = checked_label(Some(w), "watcher")?.expect("a watcher is present");
        if !out.contains(&w) {
            out.push(w);
        }
    }
    Ok(out)
}

pub fn merge_labels(groups: &[&[String]]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for group in groups {
        for label in group.iter() {
            if !label.is_empty() && !out.contains(label) {
                out.push(label.clone());
            }
        }
    }
    out
}

fn checked_task(value: Option<String>) -> Result<String> {
    let task = checked_text(value, "task", true, usize::MAX)?.expect("required");
    let n = task.chars().count();
    if n > TASK_MAX {
        return Err(PlateError::invalid(format!(
            "task is {n} characters; a card holds at most {TASK_MAX}. Lead with what the person needs to do, in plain words"
        )));
    }
    Ok(task)
}

fn checked_project(value: Option<String>, state: &State) -> Result<String> {
    let id = checked_text(value, "project", true, 64)?.expect("required");
    if !is_live(state.projects.get(&id)) {
        return Err(PlateError::invalid(format!("no project '{id}'; create it with `plate project add {id} NAME`")));
    }
    Ok(id)
}

/// The card fields present in a request body, validated.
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

/// A field present in a patch: absent (leave it), null (clear it) or a value; the value is validated by `build`.
fn patched<T, U>(field: Field<T>, build: impl FnOnce(Option<T>) -> Result<U>) -> Result<Option<U>> {
    match field {
        Field::Absent => Ok(None),
        Field::Null => build(None).map(Some),
        Field::Value(v) => build(Some(v)).map(Some),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemCreate {
    #[serde(default)]
    task: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    link: Option<LinkBody>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    watchers: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemPatch {
    #[serde(default)]
    task: Field<String>,
    #[serde(default)]
    project: Field<String>,
    #[serde(default)]
    link: Field<LinkBody>,
    #[serde(default)]
    from: Field<String>,
    #[serde(default)]
    watchers: Field<Vec<String>>,
}

/// The data of `item.created`. Watchers: the creator, then any explicit ones. On a full plate (or behind cards already
/// waiting for a slot) the card is `queued`: it comes onto the plate by itself (see `next_onto_plate`).
pub fn validate_item_create(body: &Value, state: &State, actor: &str) -> Result<Value> {
    let c = ItemCreate::try_from(body)?;
    if c.task.is_none() {
        return Err(PlateError::invalid("task is required"));
    }
    if c.project.is_none() {
        return Err(PlateError::invalid("project is required"));
    }
    let task = checked_task(c.task)?;
    let project = checked_project(c.project, state)?;
    let link = c.link.map(LinkBody::into_link).transpose()?;
    let from_ = checked_label(c.from, "from")?.unwrap_or_else(|| actor.to_string());
    let watchers = merge_labels(&[&[actor.to_string()], &checked_watchers(c.watchers)?]);
    let data = json!({"task": task, "link": link, "project": project, "from": from_, "watchers": watchers});
    Ok(queued_if_full(data, state))
}

/// A card comes onto the plate (created, or back with a reply) only while fewer than OPEN_MAX are open and no card
/// waits for a slot already; else it joins the queue (`"queued": true` in its event).
fn queued_if_full(mut data: Value, state: &State) -> Value {
    let open = state.items.values().filter(|i| i.state == CardState::Open).count();
    let queue = state.items.values().any(|i| i.state == CardState::Queued);
    if open >= OPEN_MAX || queue {
        data["queued"] = json!(true);
    }
    data
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplyBody {
    #[serde(default)]
    text: Option<String>,
}

/// A reply to the person's response: the same card comes back onto the plate with it.
pub fn validate_reply(body: &Value, item: &Item, state: &State) -> Result<Value> {
    let r = ReplyBody::try_from(body)?;
    let text = checked_text(r.text, "text", true, usize::MAX)?.expect("required");
    let n = text.chars().count();
    if n > TASK_MAX {
        return Err(PlateError::invalid(format!("text is {n} characters; a reply holds at most {TASK_MAX}")));
    }
    match item.state {
        CardState::Open | CardState::Deferred | CardState::Queued => {
            return Err(PlateError::conflict(format!(
                "{} is still waiting for the person; change it with `plate edit` instead",
                item.id
            )))
        }
        CardState::Cancelled => {
            return Err(PlateError::conflict(format!(
                "{} is cancelled; only a card that was sent back can get a reply",
                item.id
            )))
        }
        CardState::SentBack => {}
    }
    if !is_live(state.projects.get(&item.project)) {
        return Err(PlateError::conflict(format!(
            "{} belongs to the archived project '{}'; unarchive it first (`plate project unarchive {}`)",
            item.id, item.project, item.project
        )));
    }
    Ok(queued_if_full(json!({"text": text}), state))
}

pub fn validate_item_patch(body: &Value, item: &Item, state: &State) -> Result<ItemFields> {
    let p = ItemPatch::try_from(body)?;
    if p.task.absent() && p.project.absent() && p.link.absent() && p.from.absent() && p.watchers.absent() {
        return Err(PlateError::invalid("nothing to update"));
    }
    if !matches!(item.state, CardState::Open | CardState::Deferred | CardState::Queued) {
        return Err(PlateError::conflict(format!("{} is {}; only cards still waiting for the person can change", item.id, item.state.as_str())));
    }
    Ok(ItemFields {
        task: patched(p.task, checked_task)?,
        link: patched(p.link, |v| v.map(LinkBody::into_link).transpose())?,
        project: patched(p.project, |v| checked_project(v, state))?,
        from_: patched(p.from, |v| checked_label(v, "from"))?,
        watchers: patched(p.watchers, checked_watchers)?,
    })
}

/// The ids of pasted images in a request body (the store checks that each was uploaded).
fn checked_images(list: Option<Vec<String>>) -> Result<Vec<String>> {
    let mut ids: Vec<String> = vec![];
    for id in list.unwrap_or_default() {
        let id = checked_text(Some(id), "image id", true, 64)?.expect("required");
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.len() > IMAGES_MAX {
        return Err(PlateError::invalid(format!("{} images; at most {IMAGES_MAX}", ids.len())));
    }
    Ok(ids)
}

/// Text and images where either may be missing, but not both.
fn text_and_images(text: Option<String>, images: Option<Vec<String>>, name: &str, max_len: usize) -> Result<(Option<String>, Vec<String>)> {
    let images = checked_images(images)?;
    let text = checked_text(text, name, images.is_empty(), max_len)?;
    Ok((text, images))
}

fn with_images(mut data: Value, images: Vec<String>) -> Value {
    if !images.is_empty() {
        data["images"] = json!(images);
    }
    data
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendBack {
    #[serde(default)]
    response: Option<String>,
    #[serde(default)]
    images: Option<Vec<String>>,
}

/// The person's answer: a response text, pasted images, or both.
pub fn validate_send_back(body: &Value, item: &Item) -> Result<Value> {
    let s = SendBack::try_from(body)?;
    let (response, images) = text_and_images(s.response, s.images, "response", RESPONSE_MAX)?;
    if item.state == CardState::Deferred {
        return Err(PlateError::conflict(format!(
            "{} is deferred until {}; it comes back onto the plate then",
            item.id,
            item.deferred_until.as_deref().unwrap_or("later")
        )));
    }
    if item.state == CardState::Queued {
        return Err(PlateError::conflict(format!("{} is queued; it isn't on the plate yet", item.id)));
    }
    if item.state != CardState::Open {
        return Err(PlateError::conflict(format!("{} is already {}", item.id, item.state.as_str())));
    }
    Ok(with_images(json!({"response": response.unwrap_or_default(), "task": item.task}), images))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelBody {
    #[serde(default)]
    reason: Option<String>,
}

pub fn validate_cancel(body: &Value, item: &Item) -> Result<Value> {
    let c = CancelBody::try_from(body)?;
    let reason = checked_text(c.reason, "reason", false, 2000)?;
    if !matches!(item.state, CardState::Open | CardState::Deferred | CardState::Queued) {
        return Err(PlateError::conflict(format!("{} is already {}", item.id, item.state.as_str())));
    }
    Ok(match reason {
        Some(reason) => json!({"reason": reason}),
        None => json!({}),
    })
}

/// The data of `item.deferred`: when the card comes back (`when`: "2h", "until fri 14:00", …, read in `now`'s time
/// zone, later than now) and an optional note to whoever asked. Only the person defers, and only an open card.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeferBody {
    #[serde(default)]
    when: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

pub fn validate_defer<Tz: chrono::TimeZone>(body: &Value, item: &Item, now: &DateTime<Tz>) -> Result<Value> {
    let d = DeferBody::try_from(body)?;
    let when = checked_text(d.when, "when", true, 200)?.expect("required");
    let note = checked_text(d.note, "note", false, RESPONSE_MAX)?;
    if item.state != CardState::Open {
        return Err(PlateError::conflict(format!("{} is {}; only an open card can be deferred", item.id, item.state.as_str())));
    }
    let until = crate::when::resolve(&when, now).map_err(PlateError::invalid)?;
    let mut data = json!({"deferred_until": iso(until)});
    if let Some(note) = note {
        data["note"] = json!(note);
    }
    Ok(data)
}

/// The cards that come onto the plate now, as many as fit: first the due reminders (deferred cards whose time has
/// come), the earliest due first, since the person already took them on; only then the queued cards, the longest
/// waiting (earliest arrival) first.
pub fn next_onto_plate(state: &State, now: &str) -> Vec<String> {
    let open = state.items.values().filter(|i| i.state == CardState::Open).count();
    let mut due: Vec<&Item> = state
        .items
        .values()
        .filter(|i| i.state == CardState::Deferred && i.deferred_until.as_deref().is_some_and(|u| seconds(u) <= seconds(now)))
        .collect();
    due.sort_by(|a, b| (&a.deferred_until, &a.id).cmp(&(&b.deferred_until, &b.id)));
    let mut queued: Vec<&Item> = state.items.values().filter(|i| i.state == CardState::Queued).collect();
    queued.sort_by(|a, b| (&a.waiting_since, &a.id).cmp(&(&b.waiting_since, &b.id)));
    due.into_iter().chain(queued).take(OPEN_MAX.saturating_sub(open)).map(|i| i.id.clone()).collect()
}

fn is_slug(id: &str) -> bool {
    let mut chars = id.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && id.len() <= 63
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// The new project's id and the data of `project.created`. Default watchers: the creator, then any explicit ones.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectCreate {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    watchers: Option<Vec<String>>,
}

pub fn validate_project_create(body: &Value, state: &State, actor: &str) -> Result<(String, Value)> {
    let c = ProjectCreate::try_from(body)?;
    let id = match c.id {
        Some(id) if is_slug(&id) => id,
        _ => {
            return Err(PlateError::invalid(
                "id must be a slug: lowercase letters, digits, '-', '.', '_' (e.g. ci-creds)",
            ))
        }
    };
    match state.projects.get(&id) {
        Some(p) if p.archived_at.is_some() => {
            return Err(PlateError::conflict(format!(
                "project '{id}' is archived; bring it back with `plate project unarchive {id}`, or pick another id"
            )))
        }
        Some(_) => return Err(PlateError::conflict(format!("project '{id}' already exists"))),
        None => {}
    }
    let name = checked_line(c.name, "name", true, NAME_MAX)?.expect("required");
    let watchers = merge_labels(&[&[actor.to_string()], &checked_watchers(c.watchers)?]);
    Ok((id, json!({"name": name, "watchers": watchers})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectPatch {
    #[serde(default)]
    name: Field<String>,
    #[serde(default)]
    watchers: Field<Vec<String>>,
}

/// The new name and watchers, each if given.
pub fn validate_project_patch(body: &Value) -> Result<(Option<String>, Option<Vec<String>>)> {
    let p = ProjectPatch::try_from(body)?;
    if p.name.absent() && p.watchers.absent() {
        return Err(PlateError::invalid("nothing to update"));
    }
    let name = patched(p.name, |v| checked_line(v, "name", true, NAME_MAX).map(|n| n.expect("required")))?;
    let watchers = patched(p.watchers, checked_watchers)?;
    Ok((name, watchers))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectMessageBody {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    images: Option<Vec<String>>,
}

/// The data of `project.message`: one short text, like a card, pasted images, or both.
pub fn validate_project_message(body: &Value) -> Result<Value> {
    let m = ProjectMessageBody::try_from(body)?;
    let (text, images) = text_and_images(m.text, m.images, "text", usize::MAX)?;
    let n = text.as_deref().map_or(0, |t| t.chars().count());
    if n > TASK_MAX {
        return Err(PlateError::invalid(format!("text is {n} characters; a message holds at most {TASK_MAX}")));
    }
    Ok(with_images(json!({"text": text.unwrap_or_default()}), images))
}

/// Who hears what the person says to a project: its watchers.
pub fn audience(state: &State, project_id: &str) -> Vec<String> {
    state.projects.get(project_id).map(|p| p.watchers.clone()).unwrap_or_default()
}

/// The agents working on a project: its watchers and the watchers of its cards (the page shows who of them listens).
pub fn agents_on(state: &State, project_id: &str) -> Vec<String> {
    let cards: Vec<String> =
        state.items.values().filter(|i| i.project == project_id).flat_map(|i| i.watchers.clone()).collect();
    merge_labels(&[&audience(state, project_id), &cards])
}

/// A project can be archived only once none of its cards is open.
pub fn validate_project_archive(project_id: &str, state: &State) -> Result<()> {
    let mut open: Vec<&str> = state
        .items
        .values()
        .filter(|i| matches!(i.state, CardState::Open | CardState::Deferred | CardState::Queued) && i.project == project_id)
        .map(|i| i.id.as_str())
        .collect();
    if open.is_empty() {
        return Ok(());
    }
    open.sort_unstable();
    Err(PlateError::conflict(format!(
        "project '{project_id}' still has cards waiting for the person ({}); they must be sent back or cancelled first",
        open.join(", ")
    )))
}

// ------------------------------------------------------------------ the plate

/// Counts of one project at `points` evenly spaced moments from start to now.
///
/// Both are cumulative: opened counts the times a card came onto the plate by then (created, or back with a
/// reply), closed the times one left it (sent back or cancelled). The gap between them is what was open.
pub fn activity(items: &[&Item], start: &str, now: &str) -> Vec<Value> {
    let (t0, t1) = (seconds(start), seconds(now));
    let (mut opens, mut closes) = (vec![], vec![]);
    for i in items {
        opens.push(seconds(&i.created_at));
        for m in &i.thread {
            match m.kind {
                MessageKind::Reply => opens.push(seconds(&m.at)),
                MessageKind::Response => closes.push(seconds(&m.at)),
            }
        }
        if i.state == CardState::Cancelled {
            closes.push(i.closed_at.as_deref().map_or(0.0, seconds));
        }
    }
    (0..CHART_POINTS)
        .map(|n| {
            let t = t0 + (t1 - t0) * n as f64 / (CHART_POINTS - 1) as f64;
            let at = DateTime::from_timestamp_micros((t * 1e6).round() as i64).unwrap_or_default();
            json!({
                "t": iso(at),
                "opened": opens.iter().filter(|&&x| x <= t).count(),
                "closed": closes.iter().filter(|&&x| x <= t).count(),
            })
        })
        .collect()
}

/// Every project with its open cards (longest waiting first) and its activity.
///
/// A card waits since it last came onto the plate (created, or back with a reply). Projects with open cards come
/// first, the one whose card has waited longest on top; the rest follow, most recently active first. Closed
/// cards appear only as counts in the activity.
pub fn plate_view(state: &State, now: &str) -> Value {
    struct Row<'a> {
        project: &'a Project,
        cards: Vec<&'a Item>,
        last_activity: String,
        items: Vec<&'a Item>,
    }
    let mut rows: Vec<Row> = state
        .projects
        .values()
        .filter(|p| is_live(Some(p)))
        .map(|project| {
            let items: Vec<&Item> = state.items.values().filter(|i| i.project == project.id).collect();
            let mut cards: Vec<&Item> = items.iter().copied().filter(|i| i.state == CardState::Open).collect();
            // a card back from a defer goes to the front: the person asked for it now
            cards.sort_by(|a, b| (!a.came_back, &a.waiting_since, &a.id).cmp(&(!b.came_back, &b.waiting_since, &b.id)));
            let last_activity = items
                .iter()
                .map(|i| i.updated_at.clone())
                .chain([project.created_at.clone()])
                .max()
                .expect("at least the creation time");
            Row { project, cards, last_activity, items }
        })
        .collect();
    let open: usize = rows.iter().map(|r| r.cards.len()).sum();
    let (mut waiting, mut idle): (Vec<Row>, Vec<Row>) = rows.drain(..).partition(|r| !r.cards.is_empty());
    let longest = |r: &Row| r.cards.iter().map(|c| c.waiting_since.clone()).min().unwrap_or_default();
    waiting.sort_by_key(|r| longest(r));
    idle.sort_by(|a, b| b.last_activity.cmp(&a.last_activity));
    let projects: Vec<Value> = waiting
        .into_iter()
        .chain(idle)
        .map(|r| {
            let mut v = json!(r.project);
            let obj = v.as_object_mut().expect("a project is an object");
            obj.insert("cards".into(), json!(r.cards));
            obj.insert("last_activity".into(), json!(r.last_activity));
            obj.insert("activity".into(), json!(activity(&r.items, &r.project.created_at, now)));
            v
        })
        .collect();
    let mut deferred: Vec<&Item> = state.items.values().filter(|i| i.state == CardState::Deferred).collect();
    deferred.sort_by(|a, b| (&a.deferred_until, &a.id).cmp(&(&b.deferred_until, &b.id)));
    let deferred: Vec<Value> = deferred
        .iter()
        .map(|i| json!({"id": i.id, "task": latest_ask(i), "project": i.project, "deferred_until": i.deferred_until}))
        .collect();
    let mut queued: Vec<&Item> = state.items.values().filter(|i| i.state == CardState::Queued).collect();
    queued.sort_by(|a, b| (&a.waiting_since, &a.id).cmp(&(&b.waiting_since, &b.id)));
    let queued: Vec<Value> = queued
        .iter()
        .map(|i| json!({"id": i.id, "task": latest_ask(i), "project": i.project, "waiting_since": i.waiting_since}))
        .collect();
    json!({"projects": projects, "open": open, "deferred": deferred, "queued": queued})
}
