use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use plate::model::{self, Actor, ErrorKind, PlateError, CHART_POINTS, OPEN_MAX};

fn ac(label: &str) -> Actor {
    Actor::Agent { label: label.to_string() }
}
use plate::server::{router, App};
use plate::store::Store;
use serde_json::{json, Value};

// ------------------------------------------------------------------ helpers

#[derive(Clone)]
struct Clock(Arc<Mutex<DateTime<Utc>>>);

impl Clock {
    fn new() -> Clock {
        Clock(Arc::new(Mutex::new(Utc.with_ymd_and_hms(2026, 11, 23, 9, 0, 0).unwrap())))
    }
    fn advance(&self, minutes: i64) {
        *self.0.lock().unwrap() += chrono::Duration::minutes(minutes);
    }
    /// `minutes` of the daemon running: a presence beat every 10 seconds.
    fn run(&self, store: &Store, minutes: i64) {
        for _ in 0..minutes * 6 {
            *self.0.lock().unwrap() += chrono::Duration::seconds(10);
            store.beat();
        }
    }
}

struct Case {
    _dir: tempfile::TempDir,
    path: PathBuf,
    clock: Clock,
    store: Store,
}

impl Case {
    fn new() -> Case {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plate.db");
        let clock = Clock::new();
        let store = Self::open(&path, &clock);
        Case { _dir: dir, path, clock, store }
    }

    fn open(path: &PathBuf, clock: &Clock) -> Store {
        let c = clock.0.clone();
        Store::open_with_clock(Some(path.clone()), Arc::new(move || *c.lock().unwrap())).unwrap()
    }

    fn reopen(&mut self) {
        self.store.close();
        self.store = Self::open(&self.path, &self.clock);
    }

    fn project_with(&self, id: &str, extra: Value, actor: &str) -> Value {
        let mut body = json!({"id": id, "name": format!("Project {id}")});
        merge(&mut body, extra);
        self.store.create_project(&body, &ac(actor)).unwrap()["project"].clone()
    }

    fn project(&self) -> Value {
        self.project_with("ci", json!({}), "agent")
    }

    fn try_card(&self, task: &str, project: &str, extra: Value, actor: &str) -> Result<Value, PlateError> {
        let mut body = json!({"task": task, "project": project});
        merge(&mut body, extra);
        Ok(self.store.create_item(&body, &ac(actor))?["item"].clone())
    }

    fn card_in(&self, task: &str, project: &str) -> Value {
        self.try_card(task, project, json!({}), "helper").unwrap()
    }

    fn card(&self, task: &str) -> Value {
        self.card_in(task, "ci")
    }
}

fn merge(body: &mut Value, extra: Value) {
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn kind<T: std::fmt::Debug>(r: Result<T, PlateError>) -> ErrorKind {
    r.unwrap_err().kind
}

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

fn sorted(mut v: Vec<&str>) -> Vec<String> {
    v.sort();
    v.into_iter().map(String::from).collect()
}

// ------------------------------------------------------------------ the event log

#[test]
fn replay_matches_live_state_and_survives_restart() {
    let mut c = Case::new();
    c.project();
    let a = c.card("Do a thing.");
    let b = c.card("Other.");
    c.clock.advance(5);
    c.store.send_back_item(&id(&b), &json!({"response": "ok"})).unwrap();
    c.store.patch_project("ci", &json!({"name": "Renamed"}), &ac("agent")).unwrap();
    let live = c.store.state();
    assert_eq!(model::replay(&c.store.read_events()).unwrap(), live);
    c.reopen();
    let again = c.store.state();
    assert_eq!(again, live);
    assert_eq!(again.items[&id(&b)].state, model::CardState::SentBack);
    assert_eq!(again.items[&id(&b)].closed_by.as_ref(), Some(&Actor::Person));
    assert_eq!(again.items[&id(&a)].state, model::CardState::Open);
    let conn = rusqlite::Connection::open(&c.path).unwrap();
    let row: String = conn.query_row("SELECT data_json FROM projects WHERE id='ci'", [], |r| r.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&row).unwrap()["name"], "Renamed");
    assert_eq!(c.store.rebuild().unwrap(), live);
}

#[test]
fn events_reference_their_entity_with_a_foreign_key() {
    let c = Case::new();
    c.project();
    let a = id(&c.card("Do a thing."));
    let conn = rusqlite::Connection::open(&c.path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    let insert = |project: Option<&str>, item: Option<&str>| {
        conn.execute(
            r#"INSERT INTO events (ts, actor, project_id, item_id, type, data_json) VALUES ('t','{"type":"agent","label":"a"}',?1,?2,'item.updated','{}')"#,
            rusqlite::params![project, item],
        )
    };
    assert!(insert(Some("nope"), None).is_err());
    assert!(insert(None, Some(&a)).is_ok());
    assert!(insert(Some("ci"), Some(&a)).is_err());
}

#[test]
fn failed_validation_leaves_no_trace() {
    let c = Case::new();
    c.project();
    let before = c.store.last_event_id();
    assert_eq!(kind(c.try_card(&"x".repeat(241), "ci", json!({}), "helper")), ErrorKind::Invalid);
    assert_eq!(c.store.last_event_id(), before);
}

// ------------------------------------------------------------------ cards

#[test]
fn card_shape() {
    let c = Case::new();
    c.project();
    let it = c
        .try_card("Review the PR. Tests pass.", "ci", json!({"link": {"label": "PR", "url": "https://example.com/1"}}), "helper")
        .unwrap();
    assert_eq!(
        keys(&it),
        sorted(vec![
            "id", "task", "link", "project", "project_name", "from", "watchers", "state", "created_at", "updated_at",
            "created_by", "closed_at", "closed_by", "response", "cancel_reason", "thread", "waiting_since"
        ])
    );
    assert_eq!((&it["state"], &it["from"], &it["project_name"]), (&json!("open"), &json!("helper"), &json!("Project ci")));
}

#[test]
fn card_rules() {
    let c = Case::new();
    c.project();
    let bad = [
        (json!({"task": "x".repeat(241), "project": "ci"}), "at most 240"),
        (json!({"task": "ok"}), "project is required"),
        (json!({"project": "ci"}), "task is required"),
        (json!({"task": "ok", "project": "nope"}), "no project 'nope'"),
        (json!({"task": "ok", "project": "ci", "kind": "task"}), "unknown field"),
        (json!({"task": "ok", "project": "ci", "link": [{"url": "https://a"}]}), "one link"),
        (json!({"task": "ok", "project": "ci", "link": {"url": "ftp://a"}}), "http"),
    ];
    for (body, msg) in bad {
        let e = c.store.create_item(&body, &ac("a")).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid, "{body}");
        assert!(e.message.contains(msg), "{} does not mention {msg}", e.message);
    }
    assert_eq!(c.card(&"x".repeat(240))["task"].as_str().unwrap().len(), 240);
}

#[test]
fn send_back_and_cancel_close_once() {
    let c = Case::new();
    c.project();
    let (a, b) = (id(&c.card("a")), id(&c.card("b")));
    c.store.send_back_item(&a, &json!({"response": "ok"})).unwrap();
    assert_eq!(kind(c.store.send_back_item(&a, &json!({"response": "ok"}))), ErrorKind::Conflict);
    assert_eq!(kind(c.store.cancel_item(&a, &json!({}), &ac("helper"))), ErrorKind::Conflict);
    assert_eq!(kind(c.store.send_back_item(&b, &json!({"note": "x"}))), ErrorKind::Invalid);
    assert_eq!(kind(c.store.send_back_item(&b, &json!({"response": "x".repeat(2001)}))), ErrorKind::Invalid);
    for empty in [json!({}), json!({"response": "   "})] {
        assert_eq!(kind(c.store.send_back_item(&b, &empty)), ErrorKind::Invalid);
    }
    let cancelled = c.store.cancel_item(&b, &json!({"reason": "not needed"}), &ac("helper")).unwrap()["item"].clone();
    assert_eq!(
        (&cancelled["state"], &cancelled["cancel_reason"], &cancelled["closed_by"]),
        (&json!("cancelled"), &json!("not needed"), &json!({"type":"agent","label":"helper"}))
    );
    assert_eq!(kind(c.store.patch_item(&b, &json!({"task": "new"}), &ac("helper"))), ErrorKind::Conflict);
    assert_eq!(kind(c.store.send_back_item("p-0000", &json!({"response": "ok"}))), ErrorKind::NotFound);
}

#[test]
fn edit_and_move() {
    let c = Case::new();
    c.project();
    c.project_with("other", json!({}), "agent");
    let a = c.card("Do a thing.");
    let body = json!({"task": "New text.", "project": "other", "link": null});
    let it = c.store.patch_item(&id(&a), &body, &ac("helper")).unwrap()["item"].clone();
    assert_eq!((&it["task"], &it["project"]), (&json!("New text."), &json!("other")));
}

