//! Reading HTTP requests into the data of the events they cause.

use crate::models::*;
use crate::plate::{is_live, merge_labels};
use crate::time::iso;

use chrono::DateTime;
use serde_json::{json, Value};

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


// ------------------------------------------------------------------ reading requests

/// A request body parsed into its struct; unknown fields are refused.
pub fn request<T: serde::de::DeserializeOwned>(body: &Value, what: &str) -> Result<T> {
    let body = if body.is_null() { json!({}) } else { body.clone() };
    serde_json::from_value(body).map_err(|e| PlateError::invalid(format!("{what}: {e}")))
}

/// The label an agent acts under: required, at most `LABEL_MAX`, not starting with `@`.
pub fn agent_label(value: Option<&str>) -> Result<String> {
    let raw = value.map(str::trim).unwrap_or_default();
    if raw.is_empty() {
        return Err(PlateError::invalid(
            "who are you? Pass --as LABEL or set PLATE_ACTOR (the CLI), or send X-Plate-Actor (the API): \
             a label for you as an agent, e.g. your project or session name",
        ));
    }
    Ok(Label::try_from(raw.to_string())?.into_string())
}

/// A patched field applied through `build`: absent leaves it, null clears it, a value is validated.
fn patched<T, U>(field: Field<T>, build: impl FnOnce(Option<T>) -> Result<U>) -> Result<Option<U>> {
    match field {
        Field::Absent => Ok(None),
        Field::Null => build(None).map(Some),
        Field::Value(v) => build(Some(v)).map(Some),
    }
}

/// Labels, de-duplicated and order kept; each must be non-empty.
fn labels(list: Option<Vec<Label>>, name: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for l in list.unwrap_or_default() {
        let l = l.into_string();
        if l.is_empty() {
            return Err(PlateError::invalid(format!("{name} must not be empty")));
        }
        if !out.contains(&l) {
            out.push(l);
        }
    }
    Ok(out)
}

/// Image ids, de-duplicated and order kept, at most `IMAGES_MAX`.
fn images(list: Option<Vec<ImageId>>) -> Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for i in list.unwrap_or_default() {
        let i = i.into_string();
        if !out.contains(&i) {
            out.push(i);
        }
    }
    if out.len() > IMAGES_MAX {
        return Err(PlateError::invalid(format!("{} images; at most {IMAGES_MAX}", out.len())));
    }
    Ok(out)
}

fn with_images(mut data: Value, images: Vec<String>) -> Value {
    if !images.is_empty() {
        data["images"] = json!(images);
    }
    data
}

/// The project the card points at, if it exists and isn't archived.
fn live_project(id: String, state: &State) -> Result<String> {
    if !is_live(state.projects.get(&id)) {
        return Err(PlateError::invalid(format!("no project '{id}'; create it with `plate project add {id} NAME`")));
    }
    Ok(id)
}

/// The data of `item.created`. Watchers: the creator, then any explicit ones. On a full plate (or behind cards
/// already waiting for a slot) the card is `queued`: it comes onto the plate by itself (see `next_onto_plate`).
pub fn validate_item_create(body: &Value, state: &State, actor: &str) -> Result<Value> {
    let c: ItemCreate = request(body, "card")?;
    let task = match c.task {
        None => return Err(PlateError::invalid("task is required")),
        Some(t) if t.as_str().is_empty() => return Err(PlateError::invalid("task must not be empty")),
        Some(t) => t.into_string(),
    };
    let project = match c.project {
        None => return Err(PlateError::invalid("project is required")),
        Some(p) if p.as_str().is_empty() => return Err(PlateError::invalid("project is required")),
        Some(p) => live_project(p.into_string(), state)?,
    };
    let link = c.link.map(LinkBody::into_link).transpose()?;
    let from = match c.from {
        Some(f) if !f.as_str().is_empty() => f.into_string(),
        _ => actor.to_string(),
    };
    let watchers = merge_labels(&[&[actor.to_string()], &labels(c.watchers, "watcher")?]);
    let data = json!({"task": task, "link": link, "project": project, "from": from, "watchers": watchers});
    Ok(queued_if_full(data, state))
}

