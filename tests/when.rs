use chrono::{DateTime, FixedOffset, TimeZone};
use plate::when::{command_at_end, resolve, vocabulary};

#[test]
fn every_suggested_command_reads_and_is_made_of_known_words() {
    let v = vocabulary();
    for c in v.completions {
        assert!(command_at_end(c, &now()).is_some(), "{c} doesn't read");
        let keyword = v.keywords.iter().find(|k| c.starts_with(*k)).expect("starts with a keyword");
        for w in c[keyword.len()..].split_whitespace() {
            assert!(v.time_words.contains(&w) || w.starts_with(|ch: char| ch.is_ascii_digit()), "{w} in {c}");
        }
    }
}

/// Wednesday 2 December 2026, 10:30 in UTC+1.
fn now() -> DateTime<FixedOffset> {
    FixedOffset::east_opt(3600).unwrap().with_ymd_and_hms(2026, 12, 2, 10, 30, 0).unwrap()
}

fn at(when: &str) -> String {
    match resolve(when, &now()) {
        Ok(t) => t.with_timezone(&FixedOffset::east_opt(3600).unwrap()).format("%a %Y-%m-%d %H:%M").to_string(),
        Err(e) => format!("error: {e}"),
    }
}

#[test]
fn durations_count_from_now() {
    assert_eq!(at("2h"), "Wed 2026-12-02 12:30");
    assert_eq!(at("for 1h30m"), "Wed 2026-12-02 12:00");
    assert_eq!(at("in 1h 30m"), "Wed 2026-12-02 12:00");
    assert_eq!(at("90 minutes"), "Wed 2026-12-02 12:00");
    assert_eq!(at("3 days"), "Sat 2026-12-05 10:30");
    assert_eq!(at("a week"), "Wed 2026-12-09 10:30");
    assert!(at("now").starts_with("error"), "now is not later");
    for (when, then) in [("2 hours", "12:30"), ("2hours", "12:30"), ("2 hr", "12:30"), ("2hrs", "12:30"), ("2 H", "12:30"),
        ("45m", "11:15"), ("45 m", "11:15"), ("45min", "11:15"), ("45 mins", "11:15"), ("45 minute", "11:15"),
        ("1 hour 30 min", "12:00"), ("1 hour and 30 minutes", "12:00"), ("1.5h", "12:00"), ("1,5 hours", "12:00"),
        ("an hour", "11:30"), ("one hour", "11:30"), ("in two hours", "12:30"), ("five min", "10:35"),
        ("one hour and thirty", "error"), ("nine minutes", "10:39")] {
        if then == "error" {
            assert!(at(when).starts_with("error"), "{when}");
            continue;
        }
        assert_eq!(at(when), format!("Wed 2026-12-02 {then}"), "{when}");
    }
    assert!(at("1 5h").starts_with("error"));
    assert!(at("2 lightyears").starts_with("error"));
}

#[test]
fn moments_take_the_next_one() {
    assert_eq!(at("tomorrow"), "Thu 2026-12-03 09:00");
    assert_eq!(at("until fri 14:00"), "Fri 2026-12-04 14:00");
    assert_eq!(at("Friday at 2pm"), "Fri 2026-12-04 14:00");
    assert_eq!(at("wed"), "Wed 2026-12-09 09:00"); // today is Wednesday: the next one
    assert_eq!(at("14:00"), "Wed 2026-12-02 14:00");
    assert_eq!(at("9:00"), "Thu 2026-12-03 09:00"); // already past today
    assert_eq!(at("on 5 dec"), "Sat 2026-12-05 09:00");
    assert_eq!(at("dec 5th 17:30"), "Sat 2026-12-05 17:30");
    assert_eq!(at("3 jan"), "Sun 2027-01-03 09:00"); // already past this year
    assert_eq!(at("2026-12-24"), "Thu 2026-12-24 09:00");
    assert_eq!(at("today 18:00"), "Wed 2026-12-02 18:00");
}

#[test]
fn ambiguous_or_past_times_are_refused() {
    assert!(at("12/05").contains("different countries"));
    assert!(at("5.12").contains("different countries"));
    assert!(at("today").contains("already passed"));
    assert!(at("later").contains("can't read"));
    assert!(at("2 years").starts_with("error"));
    assert!(at("17").starts_with("error"));
}

#[test]
fn the_command_is_found_at_the_end() {
    let c = command_at_end("Waiting on legal, remind me fri 14:00  \n", &now()).unwrap();
    assert_eq!((c.note.as_str(), c.command.as_str(), c.when.as_str()), ("Waiting on legal", "remind me fri 14:00", "fri 14:00"));
    assert_eq!(command_at_end("defer 2h", &now()).unwrap().note, "");
    assert_eq!(command_at_end("Remind in 2h", &now()).unwrap().when, "in 2h");
    assert_eq!(command_at_end("I'll remind me to defer until tomorrow", &now()).unwrap().command, "defer until tomorrow");
    assert_eq!(command_at_end("Defer this to the infra team.", &now()), None);
    assert_eq!(command_at_end("defer until fri. Thanks", &now()), None);
    assert_eq!(command_at_end("predefer 2h", &now()), None);
}