#[test]
fn the_link_can_be_corrected_after_a_send_back() {
    // given a card the person sent back, with a link
    let c = Case::new();
    c.project();
    let a = id(&c.try_card("Check the doc", "ci", json!({"link": {"label": "Doc", "url": "https://example.com/a"}}), "helper").unwrap());
    c.store.send_back_item(&a, &json!({"response": "done"})).unwrap();

    // when its link changes, then it is kept and the rest of the card does not
    let it = c.store.patch_item(&a, &json!({"link": {"label": "Doc", "url": "https://example.com/b"}}), &ac("helper")).unwrap()["item"].clone();
    assert_eq!(it["link"]["url"], json!("https://example.com/b"));
    assert_eq!(it["state"], json!("sent_back"));
    assert_eq!(kind(c.store.patch_item(&a, &json!({"task": "new"}), &ac("helper"))), ErrorKind::Conflict);

    // and a cancelled card's link stays frozen
    let b = id(&c.card("b"));
    c.store.cancel_item(&b, &json!({}), &ac("helper")).unwrap();
    assert_eq!(kind(c.store.patch_item(&b, &json!({"link": null}), &ac("helper"))), ErrorKind::Conflict);
}

// ------------------------------------------------------------------ conversation

#[test]
fn reply_brings_the_same_card_back_with_its_thread() {
    let mut c = Case::new();
    c.project();
    let a = id(&c.card("Pick a or b."));
    c.clock.advance(5);
    c.store.send_back_item(&a, &json!({"response": "b, if it is cheap"})).unwrap();
    c.clock.advance(5);
    let reply = "It is. Merge it now or after the freeze?";
    let it = c.store.reply_item(&a, &json!({"text": reply}), &ac("helper")).unwrap()["item"].clone();
    assert_eq!((&it["state"], &it["closed_at"], &it["task"]), (&json!("open"), &Value::Null, &json!("Pick a or b.")));
    let who = |v: &Value| -> String {
        match v["type"].as_str() {
            Some("agent") => v["label"].as_str().unwrap().to_string(),
            Some(kind) => kind.to_string(),
            None => v.as_str().unwrap_or("").to_string(),
        }
    };
    let thread: Vec<(String, String, String)> = it["thread"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["kind"].as_str().unwrap().into(), who(&m["by"]), m["text"].as_str().unwrap().into()))
        .collect();
    assert_eq!(
        thread,
        vec![
            ("response".into(), "person".into(), "b, if it is cheap".into()),
            ("reply".into(), "helper".into(), reply.into())
        ]
    );
    assert_eq!(it["waiting_since"], it["thread"][1]["at"]);
    assert_eq!(model::latest_ask(&c.store.state().items[&a]), reply);
    let act = c.store.plate()["projects"][0]["activity"][CHART_POINTS - 1].clone();
    assert_eq!((&act["opened"], &act["closed"]), (&json!(2), &json!(1)));
    c.reopen();
    assert_eq!(c.store.get_item(&a).unwrap()["thread"], it["thread"]);
}

#[test]
fn reply_rules() {
    let c = Case::new();
    c.project();
    let a = id(&c.card("a"));
    assert_eq!(kind(c.store.reply_item(&a, &json!({"text": "more"}), &ac("helper"))), ErrorKind::Conflict);
    c.store.send_back_item(&a, &json!({"response": "ok"})).unwrap();
    for body in [json!({}), json!({"text": "x".repeat(241)}), json!({"text": "ok", "link": null})] {
        assert_eq!(kind(c.store.reply_item(&a, &body, &ac("helper"))), ErrorKind::Invalid);
    }
    let b = id(&c.card("b"));
    c.store.cancel_item(&b, &json!({}), &ac("helper")).unwrap();
    assert_eq!(kind(c.store.reply_item(&b, &json!({"text": "more"}), &ac("helper"))), ErrorKind::Conflict);
    for n in 0..OPEN_MAX {
        c.card(&format!("t{n}"));
    }
    // a reply on a full plate waits in line, like a new card
    let it = c.store.reply_item(&a, &json!({"text": "more"}), &ac("helper")).unwrap()["item"].clone();
    assert_eq!(it["state"], "queued");
}

#[test]
fn a_card_is_changed_only_by_whoever_asked_or_watches_it() {
    let c = Case::new();
    c.project(); // created by agent
    let a = id(&c.try_card("a", "ci", json!({"watchers": ["peer"]}), "helper").unwrap());
    let forbidden = c.store.cancel_item(&a, &json!({}), &ac("stranger")).unwrap_err();
    assert_eq!(forbidden.kind, ErrorKind::Forbidden);
    assert!(forbidden.message.contains("added by helper") && forbidden.message.contains("--not-mine"), "{}", forbidden.message);
    assert_eq!(kind(c.store.patch_item(&a, &json!({"task": "b"}), &ac("stranger"))), ErrorKind::Forbidden);
    assert_eq!(kind(c.store.patch_item(&a, &json!({"watchers": ["stranger"]}), &ac("stranger"))), ErrorKind::Forbidden);
    c.store.patch_item(&a, &json!({"task": "b"}), &ac("peer")).unwrap(); // a watcher may
    c.store.send_back_item(&a, &json!({"response": "ok"})).unwrap();
    assert_eq!(kind(c.store.reply_item(&a, &json!({"text": "more"}), &ac("stranger"))), ErrorKind::Forbidden);
    // a reply wakes the others once: no watcher change rides along
    c.store.reply_item(&a, &json!({"text": "more"}), &ac("peer")).unwrap();
    assert_eq!(types_of(&c, &a), ["item.created", "item.updated", "item.sent_back", "item.replied"]);
    // anyone may withdraw a card whose agent is gone, by saying it isn't theirs
    c.store.cancel_item(&a, &json!({"not_mine": true, "reason": "its agent is gone"}), &ac("stranger")).unwrap();
    assert_eq!(c.store.get_item(&a).unwrap()["state"], json!("cancelled"));
    // a project, only by whoever created or watches it
    assert_eq!(kind(c.store.patch_project("ci", &json!({"name": "X"}), &ac("helper"))), ErrorKind::Forbidden);
    assert_eq!(kind(c.store.archive_project("ci", &ac("helper"))), ErrorKind::Forbidden);
    c.store.patch_project("ci", &json!({"watchers": ["agent", "helper"]}), &ac("agent")).unwrap();
    c.store.patch_project("ci", &json!({"name": "X"}), &ac("helper")).unwrap();
}

#[test]
fn a_reply_waits_behind_older_cards() {
    let c = Case::new();
    c.project();
    let a = id(&c.card("first"));
    c.clock.advance(1);
    let b = id(&c.card("second"));
    c.store.send_back_item(&a, &json!({"response": "ok"})).unwrap();
    c.clock.advance(1);
    c.store.reply_item(&a, &json!({"text": "and?"}), &ac("helper")).unwrap();
    let cards: Vec<String> = c.store.plate()["projects"][0]["cards"].as_array().unwrap().iter().map(id).collect();
    assert_eq!(cards, vec![b, a]);
}

// ------------------------------------------------------------------ projects

#[test]
fn a_project_is_only_a_name() {
    let c = Case::new();
    let w = c.store.create_project(&json!({"id": "ci", "name": "Move CI"}), &ac("agent")).unwrap()["project"].clone();
    assert_eq!(keys(&w), sorted(vec!["cards", "id", "name", "watchers", "created_at", "updated_at", "created_by", "messages", "open_items"]));
    for body in [json!({"id": "x", "name": "X", "phase": "plan"}), json!({"id": "Bad Id", "name": "X"}), json!({"id": "y"})] {
        assert_eq!(kind(c.store.create_project(&body, &ac("a"))), ErrorKind::Invalid);
    }
    assert_eq!(kind(c.store.create_project(&json!({"id": "ci", "name": "Again"}), &ac("a"))), ErrorKind::Conflict);
    assert_eq!(kind(c.store.patch_project("ci", &json!({"owner": "x"}), &ac("agent"))), ErrorKind::Invalid);
}

#[test]
fn no_limit_on_projects() {
    let c = Case::new();
    for n in 0..40 {
        c.project_with(&format!("w{n}"), json!({}), "agent");
    }
    assert_eq!(c.store.plate()["projects"].as_array().unwrap().len(), 40);
}

