//! When a deferred card comes back: the person types it at the end of a response ("…, remind me fri 14:00"), or an
//! agent passes it to `plate defer`.
//!
//! Every form has one reading. A duration counts from now (`2h`, `2 hours`, `45 min`, `1.5h`, `3 days`, `a week`); a moment is a day,
//! a time or both (`tomorrow`, `fri`, `5 dec`, `2026-12-05`, `14:00`, `9am`, `fri 14:00`). A day without a time
//! means MORNING; a time without a day is the next one; a weekday is the next one after today; a date without a
//! year is the next one. Numeric dates such as `12/05` are refused: they read differently in different countries.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};

/// The time a day without a time means.
pub const MORNING: (u32, u32) = (9, 0);
/// How far ahead a card can be deferred.
pub const HORIZON_DAYS: i64 = 366;

/// Numbers written as words, for durations: "in one hour".
const NUMBERS: [&str; 9] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
const KEYWORDS: &[&str] = &["remind me", "remind", "defer"];
const PREPOSITIONS: &[&str] = &["for", "in", "until", "till", "til", "at", "on", "by"];
/// The units of a duration, with how many minutes each is.
const UNITS: [(&[&str], f64); 4] = [
    (&["m", "min", "mins", "minute", "minutes"], 1.0),
    (&["h", "hr", "hrs", "hour", "hours"], 60.0),
    (&["d", "day", "days"], 24.0 * 60.0),
    (&["w", "wk", "wks", "week", "weeks"], 7.0 * 24.0 * 60.0),
];
const WEEKDAYS: [(&str, Weekday); 7] = [("monday", Weekday::Mon), ("tuesday", Weekday::Tue), ("wednesday", Weekday::Wed),
    ("thursday", Weekday::Thu), ("friday", Weekday::Fri), ("saturday", Weekday::Sat), ("sunday", Weekday::Sun)];
const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september",
    "october", "november", "december"];
/// Words that name a day or a time of day by themselves.
const DAY_WORDS: &[&str] = &["today", "tomorrow", "tmrw", "tmr", "noon", "am", "pm"];
/// What the web page suggests when someone starts a command ("remind" -> "remind me in 30 min"). Each one reads.
const COMPLETIONS: &[&str] =
    &["remind me in 30 min", "remind me tomorrow", "remind in 30 min", "remind tomorrow", "defer for 30 min", "defer until tomorrow"];

/// The words of a defer command, for the web page: it marks a command as it is typed and suggests how to finish
/// it before it asks the daemon for a reading, so it needs to know what the daemon reads.
#[derive(Debug, serde::Serialize)]
pub struct Vocabulary {
    /// What a command starts with.
    pub keywords: &'static [&'static str],
    /// Every word a time can be written with, whole: numbers as words, prepositions, units, days and months.
    /// A word being typed is a prefix of one of them (digits are always time-like).
    pub time_words: Vec<&'static str>,
    /// Whole commands to suggest.
    pub completions: &'static [&'static str],
}

pub fn vocabulary() -> Vocabulary {
    let time_words = NUMBERS.iter().chain(PREPOSITIONS).chain(&["and", "a", "an"]).chain(DAY_WORDS)
        .chain(UNITS.iter().flat_map(|(names, _)| names.iter()))
        .chain(WEEKDAYS.iter().map(|(name, _)| name))
        .chain(MONTHS.iter())
        .copied()
        .collect();
    Vocabulary { keywords: KEYWORDS, time_words, completions: COMPLETIONS }
}

/// A defer command at the end of a text: what came before it, the command itself, and when the card comes back.
#[derive(Debug, PartialEq)]
pub struct Command {
    pub note: String,
    pub command: String,
    pub when: String,
    pub until: DateTime<Utc>,
}

