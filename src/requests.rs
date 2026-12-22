//! Reading HTTP requests into the data of the events they cause.

use crate::models::*;
use crate::plate::{is_live, merge_labels};
use crate::time::iso;

use chrono::DateTime;
use serde::Deserialize;
use serde_json::{json, Value};

/// A request body read into its struct (`ItemCreate::try_from(body)?`); unknown fields are refused.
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

impl LinkBody {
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
        let url = match checked_line(req.url, "link url", true, 2000).map_err(serde::de::Error::custom)? {
            Some(u) => u,
            None => return Err(serde::de::Error::custom("link url is required")),
        };
        let scheme = url.get(..8).unwrap_or(&url).to_ascii_lowercase();
        if !(scheme.starts_with("http://") || scheme.starts_with("https://")) {
            return Err(serde::de::Error::custom(format!("link url must start with http:// or https:// ({url})")));
        }
        let label = checked_line(req.label, "link label", false, 80).map_err(serde::de::Error::custom)?.unwrap_or_else(|| url.clone());
        Ok(LinkBody(Link { label, url }))
    }
}

impl ItemFields {
    /// Everything but the watchers, as the data of an `item.updated` event (None if there is nothing).
    pub fn update_data(&self) -> Option<Value> {
        let mut d = serde_json::Map::new();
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

/// A field present in a patch: absent (leave it), null (clear it) or a value; the value is validated by `build`.
fn patched<T, U>(field: Field<T>, build: impl FnOnce(Option<T>) -> Result<U>) -> Result<Option<U>> {
    match field {
        Field::Absent => Ok(None),
        Field::Null => build(None).map(Some),
        Field::Value(v) => build(Some(v)).map(Some),
    }
}

/// The data of `item.created`. Watchers: the creator, then any explicit ones. On a full plate (or behind cards already
/// waiting for a slot) the card is `queued`: it comes onto the plate by itself (see `next_onto_plate`).
pub fn validate_item_create(body: &Value, state: &State, actor: &str) -> Result<Value> {
    let c: ItemCreate = ItemCreate::try_from(body)?;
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

/// A reply to the person's response: the same card comes back onto the plate with it.
pub fn validate_reply(body: &Value, item: &Item, state: &State) -> Result<Value> {
    let r: ReplyBody = ReplyBody::try_from(body)?;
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
    let p: ItemPatch = ItemPatch::try_from(body)?;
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

/// The person's answer: a response text, pasted images, or both.
pub fn validate_send_back(body: &Value, item: &Item) -> Result<Value> {
    let s: SendBack = SendBack::try_from(body)?;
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

pub fn validate_cancel(body: &Value, item: &Item) -> Result<Value> {
    let c: CancelBody = CancelBody::try_from(body)?;
    let reason = checked_text(c.reason, "reason", false, 2000)?;
    if !matches!(item.state, CardState::Open | CardState::Deferred | CardState::Queued) {
        return Err(PlateError::conflict(format!("{} is already {}", item.id, item.state.as_str())));
    }
    Ok(match reason {
        Some(reason) => json!({"reason": reason}),
        None => json!({}),
    })
}

pub fn validate_defer<Tz: chrono::TimeZone>(body: &Value, item: &Item, now: &DateTime<Tz>) -> Result<Value> {
    let d: DeferBody = DeferBody::try_from(body)?;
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

fn is_slug(id: &str) -> bool {
    let mut chars = id.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && id.len() <= 63
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

pub fn validate_project_create(body: &Value, state: &State, actor: &str) -> Result<(String, Value)> {
    let c: ProjectCreate = ProjectCreate::try_from(body)?;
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

/// The new name and watchers, each if given.
pub fn validate_project_patch(body: &Value) -> Result<(Option<String>, Option<Vec<String>>)> {
    let p: ProjectPatch = ProjectPatch::try_from(body)?;
    if p.name.absent() && p.watchers.absent() {
        return Err(PlateError::invalid("nothing to update"));
    }
    let name = patched(p.name, |v| checked_line(v, "name", true, NAME_MAX).map(|n| n.expect("required")))?;
    let watchers = patched(p.watchers, checked_watchers)?;
    Ok((name, watchers))
}

/// The data of `project.message`: one short text, like a card, pasted images, or both.
pub fn validate_project_message(body: &Value) -> Result<Value> {
    let m: ProjectMessageBody = ProjectMessageBody::try_from(body)?;
    let (text, images) = text_and_images(m.text, m.images, "text", usize::MAX)?;
    let n = text.as_deref().map_or(0, |t| t.chars().count());
    if n > TASK_MAX {
        return Err(PlateError::invalid(format!("text is {n} characters; a message holds at most {TASK_MAX}")));
    }
    Ok(with_images(json!({"text": text.unwrap_or_default()}), images))
}