#[test]
fn archive_keeps_everything_and_the_id() {
    let mut c = Case::new();
    c.project_with("ci", json!({"watchers": ["lead"]}), "agent");
    let card = id(&c.card("a"));
    assert_eq!(kind(c.store.archive_project("ci", &ac("agent"))), ErrorKind::Conflict);
    c.store.send_back_item(&card, &json!({"response": "go with B"})).unwrap();
    c.store.archive_project("ci", &ac("agent")).unwrap();
    let last = c.store.envelopes().last().unwrap().clone();
    assert_eq!(last["type"], "project.archived");
    assert!(last["watchers"].as_array().unwrap().contains(&json!("lead")));
    assert_eq!(c.store.plate()["projects"], json!([]));
    assert!(c.store.list_projects(false).is_empty());
    // nothing is lost: the project, its cards and how they ended
    let shown = c.store.get_project("ci").unwrap();
    assert!(shown["archived_at"].is_string());
    assert_eq!(shown["cards"][0]["response"], "go with B");
    assert_eq!(c.store.list_projects(true).iter().map(id).collect::<Vec<_>>(), vec!["ci"]);
    // an archived project takes nothing new, and its id stays taken
    assert_eq!(kind(c.store.archive_project("ci", &ac("agent"))), ErrorKind::NotFound);
    assert_eq!(kind(c.try_card("a", "ci", json!({}), "helper")), ErrorKind::Invalid);
    assert_eq!(kind(c.store.reply_item(&card, &json!({"text": "more?"}), &ac("helper"))), ErrorKind::Conflict);
    let again = c.store.create_project(&json!({"id": "ci", "name": "Again"}), &ac("agent")).unwrap_err();
    assert!(again.message.contains("unarchive"), "{}", again.message);
    c.reopen();
    assert!(c.store.list_projects(false).is_empty());
    c.store.unarchive_project("ci", &ac("agent")).unwrap();
    assert_eq!(kind(c.store.unarchive_project("ci", &ac("agent"))), ErrorKind::Conflict);
    let back = c.store.get_project("ci").unwrap();
    assert_eq!((back["name"].as_str(), back["archived_at"].is_null()), (Some("Project ci"), true));
    assert_eq!(c.store.list_projects(false).iter().map(id).collect::<Vec<_>>(), vec!["ci"]);
    c.store.reply_item(&card, &json!({"text": "more?"}), &ac("helper")).unwrap();
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

#[test]
fn images_go_with_a_response_or_a_message() {
    let c = Case::new();
    c.project();
    let card = id(&c.card("a"));
    assert_eq!(kind(c.store.add_image(b"<svg/>")), ErrorKind::Invalid);
    let img = c.store.add_image(PNG).unwrap()["image"].clone();
    assert_eq!(img["id"], c.store.add_image(PNG).unwrap()["image"]["id"]); // same bytes, same id
    let img = img["id"].as_str().unwrap().to_string();
    assert_eq!(c.store.image(&img).unwrap(), ("image/png".to_string(), PNG.to_vec()));
    let unknown = c.store.send_back_item(&card, &json!({"images": ["img-nope"]}));
    assert_eq!(kind(unknown), ErrorKind::Invalid);
    assert_eq!(kind(c.store.send_back_item(&card, &json!({}))), ErrorKind::Invalid);
    // an image alone is an answer
    let it = c.store.send_back_item(&card, &json!({"images": [img]})).unwrap()["item"].clone();
    assert_eq!(it["thread"][0]["images"], json!([img]));
    assert_eq!(c.store.envelopes().last().unwrap()["data"], json!({"response": "", "task": "a", "images": [img]}));
    c.store.message_project("ci", &json!({"text": "like this", "images": [img]})).unwrap();
    assert_eq!(c.store.envelopes().last().unwrap()["data"]["images"], json!([img]));
}

#[test]
fn images_over_http_and_in_the_cli() {
    let s = api_server();
    let actor = [("X-Plate-Actor", "agent")];
    s.call("POST", "/api/projects", Some(json!({"id": "w", "name": "W"})), &actor);
    let (_, card) = s.call("POST", "/api/items", Some(json!({"task": "t", "project": "w"})), &actor);
    let card = card["item"]["id"].as_str().unwrap().to_string();
    let r = ureq::post(&format!("http://127.0.0.1:{}/api/images", s.port))
        .set("Content-Type", "image/png")
        .send_bytes(PNG)
        .unwrap();
    assert_eq!(r.status(), 201);
    let img: Value = r.into_json().unwrap();
    let url = img["image"]["url"].as_str().unwrap().to_string();
    let got = ureq::get(&format!("http://127.0.0.1:{}{url}", s.port)).call().unwrap();
    assert_eq!(got.content_type(), "image/png");
    let body = json!({"response": "see", "images": [img["image"]["id"]]});
    assert_eq!(s.call("POST", &format!("/api/items/{card}/send-back"), Some(body), &[]).0, 200);
    let (code, out, _) = s.cli(&["show", &card]);
    assert_eq!(code, 0);
    let path = out.split("[image: ").nth(1).unwrap().split(']').next().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), PNG);
    let (_, out, _) = s.cli(&["show", &card, "--json"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["thread"][0]["image_files"][0], path);
}

#[test]
fn cli_archive_list_show_unarchive() {
    let s = api_server();
    assert_eq!(s.cli(&["project", "add", "w", "W", "--as", "a"]).0, 0);
    let (code, out, _) = s.cli(&["project", "archive", "w", "--as", "a"]);
    assert_eq!(code, 0, "{out}");
    assert!(s.cli(&["project"]).1.contains("(no projects)"));
    assert!(s.cli(&["project", "list", "--archived"]).1.contains("archived"));
    assert!(s.cli(&["project", "show", "w"]).1.contains("unarchive"));
    assert_eq!(s.cli(&["project", "add", "w", "W2", "--as", "a"]).0, 1);
    assert_eq!(s.cli(&["project", "unarchive", "w", "--as", "a"]).0, 0);
    assert_eq!(s.cli(&["project", "archive", "w", "--as", "a"]).0, 0);
    assert!(s.cli(&["project", "list", "--archived"]).1.contains("w "));
}

// ------------------------------------------------------------------ the plate

#[test]
fn at_most_seven_open_cards_and_the_rest_wait_in_line() {
    let c = Case::new();
    c.project();
    let cards: Vec<String> = (0..OPEN_MAX).map(|n| id(&c.card(&format!("t{n}")))).collect();
    c.clock.advance(1);
    let eighth = c.try_card("one too many", "ci", json!({}), "helper").unwrap();
    assert_eq!(eighth["state"], "queued");
    c.clock.advance(1);
    let ninth = id(&c.try_card("and another", "ci", json!({}), "helper").unwrap());
    let p = c.store.plate();
    assert_eq!(p["open"], OPEN_MAX);
    assert_eq!(p["queued"].as_array().unwrap().iter().map(id).collect::<Vec<_>>(), vec![id(&eighth), ninth.clone()]);
    assert_eq!(kind(c.store.send_back_item(&id(&eighth), &json!({"response": "x"}))), ErrorKind::Conflict);
    // a slot frees: the first in line comes on, by the daemon
    c.store.cancel_item(&cards[0], &json!({}), &ac("helper")).unwrap();
    assert_eq!(c.store.get_item(&id(&eighth)).unwrap()["state"], json!("open"));
    assert_eq!(c.store.get_item(&ninth).unwrap()["state"], json!("queued"));
    let env = c.store.envelopes().last().unwrap().clone();
    assert_eq!((&env["type"], &env["entity"]["item_id"], &env["actor"]), (&json!("item.resurfaced"), &eighth["id"], &json!({"type":"daemon"})));
    // a queued card can be withdrawn or edited while it waits
    c.store.patch_item(&ninth, &json!({"task": "reworded"}), &ac("helper")).unwrap();
    c.store.cancel_item(&ninth, &json!({}), &ac("helper")).unwrap();
    assert_eq!(c.store.plate()["queued"], json!([]));
}

#[test]
fn a_freed_slot_goes_to_due_reminders_first_then_the_queue_in_arrival_order() {
    let c = Case::new();
    c.project();
    let cards: Vec<String> = (0..OPEN_MAX).map(|n| id(&c.card(&format!("t{n}")))).collect();
    c.store.defer_item(&cards[0], &json!({"when": "1h"})).unwrap();
    c.store.defer_item(&cards[1], &json!({"when": "30m"})).unwrap();
    let (five, six) = (id(&c.card("five")), id(&c.card("six")));
    c.clock.advance(1);
    let early = id(&c.card("queued first"));
    c.clock.advance(1);
    let late = id(&c.card("queued second"));
    assert_eq!(c.store.get_item(&early).unwrap()["state"], json!("queued"));

    c.clock.advance(90); // both reminders due; the plate is full
    c.store.resurface_due();
    let state = |card: &str| c.store.get_item(card).unwrap()["state"].as_str().unwrap().to_string();
    assert_eq!((state(&cards[0]), state(&cards[1])), ("deferred".into(), "deferred".into()));
    // each freed slot: the earliest due reminder, then the other, and only then the queue, longest waiting first
    c.store.send_back_item(&five, &json!({"response": "ok"})).unwrap();
    assert_eq!((state(&cards[1]), state(&cards[0]), state(&early)), ("open".into(), "deferred".into(), "queued".into()));
    c.store.send_back_item(&six, &json!({"response": "ok"})).unwrap();
    assert_eq!((state(&cards[0]), state(&early)), ("open".into(), "queued".into()));
    c.store.send_back_item(&cards[2], &json!({"response": "ok"})).unwrap();
    assert_eq!((state(&early), state(&late)), ("open".into(), "queued".into()));
    c.store.send_back_item(&cards[3], &json!({"response": "ok"})).unwrap();
    assert_eq!(state(&late), "open");
}

