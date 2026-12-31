use plate::cli::{clean, parse_link};
use plate::model;
use serde_json::json;

#[test]
fn a_link_keeps_the_equals_signs_of_its_url() {
    let l = parse_link("PR=https://x.com/?a=b&c=d").ok().unwrap();
    assert_eq!(l, json!({"label": "PR", "url": "https://x.com/?a=b&c=d"}));
    let l = parse_link("https://x.com/?a=b").ok().unwrap();
    assert_eq!(l, json!({"url": "https://x.com/?a=b"}));
    let l = parse_link("PR=HTTPS://X.com/1").ok().unwrap();
    assert_eq!(l, json!({"label": "PR", "url": "HTTPS://X.com/1"}));
    assert!(parse_link("no link here").is_err());
}

#[test]
fn printed_text_has_no_control_characters() {
    assert_eq!(clean("a\x1b[2Jb\x07\nc\td"), "a[2Jb\nc\td");
}

#[test]
fn the_person_label_is_reserved() {
    assert_eq!(serde_json::to_value(model::Actor::Person).unwrap(), json!({"type": "person"}));
    assert!(model::agent_label(Some("@person")).is_ok());
    assert!(model::agent_label(Some("")).is_err());
    assert_eq!(model::agent_label(Some(" ci ")).ok().unwrap(), "ci");
}
