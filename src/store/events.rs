//! Store: events.

use super::*;

impl Store {

pub fn last_event_id(&self) -> i64 {
    queries::last_event_id(&self.inner().db)
}

/// The newest `limit` events after `since`, oldest first, as the stream sends them (envelopes, see docs/api.md).
pub fn events(&self, since: i64, limit: usize) -> Value {
    let feed = self.feed();
    let from = feed.ids.partition_point(|&id| id <= since);
    let events = &feed.envelopes[from.max(feed.envelopes.len().saturating_sub(limit))..];
    let last_id = events.last().map_or(since, envelope_id);

    json!({"events": events, "last_id": last_id})
}

}