/// The defer command `text` ends with, if any: `defer …` or `remind (me) …`, then a time this module reads.
/// Whitespace after it is fine; the latest command that reads wins.
pub fn command_at_end<Tz: TimeZone>(text: &str, now: &DateTime<Tz>) -> Option<Command> {
    let trimmed = text.trim_end();
    let lower = trimmed.to_lowercase();
    if lower.len() != trimmed.len() {
        return None; // lowercasing changed byte offsets: no command words are like that anyway
    }
    let starts = (0..lower.len()).rev().filter(|&i| {
        lower.is_char_boundary(i) && (i == 0 || !lower[..i].chars().next_back().is_some_and(char::is_alphanumeric))
    });
    for i in starts {
        let Some(keyword) = KEYWORDS.iter().find(|k| lower[i..].starts_with(*k)) else { continue };
        let rest = &trimmed[i + keyword.len()..];
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        if let Ok(until) = resolve(rest, now) {
            return Some(Command {
                // "Waiting on legal, remind me fri": the comma belonged to the command
                note: trimmed[..i].trim_end().trim_end_matches([',', ';', ':', '-', '–', '—']).trim().to_string(),
                command: trimmed[i..].to_string(),
                when: rest.trim().to_string(),
                until,
            });
        }
    }
    None
}

/// When `when` ("2h", "until fri 14:00", …) is, from `now` in its time zone: always later than `now`.
pub fn resolve<Tz: TimeZone>(when: &str, now: &DateTime<Tz>) -> Result<DateTime<Utc>, String> {
    let words: Vec<String> = without_commas(&when.to_lowercase()).split_whitespace().map(str::to_string).collect();
    let mut words: &[String] = &words;
    if words.first().is_some_and(|w| PREPOSITIONS.contains(&w.as_str())) {
        words = &words[1..];
    }
    let unreadable = || format!("can't read '{}' as a time; try 2h, tomorrow, fri 14:00 or 5 dec", when.trim());
    if words.is_empty() {
        return Err(unreadable());
    }
    if words == ["now"] {
        return Err("'now' isn't later: to answer it now, send it back".into());
    }
    if let Some(d) = duration(words) {
        return if d <= Duration::zero() || d > Duration::days(HORIZON_DAYS) {
            Err(format!("'{}' must be more than nothing and at most a year", when.trim()))
        } else {
            Ok(now.with_timezone(&Utc) + d)
        };
    }
    if words.iter().any(|w| w.contains('/') || (w.matches('.').count() >= 1 && w.chars().any(|c| c.is_ascii_digit()))) {
        return Err(format!("'{}' reads differently in different countries; write the month as a word (5 dec) or 2026-12-05", when.trim()));
    }
    let at = moment(words, now).ok_or_else(unreadable)?;
    let at = at.with_timezone(&Utc);
    let now = now.with_timezone(&Utc);
    if at < now {
        return Err(format!("'{}' has already passed", when.trim()));
    }
    if at - now > Duration::days(HORIZON_DAYS) {
        return Err(format!("'{}' is more than a year away", when.trim()));
    }
    Ok(at)
}

/// Commas become spaces ("fri, 14:00"), except a decimal comma ("1,5h").
fn without_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let digit = |i: Option<usize>| i.and_then(|i| chars.get(i)).is_some_and(char::is_ascii_digit);
    (0..chars.len())
        .map(|i| if chars[i] == ',' && !(digit(i.checked_sub(1)) && digit(Some(i + 1))) { ' ' } else { chars[i] })
        .collect()
}

/// A number and a unit, with or without a space, one or more of them: `2h`, `2 hours`, `1h30m`, `1 hour 30 min`,
/// `1.5h`, `1,5 hours`, `90 minutes`, `3 days`, `a week`, `one hour`, `five min`. Rounded to the minute.
fn duration(words: &[String]) -> Option<Duration> {
    let mut joined = String::new();
    for w in words.iter().filter(|w| *w != "and") {
        let w = match w.as_str() {
            "a" | "an" => "1",
            w => NUMBERS.iter().position(|n| *n == w).map_or(w, |i| DIGITS[i]),
        };
        if joined.ends_with(|c: char| c.is_ascii_digit()) && w.starts_with(|c: char| c.is_ascii_digit()) {
            return None; // "1 5h" is no duration
        }
        joined.push_str(w);
    }
    let mut minutes = 0.0;
    let mut rest = joined.as_str();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let number = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(rest.len());
        let n: f64 = rest[..number].replace(',', ".").parse().ok()?;
        rest = &rest[number..];
        let letters = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let unit = &rest[..letters];
        rest = &rest[letters..];
        minutes += n * UNITS.iter().find(|(names, _)| names.contains(&unit))?.1;
    }
    Some(Duration::minutes(minutes.round() as i64))
}

