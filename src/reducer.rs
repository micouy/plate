//! The event reducer: fold the append-only log into the state.

use crate::models::*;


use serde_json::Value;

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