#[test]
fn grouping_order_and_closed_cards_hidden() {
    let c = Case::new();
    for p in ["a", "b", "idle-old", "idle-new"] {
        c.project_with(p, json!({}), "agent");
    }
    c.clock.advance(1);
    let b1 = id(&c.card_in("b1", "b"));
    c.clock.advance(1);
    let a1 = id(&c.card_in("a1", "a"));
    c.clock.advance(1);
    let b2 = id(&c.card_in("b2", "b"));
    let gone = id(&c.card_in("gone", "a"));
    c.store.send_back_item(&gone, &json!({"response": "ok"})).unwrap();
    c.clock.advance(1);
    let x = id(&c.card_in("x", "idle-new"));
    c.store.cancel_item(&x, &json!({}), &ac("helper")).unwrap();
    let p = c.store.plate();
    let order: Vec<String> = p["projects"].as_array().unwrap().iter().map(id).collect();
    assert_eq!(order, vec!["b", "a", "idle-new", "idle-old"]);
    let cards = |n: usize| -> Vec<String> { p["projects"][n]["cards"].as_array().unwrap().iter().map(id).collect() };
    assert_eq!(cards(0), vec![b1, b2]);
    assert_eq!(cards(1), vec![a1]);
    assert_eq!(p["open"], 3);
}

#[test]
fn activity_counts_opened_and_closed_cumulatively() {
    let c = Case::new();
    c.project();
    let a = id(&c.card("a"));
    c.clock.advance(60);
    c.card("b");
    c.clock.advance(60);
    c.store.send_back_item(&a, &json!({"response": "ok"})).unwrap();
    c.clock.advance(60);
    let act = c.store.plate()["projects"][0]["activity"].as_array().unwrap().clone();
    assert_eq!(act.len(), CHART_POINTS);
    assert_eq!((&act[0]["opened"], &act[0]["closed"]), (&json!(1), &json!(0)));
    assert_eq!((&act[CHART_POINTS - 1]["opened"], &act[CHART_POINTS - 1]["closed"]), (&json!(2), &json!(1)));
    let opened: Vec<i64> = act.iter().map(|p| p["opened"].as_i64().unwrap()).collect();
    assert!(opened.windows(2).all(|w| w[0] <= w[1]), "never goes down");
}

#[test]
fn activity_of_a_brand_new_project() {
    let c = Case::new();
    c.project();
    let act = c.store.plate()["projects"][0]["activity"].as_array().unwrap().clone();
    assert!(act.iter().all(|p| p["opened"] == 0 && p["closed"] == 0));
}

// ------------------------------------------------------------------ watchers

#[test]
fn watcher_defaults() {
    let c = Case::new();
    let w = c.project_with("ci", json!({"watchers": ["helper"]}), "agent");
    assert_eq!(w["watchers"], json!(["agent", "helper"]));
    // a card is watched by whoever added it (and any extra labels), not by the project's watchers
    let it = c.try_card("a", "ci", json!({"watchers": ["extra"]}), "asker").unwrap();
    assert_eq!(it["watchers"], json!(["asker", "extra"]));
    // what the person says to a project goes to its watchers only; the page counts its card watchers as on it too
    assert_eq!(model::audience(&c.store.state(), "ci"), vec!["agent", "helper"]);
    assert_eq!(model::agents_on(&c.store.state(), "ci"), vec!["agent", "helper", "asker", "extra"]);
    for bad in [json!({"watchers": ["with\nnewline"]}), json!({"from": "with\ttab"})] {
        assert_eq!(kind(c.try_card("a", "ci", bad, "asker")), ErrorKind::Invalid);
    }
}

#[test]
fn watchers_live_in_their_own_tables() {
    let c = Case::new();
    c.project_with("ci", json!({"watchers": ["helper"]}), "agent");
    let it = c.try_card("a", "ci", json!({"watchers": ["extra"]}), "asker").unwrap();
    let conn = rusqlite::Connection::open(&c.path).unwrap();
    let labels = |sql: &str, key: &str| -> Vec<String> {
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt.query_map([key], |r| r.get::<_, String>(0)).unwrap();
        let mut out: Vec<String> = rows.map(|r| r.unwrap()).collect();
        out.sort();
        out
    };
    assert_eq!(labels("SELECT label FROM project_watchers WHERE project_id=?1", "ci"), vec!["agent", "helper"]);
    assert_eq!(labels("SELECT label FROM item_watchers WHERE item_id=?1", &id(&it)), vec!["asker", "extra"]);
    // the snapshots keep their data, not the watcher list (that is in the tables)
    let pj: String = conn.query_row("SELECT data_json FROM projects WHERE id='ci'", [], |r| r.get(0)).unwrap();
    assert!(serde_json::from_str::<Value>(&pj).unwrap().get("watchers").is_none());
}

#[test]
fn watcher_patch_replaces_with_its_own_event() {
    let c = Case::new();
    c.project();
    let it = id(&c.card("a"));
    let n = c.store.last_event_id();
    c.store.patch_item(&it, &json!({"watchers": ["z"]}), &ac("helper")).unwrap();
    c.store.patch_item(&it, &json!({"watchers": ["z"]}), &ac("helper")).unwrap(); // unchanged: no event
    c.store.patch_project("ci", &json!({"watchers": ["y"], "name": "Project ci"}), &ac("agent")).unwrap(); // same name: no update
    let types: Vec<String> =
        c.store.events(n, 200)["events"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap().into()).collect();
    assert_eq!(types, vec!["item.watchers", "project.watchers"]);
}

#[test]
fn envelopes_carry_watchers_after_the_event() {
    let c = Case::new();
    c.project();
    let it = id(&c.card("a"));
    c.store.patch_item(&it, &json!({"watchers": ["only"]}), &ac("helper")).unwrap();
    let envs = c.store.envelopes();
    // a change of watchers is for the labels it added or removed only
    assert_eq!(envs[envs.len() - 1]["watchers"], json!(["only", "helper"]));
    assert_eq!(envs[envs.len() - 2]["watchers"], json!(["helper"]));
    assert_eq!(keys(&envs[envs.len() - 1]), sorted(vec!["id", "ts", "type", "entity", "actor", "watchers", "data"]));
    c.store.send_back_item(&it, &json!({"response": "Done, merged."})).unwrap();
    assert_eq!(c.store.envelopes().last().unwrap()["data"], json!({"response": "Done, merged.", "task": "a"}));
}

// ------------------------------------------------------------------ the HTTP API

struct Server {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    port: u16,
}

fn server(ping_every: Duration, ui_wait: Duration) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(Some(dir.path().join("plate.db"))).unwrap());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut app = App::new(store.clone(), port);
    app.quiet = true;
    app.ping_every = ping_every;
    app.ui_wait = ui_wait;
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, router(Arc::new(app))).await.unwrap();
        });
    });
    Server { _dir: dir, store, port }
}

fn api_server() -> Server {
    server(Duration::from_secs(15), Duration::from_millis(200))
}

impl Server {
    fn call(&self, method: &str, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (u16, Value) {
        let mut req = ureq::request(method, &format!("http://127.0.0.1:{}{path}", self.port));
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let result = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        match result {
            Ok(r) => (r.status(), r.into_json().unwrap()),
            Err(ureq::Error::Status(code, r)) => (code, r.into_json().unwrap()),
            Err(e) => panic!("{e}"),
        }
    }

    fn cli(&self, args: &[&str]) -> (i32, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_plate"))
            .args(args)
            .env("PLATE_PORT", self.port.to_string())
            .output()
            .unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
    }
}

#[test]
fn api_flow_and_errors() {
    let s = api_server();
    let actor = [("X-Plate-Actor", "agent")];
    let (status, w) = s.call("POST", "/api/projects", Some(json!({"id": "api-project", "name": "API"})), &actor);
    assert_eq!((status, &w["project"]["watchers"]), (201, &json!(["agent"])));
    let (status, c) = s.call("POST", "/api/items", Some(json!({"task": "Do it.", "project": "api-project"})), &actor);
    assert_eq!(status, 201);
    let iid = id(&c["item"]);
    let (_, p) = s.call("GET", "/api/plate", None, &[]);
    assert_eq!(p["projects"][0]["cards"][0]["id"], json!(iid));
    assert_eq!(s.call("POST", &format!("/api/items/{iid}/send-back"), Some(json!({})), &[]).0, 400);
    // the person's endpoints: an agent saying who it is there is a mistake
    let (status, e) = s.call("POST", &format!("/api/items/{iid}/send-back"), Some(json!({"response": "x"})), &actor);
    assert_eq!(status, 400);
    assert!(e["error"].as_str().unwrap().contains("the person's"), "{e}");
    for path in ["/api/items/{iid}/defer", "/api/projects/api-project/messages"] {
        assert_eq!(s.call("POST", &path.replace("{iid}", &iid), Some(json!({"text": "x", "when": "2h"})), &actor).0, 400, "{path}");
    }
    let (status, r) = s.call("POST", &format!("/api/items/{iid}/send-back"), Some(json!({"response": "  Go with A.  "})), &[]);
    assert_eq!((status, &r["item"]["state"], &r["item"]["response"]), (200, &json!("sent_back"), &json!("Go with A.")));
    assert_eq!(r["item"]["closed_by"], json!({"type":"person"}));
    assert_eq!(s.call("POST", &format!("/api/items/{iid}/send-back"), Some(json!({"response": "again"})), &[]).0, 409);
    assert_eq!(s.call("GET", "/api/items/p-zzzz", None, &[]).0, 404);
    assert_eq!(s.call("POST", "/api/items", Some(json!({"task": "x"})), &actor).0, 400);
    // an agent says who it is, and can't be the person
    let task = json!({"task": "x", "project": "api-project"});
    for headers in [&[][..], &[("X-Plate-Actor", "  ")][..]] {
        let (status, e) = s.call("POST", "/api/items", Some(task.clone()), headers);
        assert_eq!(status, 400, "{e}");
    }
    for gone in ["resolve", "reopen", "note"] {
        assert_eq!(s.call("POST", &format!("/api/items/{iid}/{gone}"), Some(json!({})), &[]).0, 404);
    }
    assert_eq!(s.call("GET", "/api/projects/api-project/history", None, &[]).0, 404);
    assert_eq!(s.call("PATCH", "/api/plate", Some(json!({})), &[]).0, 405);
    let (_, p) = s.call("GET", "/api/plate", None, &[]);
    assert_eq!(p["projects"][0]["cards"], json!([]));
    for n in 0..OPEN_MAX {
        s.call("POST", "/api/items", Some(json!({"task": format!("t{n}"), "project": "api-project"})), &actor);
    }
    let (status, queued) = s.call("POST", "/api/items", Some(json!({"task": "one more", "project": "api-project"})), &actor);
    assert_eq!((status, &queued["item"]["state"]), (201, &json!("queued")));
    // the newest events, oldest first
    let (_, ev) = s.call("GET", "/api/events?limit=2", None, &[]);
    let ids: Vec<i64> = ev["events"].as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()).collect();
    let last = s.store.last_event_id();
    assert_eq!(ids, vec![last - 1, last]);
}

