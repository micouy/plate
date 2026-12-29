//! Store: presence.

use super::*;

impl Store {
    /// Count a web page as open, which keeps a presence span open, until the returned guard is dropped.
    pub fn page_open(self: &Arc<Self>) -> PageOpen {
        let mut pages = self.pages();
        pages.open += 1;
        if pages.span.is_none() && (self.screen)() {
            pages.span = self.start_span();
        }
        PageOpen { store: self.clone() }
    }

    /// Push the open presence span to now, or start a new one after a sleep or once the display is back on; end it
    /// while the display is off. The daemon calls it every `attention_span::BEAT`.
    pub fn beat(&self) {
        let mut pages = self.pages();
        if pages.open == 0 {
            return;
        }
        if !(self.screen)() {
            pages.span = None; // the span ends at its last beat
        } else if pages.span.is_none() {
            pages.span = self.start_span();
        } else {
            self.beat_span(&mut pages);
        }
    }

    pub(super) fn beat_span(&self, pages: &mut Pages) {
        let Some((id, end)) = pages.span else { return };
        let now = (self.clock)();
        pages.span = match attention_span::beat(end, now) {
            attention_span::Beat::Extend => {
                queries::end_span(&self.inner().db, id, now);

                Some((id, now))
            }
            attention_span::Beat::Restart => self.start_span(),
        };
    }

    pub(super) fn start_span(&self) -> Option<(i64, DateTime<Utc>)> {
        let now = (self.clock)();
        let id = queries::start_span(&self.inner().db, now)?;

        Some((id, now))
    }

    /// Where a subscription by `actor` without a starting id begins: after the last event its streams were sent.
    /// A label never seen before starts from now, after the messages to its projects that nobody received yet.
    pub fn resume(&self, actor: &str) -> (usize, Vec<Value>) {
        let feed = self.feed();
        let cursors = self.cursors();
        if let Some(&last) = cursors.get(actor) {
            return (feed.ids.partition_point(|&id| id <= last), vec![]);
        }
        let undelivered = feed
            .envelopes
            .iter()
            .filter(|e| e["type"] == "project.message" && labels(&e["watchers"]).any(|l| l == actor))
            .filter(|e| {
                let id = envelope_id(e);
                !labels(&e["watchers"]).any(|l| l != e["actor"] && cursors.get(l).is_some_and(|&c| c >= id))
            })
            .cloned()
            .collect();

        (feed.envelopes.len(), undelivered)
    }

    pub fn delivered(&self, actor: &str, id: i64) {
        {
            let mut cursors = self.cursors();
            if cursors.get(actor).is_some_and(|&c| c >= id) {
                return;
            }
            cursors.insert(actor.to_string(), id);
        }
        let _ = queries::save_cursor(&self.inner().db, actor, id);
    }

    pub fn envelopes(&self) -> Vec<Value> {
        self.feed().envelopes.clone()
    }
}
