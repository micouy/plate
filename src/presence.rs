//! When the person could see the plate: spans of wall-clock time when a Plate page was open, the machine awake and
//! its display on.
//!
//! The daemon beats every `BEAT` while a page is open and pushes the open span's end to the beat. A sleeping
//! machine suspends the daemon too, so its beats stop: a beat that comes more than `BEAT_GAP` after the span's end
//! starts a new span, and the sleep is left out. A machine can also stay awake with its display off (an agent's
//! `caffeinate` holds off sleep, the lid is closed or the screen went dark): then nobody sees the plate, so a beat
//! while `screen_on` says no ends the span, and the next one with the display on starts a new one. A card's attended wait is how much of the spans falls after it
//! came onto the plate; the web UI's lock counts that, not the wall clock.

use std::time::Duration;

use chrono::{DateTime, Utc};

pub const BEAT: Duration = Duration::from_secs(10);
/// Longer than a beat can be late on a busy machine, far shorter than any sleep worth leaving out.
pub const BEAT_GAP: chrono::TimeDelta = chrono::TimeDelta::seconds(30);

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// What a beat at `now` does to the open span that last beat at `end`.
#[derive(Debug, PartialEq)]
pub enum Beat {
    Extend,
    /// The daemon was not running in between (asleep, or stopped): the span ends at its last beat.
    Restart,
}

/// Whether the display is on. On macOS: the main display (the external one, with the lid closed) isn't asleep.
/// Elsewhere Plate can't tell, so it is.
pub fn screen_on() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGMainDisplayID() -> u32;
            fn CGDisplayIsAsleep(display: u32) -> u32;
        }
        // SAFETY: two CoreGraphics calls that take and return plain integers
        unsafe { CGDisplayIsAsleep(CGMainDisplayID()) == 0 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn beat(end: DateTime<Utc>, now: DateTime<Utc>) -> Beat {
    if now - end <= BEAT_GAP { Beat::Extend } else { Beat::Restart }
}

/// The time in `spans` after `since`, in whole seconds.
pub fn attended(spans: &[Span], since: DateTime<Utc>) -> i64 {
    spans.iter().map(|s| (s.end - s.start.max(since)).num_seconds().max(0)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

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
}