#[test]
fn rejects_non_loopback_host_and_origin() {
    let s = api_server();
    assert_eq!(s.call("GET", "/api/plate", None, &[("Host", "evil.example")]).0, 403);
    assert_eq!(s.call("GET", "/api/plate", None, &[("Origin", "http://evil.example")]).0, 403);
}

#[test]
fn static_ui_served() {
    let s = api_server();
    // every file in web/ (a new module included), and the page itself
    let files = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/web")).unwrap();
    let paths = files.map(|f| format!("/{}", f.unwrap().file_name().to_string_lossy())).chain(["/".to_string()]);
    for path in paths {
        let r = ureq::get(&format!("http://127.0.0.1:{}{path}", s.port)).call().unwrap();
        assert_eq!(r.status(), 200, "{path}");
    }
}

#[test]
fn config_carries_the_words_of_a_defer_command() {
    let s = api_server();
    let (_, config) = s.call("GET", "/api/config", None, &[]);
    let words = |key: &str| config["defer"][key].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(words("keywords"), ["remind me", "remind", "defer"]);
    assert!(words("time_words").contains(&"tomorrow".to_string()));
    assert!(words("completions").contains(&"remind me in 30 min".to_string()));
}

#[test]
fn ui_hashes_answer_at_once_then_wait_for_a_change() {
    let s = api_server();
    let (_, ui) = s.call("GET", "/api/ui", None, &[]);
    assert!(ui["files"]["app.js"].is_string());
    let started = std::time::Instant::now();
    let (_, again) = s.call("GET", &format!("/api/ui?since={}", ui["ui"].as_str().unwrap()), None, &[]);
    assert_eq!(again, ui); // unchanged: waits it out
    assert!(started.elapsed() >= Duration::from_millis(150));
}

// ------------------------------------------------------------------ the CLI

#[test]
fn cli_add_send_back_and_plate_text() {
    let s = api_server();
    assert_eq!(s.cli(&["project", "add", "cli-project", "CLI work", "--as", "bot"]).0, 0);
    // anything that changes the plate needs a label
    let (code, _, err) = s.cli(&["add", "t", "--project", "cli-project"]);
    assert_eq!(code, 2);
    assert!(err.contains("--as"), "{err}");
    let (code, out, err) = s.cli(&[
        "add", "Review it. Then merge.", "--project", "cli-project", "--link", "PR=https://example.com/2", "--as", "bot", "--json",
    ]);
    assert_eq!(code, 0, "{err}");
    let iid = id(&serde_json::from_str(&out).unwrap());
    let (_, out, _) = s.cli(&[]);
    assert!(out.contains("CLI work") && out.contains(&iid), "{out}");
    let (_, out, _) = s.cli(&["--json"]);
    assert!(serde_json::from_str::<Value>(&out).unwrap()["projects"][0].get("activity").is_none(), "the chart is the UI's");
    s.call("POST", &format!("/api/items/{iid}/send-back"), Some(json!({"response": "Merged."})), &[]);
    let (_, out, _) = s.cli(&["show", &iid, "--json"]);
    let shown: Value = serde_json::from_str(&out).unwrap();
    assert_eq!((&shown["state"], &shown["response"]), (&json!("sent_back"), &json!("Merged.")));
    let (code, _, err) = s.cli(&["add", &"x".repeat(241), "--project", "cli-project", "--as", "bot"]);
    assert_eq!(code, 1);
    assert!(err.contains("at most 240"), "{err}");
    // nothing that hides or drives text is taken: control, bidi and zero-width characters
    for task in ["clear\u{1b}[2J me", "flip \u{202E}txt", "in\u{200B}visible", "tab\tand\nnewline are fine"] {
        let (status, _) = s.call("POST", "/api/items", Some(json!({"task": task, "project": "cli-project"})), &[("X-Plate-Actor", "bot")]);
        assert_eq!(status, if task.starts_with("tab") { 201 } else { 400 }, "{task:?}");
    }
    for bad in [json!({"id": "x", "name": "two\nlines"}), json!({"id": "y", "name": "Y", "watchers": ["a\u{2066}b"]})] {
        assert_eq!(s.call("POST", "/api/projects", Some(bad), &[("X-Plate-Actor", "bot")]).0, 400);
    }
    // a multi-line task stays in its column
    let (_, out, _) = s.cli(&[]);
    assert!(out.contains("tab\tand\n") && !out.contains("\nnewline"), "{out:?}");
    assert!(s.cli(&["--version"]).1.starts_with("plate "));
}

#[test]
fn cli_removed_commands_and_flags_are_gone() {
    let s = api_server();
    let gone: &[&[&str]] = &[
        &["resolve", "p-1"],
        &["done", "p-1"],
        &["ack", "p-1"],
        &["send-back", "p-1", "--response", "x"],
        &["defer", "p-1", "2h"],
        &["project", "message", "w", "x"],
        &["add", "t", "--project", "w", "--wait"],
        &["reply", "p-1", "x", "--wait"],
        &["note", "p-1", "x"],
        &["rank", "p-1", "1"],
        &["reopen", "p-1"],
        &["add", "task", "x", "--project", "w", "--option", "a:b"],
        &["project", "update", "w", "--phase", "plan"],
        &["project", "history", "w"],
        &["work", "add", "w", "W"],
        &["add", "t", "--workstream", "w"],
        &["add", "t", "--project", "w", "--link", "a=https://a", "--link", "b=https://b"],
    ];
    for argv in gone {
        assert_eq!(s.cli(argv).0, 2, "{argv:?}");
    }
}

#[test]
fn cli_exit_codes_tell_a_stopped_daemon_from_a_mistake() {
    let db = std::env::temp_dir().join(format!("plate-exit-codes-{}.db", std::process::id())); // never started
    let run = |port: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_plate")).args(args).env("PLATE_PORT", port).env("PLATE_DB", &db).output().unwrap()
    };
    let out = run("9", &[]);
    assert_eq!(out.status.code(), Some(3));
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(err.trim(), "plate: Plate isn't running on port 9: run `plate start`");
    let out = run("9", &["events", "--follow", "--as", "a"]); // a follow fails at once too
    assert_eq!(out.status.code(), Some(3));
    for port in ["", "nope", "99999"] {
        let out = run(port, &[]);
        assert_eq!(out.status.code(), Some(2), "PLATE_PORT={port:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("PLATE_PORT"));
    }
    assert_eq!(run("9", &["add"]).status.code(), Some(2)); // clap: a missing argument
}

