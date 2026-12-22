//! Time as stored in events and shown to the person.

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};

pub fn iso(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Parse an ISO date or datetime. Naive values are local time.
pub fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    let value = value.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(value, fmt) {
            return Local.from_local_datetime(&naive).earliest().map(|dt| dt.with_timezone(&Utc));
        }
    }
    let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
    Local.from_local_datetime(&date.and_hms_opt(0, 0, 0)?).earliest().map(|dt| dt.with_timezone(&Utc))
}

pub(crate) fn seconds(ts: &str) -> f64 {
    parse_time(ts).map_or(0.0, |dt| dt.timestamp_micros() as f64 / 1e6)
}
