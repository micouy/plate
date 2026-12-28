//! Store: stream.

use super::*;

impl Store {

/// Index into the envelopes of the first event with id > since (None: only new events).
pub fn stream_position(&self, since: Option<i64>) -> usize {
    let feed = self.feed();
    match since {
        None => feed.envelopes.len(),
        Some(since) => feed.ids.partition_point(|&id| id <= since),
    }
}

/// The envelopes from index `pos` on, the position after them, and whether the store is closed.
pub fn envelopes_from(&self, pos: usize) -> (Vec<Value>, usize, bool) {
    let feed = self.feed();
    let out = feed.envelopes.get(pos..).map(<[Value]>::to_vec).unwrap_or_default();
    let next = pos + out.len();

    (out, next, feed.closed)
}

/// Changes whenever envelopes are published (or the store closes).
pub fn subscribe(&self) -> watch::Receiver<usize> {
    self.published.subscribe()
}

/// Changes whenever who listens changes (or the store closes).
pub fn subscribe_presence(&self) -> watch::Receiver<u64> {
    self.presence.subscribe()
}

/// Count `actor` as listening until the returned guard is dropped.
pub fn listen(self: &Arc<Self>, actor: &str) -> Listening {
    *self.listeners.lock().unwrap_or_else(|e| e.into_inner()).entry(actor.to_string()).or_default() += 1;
    self.presence.send_modify(|n| *n += 1);
    Listening { store: self.clone(), actor: actor.to_string() }
}

}
