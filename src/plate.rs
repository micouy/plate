//! The plate: who hears what, and how the page reads it.

use crate::models::*;
use crate::time::{iso, seconds};

use chrono::DateTime;
use serde_json::{json, Value};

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