/// A day, a time, or a day and a time, in `now`'s time zone.
fn moment<Tz: TimeZone>(words: &[String], now: &DateTime<Tz>) -> Option<DateTime<Tz>> {
    let today = now.date_naive();
    let words: Vec<&str> = words.iter().map(String::as_str).filter(|w| *w != "at").collect();
    // the time, if any, is at the end: "14:00", "9am", "9 am", "noon"
    let (day_words, time) = match words.as_slice() {
        [day @ .., t, ampm @ ("am" | "pm")] => (day, Some(clock(&format!("{t}{ampm}"))?)),
        [day @ .., t] if clock(t).is_some() => (day, clock(t)),
        all => (all, None),
    };
    let day = if day_words.is_empty() { None } else { Some(date(day_words, today)?) };
    let local = |d: NaiveDate, t: NaiveTime| now.timezone().from_local_datetime(&d.and_time(t)).earliest();
    match (day, time) {
        (Some(d), t) => local(d, t.unwrap_or_else(|| NaiveTime::from_hms_opt(MORNING.0, MORNING.1, 0).expect("a time"))),
        (None, Some(t)) => {
            let at = local(today, t)?;
            if at.with_timezone(&Utc) > now.with_timezone(&Utc) { Some(at) } else { local(today.succ_opt()?, t) }
        }
        (None, None) => None,
    }
}

/// `14:00`, `9:30`, `9am`, `9:30pm`, `noon`.
fn clock(w: &str) -> Option<NaiveTime> {
    if w == "noon" {
        return NaiveTime::from_hms_opt(12, 0, 0);
    }
    let (body, pm) = match (w.strip_suffix("am"), w.strip_suffix("pm")) {
        (Some(b), _) => (b, Some(false)),
        (_, Some(b)) => (b, Some(true)),
        _ => (w, None),
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
        None if pm.is_some() => (body.parse::<u32>().ok()?, 0),
        _ => return None, // a bare number is a day of the month, or nothing
    };
    let h = match pm {
        Some(_) if !(1..=12).contains(&h) => return None,
        Some(true) => h % 12 + 12,
        Some(false) => h % 12,
        None => h,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

/// `today`, `tomorrow`, `fri`, `5 dec`, `dec 5th`, `5 december 2027`, `2026-12-05`.
fn date(words: &[&str], today: NaiveDate) -> Option<NaiveDate> {
    match words {
        ["today"] => Some(today),
        ["tomorrow" | "tmrw" | "tmr"] => today.succ_opt(),
        [w] if weekday(w).is_some() => {
            let target = weekday(w)?;
            let ahead = (7 + target.num_days_from_monday() as i64 - today.weekday().num_days_from_monday() as i64) % 7;
            Some(today + Duration::days(if ahead == 0 { 7 } else { ahead }))
        }
        [w] => NaiveDate::parse_from_str(w, "%Y-%m-%d").ok(),
        [a, b] | [a, b, _] => {
            let (day, month) = match (day_of_month(a), month(b), month(a), day_of_month(b)) {
                (Some(d), Some(m), _, _) => (d, m),
                (_, _, Some(m), Some(d)) => (d, m),
                _ => return None,
            };
            match words {
                [_, _, year] => NaiveDate::from_ymd_opt(year.parse().ok()?, month, day),
                _ => {
                    let this_year = NaiveDate::from_ymd_opt(today.year(), month, day)?;
                    if this_year >= today { Some(this_year) } else { NaiveDate::from_ymd_opt(today.year() + 1, month, day) }
                }
            }
        }
        _ => None,
    }
}

fn day_of_month(w: &str) -> Option<u32> {
    let digits = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let suffix = &w[digits.len()..];
    if !matches!(suffix, "" | "st" | "nd" | "rd" | "th") {
        return None;
    }
    digits.parse().ok().filter(|d| (1..=31).contains(d))
}

/// A month by its name or the start of it, at least three letters: `dec`, `decem`, `december`, `sept`.
fn month(w: &str) -> Option<u32> {
    if w.len() < 3 {
        return None;
    }
    let i = MONTHS.iter().position(|m| w.starts_with(&m[..3]))?;
    (MONTHS[i].starts_with(w) || w == "sept").then_some(i as u32 + 1)
}

fn weekday(w: &str) -> Option<Weekday> {
    if w.len() < 3 {
        return None;
    }
    WEEKDAYS.iter().find(|(name, _)| name.starts_with(w)).map(|(_, d)| *d)
}