#[test]
fn start_runs_one_daemon_per_database_and_stop_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("sub").join("plate.db");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
    let run = |port: &str, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_plate")).args(args).env("PLATE_PORT", port).env("PLATE_DB", &db).output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    let (code, out, err) = run(&port, &["start"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Plate is running"), "{out}");
    assert!(run(&port, &["start"]).1.contains("already running"));
    // a second daemon on the same database is refused, and the client finds the one that runs
    let (code, _, err) = run(&other, &["start"]);
    assert_eq!(code, 2);
    assert!(err.contains(&format!("already runs on")) && err.contains(&format!("PLATE_PORT={port}")), "{err}");
    let (code, _, err) = run(&other, &[]);
    assert_eq!(code, 3);
    assert!(err.contains(&format!("set PLATE_PORT={port}")), "{err}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(db.parent().unwrap()), 0o700);
        assert_eq!(mode(&db), 0o600);
    }
    let (code, out, _) = run(&port, &["stop"]);
    assert_eq!(code, 0);
    assert!(out.contains("stopped"), "{out}");
    assert_eq!(run(&port, &[]).0, 3);
    // an empty PLATE_DB is a mistake, not the default database
    let out = Command::new(env!("CARGO_BIN_EXE_plate")).args(["serve"]).env("PLATE_PORT", &port).env("PLATE_DB", "").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("PLATE_DB is set but empty"));
    let out = Command::new(env!("CARGO_BIN_EXE_plate")).args(["serve"]).env("PLATE_PORT", "nope").env("PLATE_DB", &db).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "serve, like every command, calls a bad PLATE_PORT a usage mistake");
}

#[test]
fn the_cli_talks_only_to_the_daemon_of_its_database() {
    let s = api_server(); // serves a database in its own temp dir
    let elsewhere = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_plate"))
        .env("PLATE_PORT", s.port.to_string())
        .env("PLATE_DB", elsewhere.path().join("plate.db"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("but the Plate on port"), "{}", String::from_utf8_lossy(&out.stderr));
    let (_, config) = s.call("GET", "/api/config", None, &[]);
    let same = Command::new(env!("CARGO_BIN_EXE_plate"))
        .env("PLATE_PORT", s.port.to_string())
        .env("PLATE_DB", config["db"].as_str().unwrap())
        .output()
        .unwrap();
    assert_eq!(same.status.code(), Some(0));
}

#[test]
fn any_label_works_end_to_end() {
    let s = api_server();
    for label in ["café", "łódź", "two words", "50%"] {
        let id = format!("p{}", label.len());
        let (code, _, err) = s.cli(&["project", "add", &id, "P", "--as", label]);
        assert_eq!(code, 0, "{label}: {err}");
        assert_eq!(s.store.get_project(&id).unwrap()["created_by"], json!({"type":"agent","label": label}));
    }
    // a listening label with a space keeps its name (and so its cursor)
    let _listening = Sse::open(s.port, "/api/stream?as=two%20words", &[]); // listening once its headers came
    let (_, plate) = s.call("GET", "/api/plate", None, &[]);
    let listening: Vec<Value> = plate["projects"].as_array().unwrap().iter().flat_map(|p| p["listening"].as_array().unwrap().clone()).collect();
    assert!(listening.contains(&json!("two words")), "{listening:?}");
    assert_eq!(s.cli(&["project", "add", "q", "Q", "--as", "@person"]).0, 0);
}

#[test]
fn events_without_follow_are_the_streams_envelopes() {
    let s = api_server();
    let me = [("X-Plate-Actor", "me")];
    s.call("POST", "/api/projects", Some(json!({"id": "w", "name": "W"})), &me);
    let (_, card) = s.call("POST", "/api/items", Some(json!({"task": "t", "project": "w"})), &me);
    let card = id(&card["item"]);
    let since = s.store.last_event_id();
    s.call("POST", &format!("/api/items/{card}/send-back"), Some(json!({"response": "ok"})), &[]);
    // catching up with --mine without following: the person's answer, not my own events
    let (code, out, _) = s.cli(&["events", "--mine", "--as", "me", "--json"]);
    assert_eq!(code, 0);
    let lines: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(), ["item.sent_back"]);
    assert_eq!(lines[0]["data"]["task"], "t");
    let (_, out, _) = s.cli(&["events", "--mine", "--as", "me", "--since", &since.to_string()]);
    assert!(out.contains("response=ok") && !out.contains("task="), "{out}");
    // limits: 1 to 1000, and not with --follow
    for bad in [&["events", "--limit", "0"][..], &["events", "--limit", "5", "--follow"][..]] {
        assert_eq!(s.cli(bad).0, 2, "{bad:?}");
    }
    let (code, out, _) = s.cli(&["help", "events"]);
    assert_eq!(code, 0);
    assert!(out.contains("--mine"), "{out}");
    // --as only where it means something
    assert_eq!(s.cli(&["skill", "--as", "x"]).0, 2);
}

#[test]
fn a_card_back_from_a_defer_brings_its_note_to_the_front() {
    let c = Case::new();
    c.project();
    let first = id(&c.card("first"));
    c.clock.advance(1);
    let a = id(&c.card("Rotate the key."));
    c.store.defer_item(&a, &json!({"when": "1h", "note": "after the freeze"})).unwrap();
    c.clock.advance(61);
    c.store.resurface_due();
    let env = c.store.envelopes().last().unwrap().clone();
    assert_eq!(env["data"], json!({"was": "deferred", "deferred_until": "2026-11-23T10:01:00.000Z", "note": "after the freeze"}));
    let cards = c.store.plate()["projects"][0]["cards"].clone();
    assert_eq!((id(&cards[0]), id(&cards[1])), (a.clone(), first));
    assert_eq!((&cards[0]["came_back"], &cards[0]["defer_note"]), (&json!(true), &json!("after the freeze")));
    c.store.send_back_item(&a, &json!({"response": "done"})).unwrap();
    assert!(c.store.get_item(&a).unwrap().get("defer_note").is_none());
}

#[test]
fn no_other_site_may_frame_the_page() {
    let s = api_server();
    let r = ureq::get(&format!("http://127.0.0.1:{}/", s.port)).call().unwrap();
    assert_eq!(r.header("X-Frame-Options"), Some("DENY"));
    assert_eq!(r.header("Content-Security-Policy"), Some("frame-ancestors 'none'"));
}

// ------------------------------------------------------------------ the event stream

struct Sse {
    status: u16,
    content_type: String,
    reader: BufReader<Box<dyn Read + Send + Sync>>,
}

enum Block {
    Event(Value),
    Comment(String),
    Presence,
}

impl Sse {
    fn open(port: u16, path: &str, headers: &[(&str, &str)]) -> Sse {
        let agent = ureq::AgentBuilder::new().timeout_read(Duration::from_secs(5)).build();
        let mut req = agent.get(&format!("http://127.0.0.1:{port}{path}"));
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => r,
            Err(e) => panic!("{e}"),
        };
        Sse {
            status: resp.status(),
            content_type: resp.header("Content-Type").unwrap_or("").into(),
            reader: BufReader::new(resp.into_reader()),
        }
    }

    fn next_block(&mut self) -> Block {
        let mut lines = vec![];
        loop {
            let mut line = String::new();
            assert!(self.reader.read_line(&mut line).unwrap() > 0, "stream closed");
            let line = line.trim_end_matches('\n').to_string();
            if line.is_empty() {
                if !lines.is_empty() {
                    break;
                }
                continue;
            }
            lines.push(line);
        }
        if lines.iter().all(|l| l.starts_with(':')) {
            return Block::Comment(lines[0][1..].trim().into());
        }
        let field = |name: &str| lines.iter().find_map(|l| l.strip_prefix(&format!("{name}: "))).unwrap().to_string();
        if field("event") == "presence" {
            return Block::Presence;
        }
        assert_eq!(field("event"), "plate");
        let env: Value = serde_json::from_str(&field("data")).unwrap();
        assert_eq!(field("id"), env["id"].to_string());
        Block::Event(env)
    }

    fn events(&mut self, n: usize) -> Vec<Value> {
        let mut out = vec![];
        while out.len() < n {
            if let Block::Event(e) = self.next_block() {
                out.push(e);
            }
        }
        out
    }

    fn wait_for_ping(&mut self) {
        assert!(matches!(self.next_block(), Block::Comment(c) if c == "ping"));
    }
}

fn stream_server() -> Server {
    server(Duration::from_millis(300), Duration::from_millis(200))
}

fn seed(s: &Server) -> (String, String) {
    s.store.create_project(&json!({"id": "w", "name": "W", "watchers": ["o"]}), &ac("a")).unwrap();
    let a = s.store.create_item(&json!({"task": "one", "project": "w"}), &ac("a")).unwrap();
    let b = s.store.create_item(&json!({"task": "two", "project": "w"}), &ac("b")).unwrap();
    (id(&a["item"]), id(&b["item"]))
}

fn event_ids(s: &Server) -> Vec<i64> {
    s.store.events(0, 200)["events"].as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()).collect()
}

fn ids_of(events: &[Value]) -> Vec<i64> {
    events.iter().map(|e| e["id"].as_i64().unwrap()).collect()
}

#[test]
fn stream_headers_and_replay_from_since() {
    let s = stream_server();
    seed(&s);
    let ids = event_ids(&s);
    let mut c = Sse::open(s.port, &format!("/api/stream?since={}", ids[1]), &[]);
    assert_eq!(c.status, 200);
    assert!(c.content_type.starts_with("text/event-stream"));
    let got = c.events(ids.len() - 2);
    assert_eq!(ids_of(&got), ids[2..]);
    assert_eq!(got[0]["type"], "item.created");
    assert_eq!(got[got.len() - 1]["watchers"], json!(["b"]));
}

