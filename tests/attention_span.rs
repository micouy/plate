use chrono::{DateTime, TimeZone, Utc};
use plate::attention_span::{attended, beat, Beat, Span};

fn at(h: u32, m: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, h, m, 0).unwrap()
}

#[test]
fn a_late_beat_restarts() {
    assert_eq!(beat(at(9, 0), at(9, 0) + chrono::TimeDelta::seconds(25)), Beat::Extend);
    assert_eq!(beat(at(9, 0), at(17, 0)), Beat::Restart);
}

#[test]
fn only_the_spans_after_since_count() {
    let spans = [Span { start: at(8, 0), end: at(9, 0) }, Span { start: at(17, 0), end: at(17, 30) }];
    assert_eq!(attended(&spans, at(8, 30)), 60 * 60);
    assert_eq!(attended(&spans, at(12, 0)), 30 * 60);
    assert_eq!(attended(&spans, at(18, 0)), 0);
}
