//! Store: cards.

use super::*;

impl Store {

/// Add a card; on a full plate it joins the queue and comes on by itself (see `model::next_onto_plate`).
pub fn create_item(&self, body: &Value, actor: &Actor) -> Result<Value> {
    let id = self.tx(|inner, ts| {
        let data = model::validate_item_create(body, &inner.state, actor)?;
        let id = new_item_id(&inner.state)?;
        append(inner, ts(), actor, &model::Entity::item(&id), "item.created", data)?;
        resurface(inner, ts)?;
        Ok(id)
    })?;

    Ok(json!({"item": self.get_item(&id)?}))
}

pub fn patch_item(&self, item_id: &str, body: &Value, actor: &Actor) -> Result<Value> {
    self.tx(|inner, ts| {
        let item = item(&inner.state, item_id)?.clone();
        model::may_change_item(&item, actor)?;
        let fields = model::validate_item_patch(body, &item, &inner.state)?;
        if let Some(data) = fields.update_data() {
            append(inner, ts(), actor, &model::Entity::item(item_id), "item.updated", data)?;
        }
        if let Some(watchers) = fields.watchers.filter(|w| *w != item.watchers) {
            append(inner, ts(), actor, &model::Entity::item(item_id), "item.watchers", json!({"watchers": watchers}))?;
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
        append(inner, ts(), &Actor::Person, &model::Entity::item(item_id), "item.sent_back", data)?;
        resurface(inner, ts)
    })?;

    Ok(json!({"item": self.get_item(item_id)?}))
}

/// A reply (by whoever asked or watches the card) brings it back onto the plate, or into the queue.
pub fn reply_item(&self, item_id: &str, body: &Value, actor: &Actor) -> Result<Value> {
    self.tx(|inner, ts| {
        let it = item(&inner.state, item_id)?;
        model::may_change_item(it, actor)?;
        let data = model::validate_reply(body, it, &inner.state)?;
        append(inner, ts(), actor, &model::Entity::item(item_id), "item.replied", data)?;
        resurface(inner, ts)
    })?;

    Ok(json!({"item": self.get_item(item_id)?}))
}

pub fn cancel_item(&self, item_id: &str, body: &Value, actor: &Actor) -> Result<Value> {
    self.tx(|inner, ts| {
        let it = item(&inner.state, item_id)?;
        let mut body = body.clone();
        let not_mine = body.as_object_mut().and_then(|b| b.remove("not_mine")) == Some(Value::Bool(true));
        if !not_mine {
            model::may_cancel_item(it, actor)?;
        }
        let data = model::validate_cancel(&body, it)?;
        append(inner, ts(), actor, &model::Entity::item(item_id), "item.cancelled", data)?;
        resurface(inner, ts)
    })?;

    Ok(json!({"item": self.get_item(item_id)?}))
}

/// The person takes a card off the plate until `when` (see when.rs); the daemon brings it back (`resurface_due`).
pub fn defer_item(&self, item_id: &str, body: &Value) -> Result<Value> {
    let now = (self.clock)().with_timezone(&chrono::Local);
    self.tx(|inner, ts| {
        let data = model::validate_defer(body, item(&inner.state, item_id)?, &now)?;
        append(inner, ts(), &Actor::Person, &model::Entity::item(item_id), "item.deferred", data)?;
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
    let spans = queries::read_spans(&inner.db).unwrap_or_default();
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
            card["attended_secs"] = json!(attention_span::attended(&spans, since));
        }
    }
    let obj = view.as_object_mut().expect("the plate is an object");
    obj.insert("last_event_id".into(), json!(queries::last_event_id(&inner.db)));
    obj.insert("now".into(), json!(now));

    view
}

}