#[test]
fn stream_since_zero_replays_everything_and_last_event_id_wins() {
    let s = stream_server();
    seed(&s);
    let ids = event_ids(&s);
    let mut c = Sse::open(s.port, "/api/stream?since=0", &[]);
    assert_eq!(ids_of(&c.events(ids.len())), ids);
    let last = ids[ids.len() - 2].to_string();
    let mut c2 = Sse::open(s.port, "/api/stream?since=0", &[("Last-Event-ID", &last)]);
    assert_eq!(ids_of(&c2.events(1)), vec![ids[ids.len() - 1]]);
}

#[test]
fn stream_without_since_only_new_events() {
    let s = stream_server();
    seed(&s);
    let mut c = Sse::open(s.port, "/api/stream", &[]);
    c.wait_for_ping(); // the subscriber is attached
    let it = s.store.create_item(&json!({"task": "new", "project": "w"}), &ac("z")).unwrap();
    let e = c.events(1).remove(0);
    assert_eq!((&e["type"], &e["entity"]["item_id"], &e["actor"]), (&json!("item.created"), &it["item"]["id"], &json!({"type":"agent","label":"z"})));
}

#[test]
fn stream_live_push_to_two_subscribers() {
    let s = stream_server();
    let (a, _) = seed(&s);
    let last = s.store.last_event_id();
    let mut c1 = Sse::open(s.port, &format!("/api/stream?since={last}"), &[]);
    let mut c2 = Sse::open(s.port, &format!("/api/stream?since={last}"), &[]);
    c1.wait_for_ping();
    c2.wait_for_ping();
    s.store.send_back_item(&a, &json!({"response": "ok"})).unwrap();
    for c in [&mut c1, &mut c2] {
        let e = c.events(1).remove(0);
        assert_eq!((&e["type"], &e["actor"]), (&json!("item.sent_back"), &json!({"type":"person"})));
        assert_eq!(e["watchers"], json!(["a"]));
    }
    // the HTTP API path pushes too
    assert_eq!(s.call("POST", &format!("/api/items/{a}/cancel"), Some(json!({})), &[("X-Plate-Actor", "a")]).0, 409); // already sent back
    let b = id(&s.store.create_item(&json!({"task": "three", "project": "w"}), &ac("a")).unwrap()["item"]);
    assert_eq!(s.call("POST", &format!("/api/items/{b}/send-back"), Some(json!({"response": "ok"})), &[]).0, 200);
    for c in [&mut c1, &mut c2] {
        let types: Vec<Value> = c.events(2).iter().map(|e| e["type"].clone()).collect();
        assert_eq!(types, vec![json!("item.created"), json!("item.sent_back")]);
    }
}

#[test]
fn stream_ping() {
    let s = stream_server();
    let mut c = Sse::open(s.port, "/api/stream", &[]);
    c.wait_for_ping();
    c.wait_for_ping();
}

#[test]
fn stream_rejects_bad_input_and_non_loopback() {
    let s = stream_server();
    assert_eq!(Sse::open(s.port, "/api/stream?since=x", &[]).status, 400);
    assert_eq!(Sse::open(s.port, "/api/stream", &[("Last-Event-ID", "abc")]).status, 400);
    assert_eq!(Sse::open(s.port, "/api/stream", &[("Host", "evil.example")]).status, 403);
}

#[test]
fn stream_subscriber_disconnect_does_not_break_others() {
    let s = stream_server();
    seed(&s);
    {
        let mut gone = Sse::open(s.port, "/api/stream", &[]);
        gone.wait_for_ping();
    }
    let mut c = Sse::open(s.port, "/api/stream", &[]);
    c.wait_for_ping();
    for n in 0..3 {
        s.store.create_item(&json!({"task": format!("n{n}"), "project": "w"}), &ac("z")).unwrap();
    }
    assert_eq!(c.events(3).len(), 3);
}

#[test]
fn cli_follow_mine_hears_the_person_and_the_queue() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let s = api_server();
    let spawn = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_plate"))
            .args(args)
            .env("PLATE_PORT", s.port.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let as_agent = [("X-Plate-Actor", "agent")];
    s.call("POST", "/api/projects", Some(json!({"id": "w", "name": "W"})), &as_agent);
    let ids: Vec<String> = (0..OPEN_MAX)
        .map(|n| id(&s.call("POST", "/api/items", Some(json!({"task": format!("t{n}"), "project": "w"})), &as_agent).1["item"]))
        .collect();

    // follows from now, and only what someone else did to the agent's cards
    let mut follow = spawn(&["events", "--follow", "--mine", "--json", "--as", "agent"]);
    let mut lines = BufReader::new(follow.stdout.take().unwrap()).lines();
    std::thread::sleep(Duration::from_millis(500));

    // the plate is full: the card waits in line
    let (code, out, _) = s.cli(&["add", "waited", "--project", "w", "--as", "agent", "--json"]);
    assert_eq!(code, 0);
    let waited = id(&serde_json::from_str(&out).unwrap());
    // the agent's own cancel isn't news to it; the person's answer and the daemon bringing its card on are
    s.call("POST", &format!("/api/items/{}/cancel", ids[0]), Some(json!({})), &as_agent);
    s.call("POST", &format!("/api/items/{}/send-back", ids[1]), Some(json!({"response": "ok"})), &[]);

    let mut next = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
    let first = next();
    assert_eq!((&first["type"], &first["entity"]["item_id"]), (&json!("item.resurfaced"), &json!(waited)));
    let second = next();
    assert_eq!((&second["type"], &second["entity"]["item_id"], &second["actor"]), (&json!("item.sent_back"), &json!(ids[1]), &json!({"type":"person"})));
    follow.kill().unwrap();
}

// ------------------------------------------------------------------ messages to a project

#[test]
fn a_message_goes_to_everyone_on_the_project() {
    let mut c = Case::new();
    c.project_with("ci", json!({"watchers": ["helper"]}), "agent"); // watched by agent and helper
    c.try_card("Review it.", "ci", json!({}), "carder").unwrap(); // a card's agent doesn't watch the project
    let r = c.store.message_project("ci", &json!({"text": "  Also check staging.  "})).unwrap();
    assert_eq!((&r["message"]["text"], &r["message"]["by"]), (&json!("Also check staging."), &json!({"type":"person"})));
    assert_eq!(r["audience"], json!(["agent", "helper"]));
    let env = c.store.envelopes().pop().unwrap();
    assert_eq!((&env["type"], &env["watchers"]), (&json!("project.message"), &json!(["agent", "helper"])));
    assert!(c.store.resume("carder").1.is_empty(), "not the card's agent");

    // nobody has received it: a label new to the daemon is sent it first
    let (pos, backlog) = c.store.resume("helper");
    assert_eq!((pos, ids_of(&backlog)), (c.store.envelopes().len(), vec![env["id"].as_i64().unwrap()]));
    c.store.delivered("helper", env["id"].as_i64().unwrap());
    // once someone has, a new label starts from now
    assert!(c.store.resume("agent").1.is_empty());

    // a known label resumes after the last event it was sent, also after a restart
    c.card("Next.");
    c.reopen();
    let (pos, backlog) = c.store.resume("helper");
    assert!(backlog.is_empty());
    assert_eq!(c.store.envelopes()[pos..].iter().map(|e| e["type"].clone()).collect::<Vec<_>>(), vec![json!("item.created")]);

    for bad in [json!({}), json!({"text": " "}), json!({"text": "x".repeat(241)}), json!({"text": "x", "to": "y"})] {
        assert_eq!(kind(c.store.message_project("ci", &bad)), ErrorKind::Invalid);
    }
    assert_eq!(kind(c.store.message_project("nope", &json!({"text": "x"}))), ErrorKind::NotFound);
}

#[test]
fn a_labelled_stream_listens_resumes_and_tells_the_ui() {
    let s = stream_server();
    s.store.create_project(&json!({"id": "w", "name": "W"}), &ac("agent")).unwrap();
    let listening = |s: &Server| s.call("GET", "/api/plate", None, &[]).1["projects"][0]["listening"].clone();
    let mut ui = Sse::open(s.port, "/api/stream", &[]);

    // said while nobody listens: the agent's first stream starts with it
    let (status, _) = s.call("POST", "/api/projects/w/messages", Some(json!({"text": "Use the new key."})), &[]);
    assert_eq!(status, 201);
    let _ = ui.events(1);
    let mut agent = Sse::open(s.port, "/api/stream?as=agent", &[]);
    let got = agent.events(1).remove(0);
    assert_eq!((&got["type"], &got["data"]["text"]), (&json!("project.message"), &json!("Use the new key.")));
    assert_eq!(listening(&s), json!(["agent"]));
    assert!(matches!(ui.next_block(), Block::Presence | Block::Comment(_)));

    // gone: no longer listening (noticed at the next ping); back: resumes with what it missed
    drop(agent);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(listening(&s), json!([]));
    s.call("POST", "/api/projects/w/messages", Some(json!({"text": "Second."})), &[]);
    let mut agent = Sse::open(s.port, "/api/stream?as=agent", &[]);
    assert_eq!(agent.events(1)[0]["data"]["text"], json!("Second."));
}