/// A card comes onto the plate (created, or back with a reply) only while fewer than `OPEN_MAX` are open and no
/// card waits for a slot already; else it joins the queue (`"queued": true` in its event).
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
    let r: ReplyBody = request(body, "reply")?;
    let text = match r.text {
        None => return Err(PlateError::invalid("text is required")),
        Some(t) if t.as_str().is_empty() => return Err(PlateError::invalid("text must not be empty")),
        Some(t) => t.into_string(),
    };
    match item.state {
        CardState::Open | CardState::Deferred | CardState::Queued => {
            return Err(PlateError::conflict(format!("{} is still waiting for the person; change it with `plate edit` instead", item.id)))
        }
        CardState::Cancelled => {
            return Err(PlateError::conflict(format!("{} is cancelled; only a card that was sent back can get a reply", item.id)))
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
    let p: ItemPatch = request(body, "card update")?;
    // Watchers are not the card's content, so they change in any state: a closed card (sent back or
    // cancelled) can still be followed or dropped. Only the rest waits for the person.
    let only_watchers = p.task.absent() && p.project.absent() && p.link.absent() && p.from.absent();
    if only_watchers && p.watchers.absent() {
        return Err(PlateError::invalid("nothing to update"));
    }
    if !only_watchers && !matches!(item.state, CardState::Open | CardState::Deferred | CardState::Queued) {
        return Err(PlateError::conflict(format!("{} is {}; only cards still waiting for the person can change", item.id, item.state.as_str())));
    }
    Ok(ItemFields {
        task: patched(p.task, |v| match v {
            Some(t) if t.as_str().is_empty() => Err(PlateError::invalid("task must not be empty")),
            Some(t) => Ok(t.into_string()),
            None => Err(PlateError::invalid("task is required")),
        })?,
        link: patched(p.link, |v| v.map(LinkBody::into_link).transpose())?,
        project: patched(p.project, |v| match v {
            Some(p) if p.as_str().is_empty() => Err(PlateError::invalid("project is required")),
            Some(p) => live_project(p.into_string(), state),
            None => Err(PlateError::invalid("project is required")),
        })?,
        from_: patched(p.from, |v| match v {
            Some(f) if f.as_str().is_empty() => Ok(None),
            Some(f) => Ok(Some(f.into_string())),
            None => Ok(None),
        })?,
        watchers: patched(p.watchers, |v| labels(v, "watcher"))?,
    })
}

/// The person's answer: a response text, pasted images, or both.
pub fn validate_send_back(body: &Value, item: &Item) -> Result<Value> {
    let s: SendBack = request(body, "send back")?;
    let images = images(s.images)?;
    let response = match s.response {
        Some(r) if r.as_str().is_empty() => {
            if images.is_empty() {
                return Err(PlateError::invalid("response must not be empty"));
            }
            String::new()
        }
        Some(r) => r.into_string(),
        None => {
            if images.is_empty() {
                return Err(PlateError::invalid("response is required"));
            }
            String::new()
        }
    };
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
    Ok(with_images(json!({"response": response, "task": item.task}), images))
}

pub fn validate_cancel(body: &Value, item: &Item) -> Result<Value> {
    let c: CancelBody = request(body, "cancel")?;
    let reason = match c.reason {
        Some(r) if !r.as_str().is_empty() => Some(r.into_string()),
        _ => None,
    };
    if !matches!(item.state, CardState::Open | CardState::Deferred | CardState::Queued) {
        return Err(PlateError::conflict(format!("{} is already {}", item.id, item.state.as_str())));
    }
    Ok(match reason {
        Some(reason) => json!({"reason": reason}),
        None => json!({}),
    })
}

/// The data of `item.deferred`: when the card comes back and an optional note. Only the person defers, and only
/// an open card.
pub fn validate_defer<Tz: chrono::TimeZone>(body: &Value, item: &Item, now: &DateTime<Tz>) -> Result<Value> {
    let d: DeferBody = request(body, "defer")?;
    let when = match d.when {
        None => return Err(PlateError::invalid("when is required")),
        Some(w) if w.as_str().is_empty() => return Err(PlateError::invalid("when must not be empty")),
        Some(w) => w.into_string(),
    };
    let note = match d.note {
        Some(n) if !n.as_str().is_empty() => Some(n.into_string()),
        _ => None,
    };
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

/// The new project's id and the data of `project.created`. Default watchers: the creator, then any explicit ones.
pub fn validate_project_create(body: &Value, state: &State, actor: &str) -> Result<(String, Value)> {
    let c: ProjectCreate = request(body, "project")?;
    let id = match c.id {
        Some(s) => s.into_string(),
        None => return Err(PlateError::invalid("id must be a slug: lowercase letters, digits, '-', '.', '_' (e.g. ci-creds)")),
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
    let name = match c.name {
        None => return Err(PlateError::invalid("name is required")),
        Some(n) if n.as_str().is_empty() => return Err(PlateError::invalid("name must not be empty")),
        Some(n) => n.into_string(),
    };
    let watchers = merge_labels(&[&[actor.to_string()], &labels(c.watchers, "watcher")?]);
    Ok((id, json!({"name": name, "watchers": watchers})))
}

/// The new name and watchers, each if given.
pub fn validate_project_patch(body: &Value) -> Result<(Option<String>, Option<Vec<String>>)> {
    let p: ProjectPatch = request(body, "project update")?;
    if p.name.absent() && p.watchers.absent() {
        return Err(PlateError::invalid("nothing to update"));
    }
    let name = patched(p.name, |v| match v {
        None => Err(PlateError::invalid("name is required")),
        Some(n) if n.as_str().is_empty() => Err(PlateError::invalid("name must not be empty")),
        Some(n) => Ok(n.into_string()),
    })?;
    let watchers = patched(p.watchers, |v| labels(v, "watcher"))?;
    Ok((name, watchers))
}

/// The data of `project.message`: one short text, like a card, pasted images, or both.
pub fn validate_project_message(body: &Value) -> Result<Value> {
    let m: ProjectMessageBody = request(body, "message")?;
    let images = images(m.images)?;
    let text = match m.text {
        Some(t) if t.as_str().is_empty() => {
            if images.is_empty() {
                return Err(PlateError::invalid("text must not be empty"));
            }
            String::new()
        }
        Some(t) => t.into_string(),
        None => {
            if images.is_empty() {
                return Err(PlateError::invalid("text is required"));
            }
            String::new()
        }
    };
    Ok(with_images(json!({"text": text}), images))
}