#[test]
fn the_lock_counts_only_time_a_page_was_open_and_the_machine_awake() {
    let c = Case::new();
    let store = Arc::new(Case::open(&c.path, &c.clock));
    store.create_project(&json!({"id": "ci", "name": "CI"}), &ac("agent")).unwrap();
    store.create_item(&json!({"task": "Approve the rollout", "project": "ci"}), &ac("agent")).unwrap();
    let attended = |s: &Store| s.plate()["projects"][0]["cards"][0]["attended_secs"].as_i64().unwrap();

    c.clock.run(&store, 90); // no page open
    assert_eq!(attended(&store), 0);

    let page = store.page_open();
    c.clock.run(&store, 30);
    assert_eq!(attended(&store), 30 * 60);

    c.clock.advance(8 * 60); // asleep: no beats
    c.clock.run(&store, 20);
    let woke = 10; // the span restarts at the first beat after waking
    assert_eq!(attended(&store), 50 * 60 - woke, "the night is left out");

    let second = store.page_open(); // another tab shares the span
    c.clock.run(&store, 5);
    drop(second);
    drop(page);
    c.clock.run(&store, 60); // every page closed
    assert_eq!(attended(&store), 55 * 60 - woke);

    drop(store);
    let reopened = Arc::new(Case::open(&c.path, &c.clock));
    assert_eq!(attended(&reopened), 55 * 60 - woke, "the spans are kept across restarts");
    let _page = reopened.page_open();
    c.clock.run(&reopened, 5);
    assert_eq!(attended(&reopened), 60 * 60 - woke);
}

#[test]
fn the_lock_leaves_out_time_the_display_was_off() {
    let c = Case::new();
    let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let screen = on.clone();
    let store = Arc::new(Case::open(&c.path, &c.clock).with_screen(Arc::new(move || screen.load(std::sync::atomic::Ordering::SeqCst))));
    store.create_project(&json!({"id": "ci", "name": "CI"}), &ac("agent")).unwrap();
    store.create_item(&json!({"task": "Approve the rollout", "project": "ci"}), &ac("agent")).unwrap();
    let attended = |s: &Store| s.plate()["projects"][0]["cards"][0]["attended_secs"].as_i64().unwrap();
    let _page = store.page_open();
    c.clock.run(&store, 30);
    on.store(false, std::sync::atomic::Ordering::SeqCst);
    c.clock.run(&store, 120); // awake (an agent's caffeinate), the page open, the display off
    assert_eq!(attended(&store), 30 * 60, "two hours of a dark display are left out");
    on.store(true, std::sync::atomic::Ordering::SeqCst);
    c.clock.run(&store, 10);
    assert_eq!(attended(&store), 40 * 60 - 10, "counting again from the first beat with the display on");
}

// ------------------------------------------------------------------ deferring

fn types_of(c: &Case, card: &str) -> Vec<String> {
    c.store.envelopes().iter().filter(|e| e["entity"]["item_id"] == card).map(|e| e["type"].as_str().unwrap().to_string()).collect()
}

fn open_ids(c: &Case) -> Vec<String> {
    c.store.plate()["projects"].as_array().unwrap().iter().flat_map(|p| p["cards"].as_array().unwrap().iter().map(id)).collect()
}

#[test]
fn a_deferred_card_leaves_the_plate_and_comes_back_on_time() {
    let c = Case::new();
    c.project();
    let a = id(&c.card("Approve the rollout."));
    c.clock.advance(30);
    let it = c.store.defer_item(&a, &json!({"when": "for 2h", "note": "after the deploy"})).unwrap()["item"].clone();
    assert_eq!((&it["state"], &it["deferred_until"]), (&json!("deferred"), &json!("2026-11-23T11:30:00.000Z")));
    let env = c.store.envelopes().last().unwrap().clone();
    assert_eq!((&env["type"], &env["data"]["note"], &env["watchers"]), (&json!("item.deferred"), &json!("after the deploy"), &json!(["helper"])));
    assert_eq!(env["actor"], json!({"type":"person"}));
    let p = c.store.plate();
    assert!(open_ids(&c).is_empty(), "off the plate while deferred");
    assert_eq!((p["open"].clone(), p["deferred"][0]["id"].clone()), (json!(0), json!(a)));
    assert_eq!(kind(c.store.send_back_item(&a, &json!({"response": "x"}))), ErrorKind::Conflict);

    c.clock.advance(119);
    c.store.resurface_due();
    assert!(open_ids(&c).is_empty(), "not yet");
    c.clock.advance(1);
    c.store.resurface_due();
    assert_eq!(open_ids(&c), vec![a.clone()]);
    assert_eq!(types_of(&c, &a), ["item.created", "item.deferred", "item.resurfaced"]);
    let back = c.store.get_item(&a).unwrap();
    assert_eq!((&back["state"], &back["waiting_since"], back.get("deferred_until")), (&json!("open"), &json!("2026-11-23T11:30:00.000Z"), None));
    assert_eq!(c.store.envelopes().last().unwrap()["actor"], json!({"type":"daemon"}));
}

#[test]
fn deferred_cards_leave_room_and_take_it_first_when_due() {
    let c = Case::new();
    c.project();
    let cards: Vec<String> = (0..OPEN_MAX).map(|n| id(&c.card(&format!("t{n}")))).collect();
    c.store.defer_item(&cards[0], &json!({"when": "1h"})).unwrap();
    c.store.defer_item(&cards[1], &json!({"when": "30m"})).unwrap();
    let five = id(&c.card("fits: deferred cards don't count"));
    let six = id(&c.card("fits too"));
    assert_eq!(c.try_card("full again", "ci", json!({}), "helper").unwrap()["state"], "queued");

    c.clock.advance(90); // both due, no room: they wait in the daemon
    c.store.resurface_due();
    assert_eq!(c.store.get_item(&cards[1]).unwrap()["state"], json!("deferred"));
    c.store.send_back_item(&five, &json!({"response": "ok"})).unwrap();
    // the longest overdue came back in the same step, before any agent could add a card
    assert_eq!(c.store.get_item(&cards[1]).unwrap()["state"], json!("open"));
    assert_eq!(c.store.get_item(&cards[0]).unwrap()["state"], json!("deferred"));
    c.store.cancel_item(&six, &json!({}), &ac("helper")).unwrap();
    assert_eq!(c.store.get_item(&cards[0]).unwrap()["state"], json!("open"));
}

#[test]
fn defer_rules() {
    let c = Case::new();
    c.project();
    let a = id(&c.card("a"));
    assert_eq!(kind(c.store.defer_item(&a, &json!({"when": "12/05"}))), ErrorKind::Invalid);
    assert_eq!(kind(c.store.defer_item(&a, &json!({}))), ErrorKind::Invalid);
    for bad in ["now", "in 0 min"] {
        assert_eq!(kind(c.store.defer_item(&a, &json!({"when": bad}))), ErrorKind::Invalid, "{bad}");
    }
    c.store.defer_item(&a, &json!({"when": "1h"})).unwrap();
    assert_eq!(kind(c.store.defer_item(&a, &json!({"when": "3 days"}))), ErrorKind::Conflict); // already deferred
    assert_eq!(c.store.get_item(&a).unwrap()["deferred_until"], "2026-11-23T10:00:00.000Z");
    c.store.patch_item(&a, &json!({"task": "a, reworded"}), &ac("helper")).unwrap();
    assert_eq!(kind(c.store.archive_project("ci", &ac("agent"))), ErrorKind::Conflict);
    c.store.cancel_item(&a, &json!({"reason": "done another way"}), &ac("helper")).unwrap();
    assert_eq!(kind(c.store.defer_item(&a, &json!({"when": "1h"}))), ErrorKind::Conflict);
    c.clock.advance(120);
    c.store.resurface_due();
    assert_eq!(c.store.get_item(&a).unwrap()["state"], json!("cancelled"));
    assert_eq!(c.store.envelopes().last().unwrap()["data"], json!({"reason": "done another way"}));
    let b = id(&c.card("b"));
    c.store.cancel_item(&b, &json!({}), &ac("helper")).unwrap();
    assert_eq!(c.store.envelopes().last().unwrap()["data"], json!({}), "no reason: no null in the log");
}

#[test]
fn the_page_reads_a_defer_command_at_the_end_of_a_response() {
    let c = Case::new();
    let r = c.store.read_defer(&json!({"text": "Waiting on legal, remind me in 2h \n"})).unwrap();
    assert_eq!(r["defer"], json!({"note": "Waiting on legal", "command": "remind me in 2h", "when": "in 2h", "deferred_until": "2026-11-23T11:00:00.000Z"}));
    assert_eq!(c.store.read_defer(&json!({"text": "Looks good, merge it."})).unwrap()["defer"], Value::Null);
}
