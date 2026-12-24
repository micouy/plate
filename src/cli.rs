//! `plate`: a thin CLI client for the Plate daemon (and `plate serve`, the daemon itself).

use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

use chrono::Local;
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Map, Value};

use crate::model::{self, parse_time, TASK_MAX};

const EPILOG_MAIN: &str = "\
New here? Run `plate skill` for how to use Plate well.

Plate shows one person what needs them, grouped by project. A card is a task only
they can do: one task, at most 240 characters, and at most one link. The person answers in
the web UI, with \"send back\" and a response. Every card belongs to a project, which is only
an id and a name. Everything is an append-only event log.

The CLI is for agents. Who you are: pass --as LABEL (or set PLATE_ACTOR); anything that
changes the plate needs it. Labels are opaque strings; in events, the person is @person and
the daemon @plate.

Typical flow for an agent that needs the person:
  plate project add ci-creds \"Move CI to short-lived credentials\" --as ci-creds
  plate add \"Review the PR that moves CI to short-lived credentials. Tests pass.\" \\
        --project ci-creds --link \"PR=https://example.com/pr/42\" --as ci-creds
  plate events --follow --mine --as ci-creds   # keep running in the background: item.sent_back carries the response
  plate show p-1a2b --json                     # check one card once: state \"sent_back\", response holds the answer

Exit codes: 0 ok, 1 request rejected (message on stderr), 2 usage mistake,
3 Plate isn't running (run `plate start`).
Daemon: http://127.0.0.1:$PLATE_PORT (default 4340), database $PLATE_DB (default ~/.plate/plate.db).";

const SKILL: &str = include_str!("skill.md");

#[derive(Parser)]
#[command(name = "plate", version, about = "Plate: nothing falls off your plate.", after_help = EPILOG_MAIN)]
struct Cli {
    #[command(flatten)]
    out: Out,
    #[command(subcommand)]
    command: Option<Command>,
}

/// Who you are, for the commands that change the plate or follow it.
#[derive(Args, Clone, Default)]
struct Who {
    /// who you are as an agent: a label you pick, the same every time (default $PLATE_ACTOR)
    #[arg(long = "as", value_name = "LABEL")]
    actor: Option<String>,
}

/// Machine output, for the commands that print something.
#[derive(Args, Clone, Copy, Default)]
struct Out {
    /// print JSON instead of text
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Command {
    /// show the plate (same as plain `plate`)
    ShowPlate {
        #[command(flatten)]
        out: Out,
    },
    /// put a card on the plate
    #[command(after_help = format!("\
A card is tweet-sized: TASK is at most {TASK_MAX} characters of plain language. Lead with
what the person needs to do, then say what done looks like. At most one --link: the one place where the person acts or checks.

example:
  plate add \"Review the PR that moves CI to short-lived credentials. Tests pass.\" \\
        --project ci-creds --link \"PR=https://example.com/pr/42\" --as ci-creds

Prints the new id (p-xxxx). Hear the answer with `plate events --follow --mine` running in the background
(item.sent_back carries the response); `plate show ID --json` checks the card once.

When the plate is full (7 open cards), the card waits in line (state \"queued\") and comes onto
the plate by itself once there is room, in the order cards arrived (item.resurfaced)."))]
    Add(AddArgs),
    /// answer the person's response on the same card, which comes back onto the plate
    #[command(after_help = format!("\
Use it when the person's response needs a follow-up: they see your reply under their response,
so they know what it refers to. TEXT is at most {TASK_MAX} characters. Only a card that was sent
back can get a reply. The card comes back onto the plate (on a full plate it waits in line, like
a new card), and you hear about it from then on.

example:
  plate reply p-1a2b \"Merged. The old secrets go on Friday unless you object.\" --as ci-creds"))]
    Reply {
        /// the card (p-xxxx)
        id: String,
        /// the reply: at most 240 characters
        #[arg(value_name = "TEXT")]
        text: String,
        #[command(flatten)]
        who: Who,
        #[command(flatten)]
        out: Out,
    },
    /// withdraw a card that is no longer needed (yours, or one you watch)
    Cancel {
        /// the card (p-xxxx)
        id: String,
        /// optional: why it is no longer needed
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// cancel a card someone else added (e.g. its agent is gone); without it, only its asker or watchers can
        #[arg(long)]
        not_mine: bool,
        #[command(flatten)]
        who: Who,
        #[command(flatten)]
        out: Out,
    },
    /// change a card that still waits for the person (yours, or one you watch)
    Edit {
        /// the card (p-xxxx)
        id: String,
        /// new task (max 240 characters)
        #[arg(long, value_name = "TASK")]
        task: Option<String>,
        /// move the card to another project
        #[arg(long, value_name = "ID")]
        project: Option<String>,
        /// who asked, as the person sees it on hover ('' removes it)
        #[arg(long = "from", value_name = "LABEL")]
        from_: Option<String>,
        /// replaces the link: LABEL=URL or a URL ('' removes it)
        #[arg(long, value_name = "LABEL=URL")]
        link: Option<String>,
        #[command(flatten)]
        who: Who,
        #[command(flatten)]
        out: Out,
    },
    /// show one card (use --json to check for the answer once)
    Show {
        /// the card (p-xxxx)
        id: String,
        #[command(flatten)]
        out: Out,
    },
    /// projects: list them, or add/rename/archive/show one
    #[command(after_help = "\
A project is only an id and a name; cards belong to one. Archive one once none of its cards is open:
it leaves the plate but keeps everything, and its id stays taken until you unarchive it.

examples:
  plate project
  plate project add ci-creds \"Move CI to short-lived credentials\"
  plate project rename ci-creds \"Short-lived CI credentials\"
  plate project archive ci-creds
  plate project list --archived
  plate project show ci-creds          # every card it had, also when archived
  plate project unarchive ci-creds")]
    Project {
        #[command(subcommand)]
        action: Option<ProjectCommand>,
    },
    /// add watcher labels on a card or project
    #[command(after_help = WATCH_EPILOG)]
    Watch(WatchArgs),
    /// remove watcher labels on a card or project
    #[command(after_help = WATCH_EPILOG)]
    Unwatch(WatchArgs),
    /// print the event feed (all changes, oldest first)
    #[command(after_help = "\
Without --follow: the newest --limit events (after --since, if given), oldest first, with data.
With --follow: streams events as they happen (from /api/stream, server-sent events):
envelopes {id, ts, type, entity, actor, watchers, data}. It picks up where your
last --follow (same --as) stopped, so nothing that happened in between is missed; the first time,
it starts from now, after any message to your projects that nobody has received. --since N
replays from event N instead. While it runs, the person sees you as listening.
Reconnects on its own when the daemon restarts; if Plate stays unreachable for 30 seconds, it
exits with code 3 (run `plate start`, then follow again). Keep it running in the background (in
Claude Code, with the Monitor tool) so each event wakes you; don't use a job that exits after one event.

--mine keeps only what you need to hear: changes someone else made to cards and projects you watch.")]
    Events {
        /// only events with id > N (default: all without --follow; with it, where your last --follow stopped)
        #[arg(long, value_name = "N")]
        since: Option<i64>,
        /// without --follow: how many of the newest events to print, 1 to 1000 (default 200)
        #[arg(long, value_name = "N", conflicts_with = "follow", value_parser = clap::value_parser!(u32).range(1..=1000))]
        limit: Option<u32>,
        /// then stream new events as they happen
        #[arg(long)]
        follow: bool,
        /// only changes someone else made to cards and projects you (--as) watch
        #[arg(long)]
        mine: bool,
        #[command(flatten)]
        who: Who,
        #[command(flatten)]
        out: Out,
    },
    /// print instructions for using Plate well
    Skill,
    /// start the daemon in the background, unless it is running already
    #[command(after_help = "\
Starts `plate serve` detached from this shell, logging to daemon.log next to the database
(~/.plate/daemon.log by default), and waits until it answers. The web UI is then at
http://127.0.0.1:$PLATE_PORT. Run it whenever a command says Plate isn't running (exit code 3).")]
    Start,
    /// stop the daemon running on this database
    Stop,
    /// run the daemon in the foreground (127.0.0.1:$PLATE_PORT, db $PLATE_DB)
    Serve {
        /// the port to listen on (default $PLATE_PORT, else 4340)
        #[arg(long)]
        port: Option<u16>,
    },
}

const WATCH_EPILOG: &str = "\
Watchers are opaque labels of whoever wants to hear about changes; every event in
/api/stream carries the entity's watchers. The id is looked up as a card first, then as
a project (use --project to skip the card lookup).";

#[derive(Args)]
struct AddArgs {
    /// what the person needs to do: at most 240 characters
    #[arg(value_name = "TASK")]
    task: String,
    /// the project this card belongs to
    #[arg(long, value_name = "ID")]
    project: String,
    /// the card's one link
    #[arg(long, value_name = "LABEL=URL")]
    link: Option<String>,
    /// who asked (default: --as)
    #[arg(long = "from", value_name = "LABEL")]
    from_: Option<String>,
    /// also notify this label of changes (repeatable; you watch your own cards anyway)
    #[arg(long, value_name = "LABEL")]
    watch: Vec<String>,
    #[command(flatten)]
    who: Who,
    #[command(flatten)]
    out: Out,
}

#[derive(Args)]
struct WatchArgs {
    /// card id (p-xxxx) or project id
    id: String,
    /// the labels to add or remove
    #[arg(value_name = "LABEL", required = true)]
    label: Vec<String>,
    /// the id is a project
    #[arg(long)]
    project: bool,
    #[command(flatten)]
    who: Who,
    #[command(flatten)]
    out: Out,
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// create a project
    Add {
        /// slug, e.g. ci-creds
        id: String,
        /// what the work is, as the person sees it
        name: String,
        /// also notify this label of messages and changes (repeatable; added to --as)
        #[arg(long, value_name = "LABEL")]
        watch: Vec<String>,
        #[command(flatten)]
        who: Who,
        #[command(flatten)]
        out: Out,
    },
    /// rename a project (yours, or one you watch)
    Rename {
        /// the project's id
        id: String,
        /// the new name
        name: String,
        #[command(flatten)]
        who: Who,
        #[command(flatten)]
        out: Out,
    },
    /// list the projects (--archived: the archived ones)
    List {
        /// list the archived projects instead
        #[arg(long)]
        archived: bool,
        #[command(flatten)]
        out: Out,
    },
    /// take a project with no open cards off the plate; nothing is deleted (yours, or one you watch)
    Archive {
        /// the project's id
        id: String,
        #[command(flatten)]
        who: Who,
        #[command(flatten)]
        out: Out,
    },
    /// bring an archived project back (yours, or one you watched)
    Unarchive {
        /// the project's id
        id: String,
        #[command(flatten)]
        who: Who,
        #[command(flatten)]
        out: Out,
    },
    /// show one project, archived or not, with every card it had
    Show {
        /// the project's id
        id: String,
        #[command(flatten)]
        out: Out,
    },
}

// ------------------------------------------------------------------ the API client

struct ApiError {
    /// The HTTP status, or one of the codes below.
    status: u16,
    message: String,
}

/// The daemon could not be reached.
const UNREACHABLE: u16 = 0;
/// A mistake the CLI catches itself.
const USAGE: u16 = 2;

impl ApiError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        ApiError { status, message: message.into() }
    }
    /// The exit code: 1 rejected, 2 usage mistake, 3 Plate isn't running.
    fn exit_code(&self) -> i32 {
        match self.status {
            UNREACHABLE => 3,
            USAGE => 2,
            _ => 1,
        }
    }
}

/// A usage mistake the CLI catches itself (exit 2).
fn usage(msg: impl Into<String>) -> ApiError {
    ApiError::new(USAGE, msg)
}

fn port() -> Result<u16, ApiError> {
    crate::server::port().map_err(usage)
}

fn base_url() -> Result<String, ApiError> {
    Ok(format!("http://127.0.0.1:{}", port()?))
}

/// The daemon isn't there. With PLATE_DEBUG set, the message also says why the connection failed.
fn unreachable(reason: impl std::fmt::Display) -> ApiError {
    let port = port().map_or_else(|_| "?".into(), |p| p.to_string());
    let mut message = format!("Plate isn't running on port {port}: run `plate start`");
    if let Some((_, other)) = crate::store::db_path().ok().and_then(|db| crate::server::running_on(&db)) {
        message = format!("Plate runs on this database at port {other}, not {port}: set PLATE_PORT={other}");
    }
    if std::env::var_os("PLATE_DEBUG").is_some() {
        message.push_str(&format!(" ({reason})"));
    }
    ApiError::new(UNREACHABLE, message)
}

/// A failed request: exit 3 only when nothing answers (no connection), else 1.
fn transport(e: ureq::Error) -> ApiError {
    match &e {
        ureq::Error::Transport(t)
            if matches!(t.kind(), ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns | ureq::ErrorKind::Io) =>
        {
            unreachable(e)
        }
        _ => ApiError::new(1, format!("the request failed: {e}")),
    }
}

fn http_error(code: u16, resp: ureq::Response) -> ApiError {
    let reason = resp.status_text().to_string();
    match resp.into_json::<Value>() {
        Ok(Value::Object(body)) => {
            let message = body.get("error").and_then(|m| m.as_str().map(str::to_string)).unwrap_or(reason);
            ApiError { status: code, message }
        }
        _ => ApiError::new(code, reason),
    }
}

/// A label in a header: percent-encoded UTF-8, so any label fits (the daemon decodes it).
fn header_label(label: &str) -> String {
    label
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The same file, whatever the spelling of its path.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    let real = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    real(a) == real(b)
}

/// With PLATE_DB set, the daemon on PLATE_PORT must serve that database, not another plate (checked once).
fn check_db() -> Result<(), ApiError> {
    static CHECKED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    if std::env::var_os("PLATE_DB").is_none() {
        return Ok(());
    }
    let checked = CHECKED.get_or_init(|| {
        let ours = crate::store::db_path()?;
        let theirs = match raw_api("GET", "/api/config", None, None) {
            Ok(config) => config["db"].as_str().unwrap_or_default().to_string(),
            Err(_) => return Ok(()), // not running (or failing): the request itself says so
        };
        if same_file(&ours, std::path::Path::new(&theirs)) {
            return Ok(());
        }
        Err(format!(
            "PLATE_DB is {}, but the Plate on port {} serves {theirs}; set PLATE_PORT to the daemon of your database, \
             or start one there with `plate start` and another PLATE_PORT",
            ours.display(),
            crate::server::port().unwrap_or_default()
        ))
    });
    checked.clone().map_err(usage)
}

fn api(method: &str, path: &str, body: Option<Value>, actor: Option<&str>) -> Result<Value, ApiError> {
    check_db()?;
    raw_api(method, path, body, actor)
}

fn raw_api(method: &str, path: &str, body: Option<Value>, actor: Option<&str>) -> Result<Value, ApiError> {
    let mut req = ureq::request(method, &format!("{}{path}", base_url()?)).timeout(Duration::from_secs(15));
    if let Some(actor) = actor {
        req = req.set("X-Plate-Actor", &header_label(actor));
    }
    let result = match body {
        Some(body) => req.send_json(body),
        None => req.call(),
    };
    match result {
        Ok(resp) => resp.into_json().map_err(|e| ApiError::new(1, format!("bad response from the daemon: {e}"))),
        Err(ureq::Error::Status(code, resp)) => Err(http_error(code, resp)),
        Err(e) => Err(transport(e)),
    }
}

/// How long `--follow` waits for a daemon that went away before it gives up (exit 3).
const GONE_FOR: Duration = Duration::from_secs(30);

/// Call `f` with each envelope from /api/stream, reconnecting with Last-Event-ID if the connection drops.
///
/// With `listener`, the daemon counts that label as listening, and without `since` resumes after the last event
/// it sent that label (a new label: from now, after the messages to its projects nobody received yet). Fails at
/// once if the daemon isn't running, and after GONE_FOR if it goes away and doesn't come back.
fn stream(since: Option<i64>, listener: Option<&str>, mut f: impl FnMut(&Value)) -> Result<(), ApiError> {
    check_db()?;
    let mut last = since;
    let mut gone: Option<std::time::Instant> = None;
    let mut connected_once = false;
    loop {
        let agent = ureq::AgentBuilder::new().timeout_read(Duration::from_secs(60)).build(); // the daemon pings every 15 s
        let mut req = agent.get(&format!("{}/api/stream", base_url()?));
        if let Some(label) = listener {
            req = req.query("as", label);
        }
        if let Some(last) = last {
            req = req.set("Last-Event-ID", &last.to_string());
        }
        match req.call() {
            Ok(resp) => {
                connected_once = true;
                gone = None;
                for line in BufReader::new(resp.into_reader()).lines() {
                    let Ok(line) = line else { break };
                    if let Some(data) = line.strip_prefix("data:") {
                        if let Ok(env) = serde_json::from_str::<Value>(data.trim()) {
                            last = env["id"].as_i64().or(last);
                            f(&env);
                        }
                    }
                }
            }
            Err(ureq::Error::Status(code, resp)) => return Err(http_error(code, resp)),
            Err(e) if !connected_once => return Err(transport(e)),
            Err(e) => {
                let since = *gone.get_or_insert_with(|| {
                    eprintln!("plate: the daemon went away; waiting for it to come back");
                    std::time::Instant::now()
                });
                if since.elapsed() >= GONE_FOR {
                    return Err(transport(e));
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

// ------------------------------------------------------------------ formatting

/// Text from cards, events and errors without control characters (but with its line breaks and tabs), so it
/// can't move the cursor, clear the screen or retitle the terminal it is printed to.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

/// `println!`, through `clean`.
macro_rules! say {
    ($($arg:tt)*) => { println!("{}", clean(&format!($($arg)*))) };
}

/// An actor's label: the label of `{"type": "agent"}`, else its type (`person`, `daemon`).
fn actor_text(v: &Value) -> String {
    match v.get("type").and_then(Value::as_str) {
        Some("agent") => v["label"].as_str().unwrap_or("").to_string(),
        Some(kind) => kind.to_string(),
        None => v.as_str().unwrap_or("").to_string(),
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn when(ts: &str) -> String {
    let Some(dt) = parse_time(ts) else { return String::new() };
    let dt = dt.with_timezone(&Local);
    if dt.date_naive() == Local::now().date_naive() {
        dt.format("today %H:%M").to_string()
    } else {
        dt.format("%a %d %b %H:%M").to_string()
    }
}

/// What the card asks the person now: the last reply, else the task.
fn latest_ask(it: &Value) -> &str {
    it["thread"]
        .as_array()
        .and_then(|t| t.iter().rev().find(|m| s(m, "kind") == "reply"))
        .map_or(s(it, "task"), |m| s(m, "text"))
}

/// Line breaks in `text` continue at `width` columns, so a multi-line task stays inside its column.
fn indent(text: &str, width: usize) -> String {
    text.replace('\n', &format!("\n{}", " ".repeat(width)))
}

/// A link as text: "LABEL URL", or the URL alone when it is its own label.
fn link_text(link: &Value) -> String {
    let (label, url) = (s(link, "label"), s(link, "url"));
    if label.is_empty() || label == url { url.to_string() } else { format!("{label} {url}") }
}

fn card_line(it: &Value) -> String {
    let thread = it["thread"].as_array().map(Vec::as_slice).unwrap_or_default();
    let replies = thread.iter().filter(|m| s(m, "kind") == "reply").count();
    let meta = [
        if s(it, "from").is_empty() { String::new() } else { format!("from {}", s(it, "from")) },
        when(s(it, "waiting_since")),
        if thread.is_empty() { String::new() } else { format!("reply {replies}") },
        if it["link"].is_object() { link_text(&it["link"]) } else { String::new() },
    ];
    let meta: Vec<String> = meta.into_iter().filter(|m| !m.is_empty()).collect();
    let id = s(it, "id");
    format!("    {id}  {}\n           {}", indent(latest_ask(it), 6 + id.chars().count()), meta.join(" · "))
}

fn print_item(it: &Value) {
    let project = if s(it, "project").is_empty() { "-" } else { s(it, "project") };
    let name = if s(it, "project_name").is_empty() { String::new() } else { format!(" ({})", s(it, "project_name")) };
    say!("{}  [{}]  {project}{name}", s(it, "id"), s(it, "state"));
    say!("  {}", indent(s(it, "task"), 2));
    say!("  from: {}  created {}", s(it, "from"), when(s(it, "created_at")));
    for m in it["thread"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let who = if s(m, "kind") == "reply" {
            format!("↩ {} replied", s(m, "by"))
        } else {
            format!("→ {} responded", s(m, "by"))
        };
        say!("  {who} {}: {}{}", when(s(m, "at")), indent(s(m, "text"), 4), files_note(m));
    }
    if it["link"].is_object() {
        say!("  link: {}", link_text(&it["link"]));
    }
    if it["came_back"] == true {
        say!("  back from a defer{}", if s(it, "defer_note").is_empty() { String::new() } else { format!("; the person's note: {}", s(it, "defer_note")) });
    }
    if let Some(w) = labels(&it["watchers"]).filter(|w| !w.is_empty()) {
        say!("  watchers: {w}");
    }
    match s(it, "state") {
        "sent_back" => say!(
            "  sent back {}; reply with `plate reply {} TEXT` if you need more",
            when(s(it, "closed_at")),
            s(it, "id")
        ),
        "deferred" => say!(
            "  deferred until {}{}",
            when(s(it, "deferred_until")),
            if s(it, "defer_note").is_empty() { String::new() } else { format!("; the person's note: {}", s(it, "defer_note")) }
        ),
        "queued" => say!("  queued since {}: the plate is full; it comes on by itself when there is room", when(s(it, "waiting_since"))),
        "cancelled" => {
            let reason =
                if s(it, "cancel_reason").is_empty() { String::new() } else { format!(": {}", s(it, "cancel_reason")) };
            say!("  cancelled {} by {}{reason}", when(s(it, "closed_at")), s(it, "closed_by"));
        }
        _ => {}
    }
}

fn labels(v: &Value) -> Option<String> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
}

fn print_plate(p: &Value) {
    let projects = p["projects"].as_array().map(Vec::as_slice).unwrap_or_default();
    let waiting: Vec<&Value> =
        projects.iter().filter(|w| w["cards"].as_array().is_some_and(|c| !c.is_empty())).collect();
    say!("MY PLATE  {} open card(s) in {} project(s)", p["open"], waiting.len());
    if waiting.is_empty() {
        say!("  (nothing needs you)");
    }
    for w in waiting {
        say!("\n{}  {}", s(w, "id"), s(w, "name"));
        for it in w["cards"].as_array().into_iter().flatten() {
            say!("{}", card_line(it));
        }
    }
    let queued = p["queued"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !queued.is_empty() {
        say!("\nQUEUED (the plate is full; each comes on by itself, in this order)");
        for it in queued {
            let head = format!("  {}  since {}  [{}]  ", s(it, "id"), when(s(it, "waiting_since")), s(it, "project"));
            say!("{head}{}", indent(s(it, "task"), head.chars().count()));
        }
    }
    let deferred = p["deferred"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !deferred.is_empty() {
        say!("\nDEFERRED");
        for it in deferred {
            let head = format!("  {}  until {}  [{}]  ", s(it, "id"), when(s(it, "deferred_until")), s(it, "project"));
            say!("{head}{}", indent(s(it, "task"), head.chars().count()));
        }
    }
}

/// The plate as agents read it: without what only the web UI draws (each project's activity chart).
fn without_chart(mut plate: Value) -> Value {
    for project in plate["projects"].as_array_mut().into_iter().flatten() {
        if let Some(obj) = project.as_object_mut() {
            obj.remove("activity");
        }
    }
    plate
}

fn print_project(w: &Value) {
    let n = w["open_items"].as_array().map_or(0, Vec::len);
    let open = if n > 0 { format!("  ({n} open)") } else { String::new() };
    let archived =
        if s(w, "archived_at").is_empty() { String::new() } else { format!("  (archived {})", when(s(w, "archived_at"))) };
    say!("{:<28} {}{open}{archived}", s(w, "id"), s(w, "name"));
}

fn print_project_detail(w: &Value) {
    say!("{}  {}", s(w, "id"), s(w, "name"));
    say!("  created {} by {}", when(s(w, "created_at")), s(w, "created_by"));
    if !s(w, "archived_at").is_empty() {
        say!("  archived {}; `plate project unarchive {}` brings it back", when(s(w, "archived_at")), s(w, "id"));
    }
    if let Some(watchers) = labels(&w["watchers"]).filter(|l| !l.is_empty()) {
        say!("  watchers: {watchers}");
    }
    let cards = w["cards"].as_array().map(Vec::as_slice).unwrap_or_default();
    if cards.is_empty() {
        say!("  no cards yet");
    }
    for c in cards {
        let end = match s(c, "state") {
            "sent_back" => format!("→ {}", s(c, "response")),
            "cancelled" if !s(c, "cancel_reason").is_empty() => format!("cancelled: {}", s(c, "cancel_reason")),
            other => other.replace('_', " "),
        };
        say!("  {}  {}\n          {end}", s(c, "id"), s(c, "task"));
    }
    for m in w["messages"].as_array().into_iter().flatten() {
        say!("  said by {} {}: {}", s(m, "by"), when(s(m, "at")), (s(m, "text").to_string() + &files_note(m)).trim());
    }
}

// ------------------------------------------------------------------ images

/// Where pasted images are saved for whoever reads them here (an agent opens the file): next to the database, in
/// a directory only its owner can read.
fn image_dir() -> Option<std::path::PathBuf> {
    let db = crate::store::db_path().ok()?;
    let dir = db.parent().unwrap_or(std::path::Path::new(".")).join("images");
    crate::store::private_dir(&dir).ok()?;
    Some(dir)
}

/// Save one image from the daemon (once) and return its path.
fn image_file(dir: &std::path::Path, id: &str) -> Option<String> {
    if let Some(found) = std::fs::read_dir(dir).ok()?.flatten().find(|f| f.file_name().to_string_lossy().starts_with(&format!("{id}."))) {
        return Some(found.path().display().to_string());
    }
    let resp = ureq::get(&format!("{}/api/images/{id}", base_url().ok()?)).timeout(Duration::from_secs(30)).call().ok()?;
    let ext = match resp.content_type() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return None,
    };
    let mut bytes = vec![];
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut bytes).ok()?;
    let path = dir.join(format!("{id}.{ext}"));
    std::fs::write(&path, bytes).ok()?;
    Some(path.display().to_string())
}

/// Next to every list of image ids in `v`, the local files that hold them (`image_files`).
fn with_image_files(v: &mut Value) {
    match v {
        Value::Object(map) => {
            if let Some(ids) = map.get("images").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                let files: Vec<Value> = match image_dir() {
                    Some(dir) => ids.iter().filter_map(Value::as_str).filter_map(|id| image_file(&dir, id)).map(Value::from).collect(),
                    None => vec![],
                };
                map.insert("image_files".into(), Value::from(files));
            }
            map.values_mut().for_each(with_image_files);
        }
        Value::Array(list) => list.iter_mut().for_each(with_image_files),
        _ => {}
    }
}

/// " [image: PATH, ...]" for a message with images (after `with_image_files`).
fn files_note(m: &Value) -> String {
    match labels(&m["image_files"]).filter(|f| !f.is_empty()) {
        Some(files) => format!(" [image: {files}]"),
        None => String::new(),
    }
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::Object(_) | Value::Array(_) | Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn print_event(e: &Value) {
    let d = &e["data"];
    // a send back carries the task too, but the response is what whoever asked waits for
    let keys: &[&str] = if s(e, "type") == "item.sent_back" { &[] } else { &["task", "text", "name"] };
    let summary = keys
        .iter()
        .find_map(|k| d.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string))
        .unwrap_or_else(|| {
            d.as_object()
                .map(|m| {
                    let shown = m
                        .iter()
                        .filter(|(k, _)| !(s(e, "type") == "item.sent_back" && *k == "task"))
                        .filter_map(|(k, v)| scalar(v).filter(|v| !v.is_empty()).map(|v| format!("{k}={v}")));
                    shown.collect::<Vec<_>>()
                })
                .unwrap_or_default()
                .join(", ")
        });
    let summary = (summary + &files_note(d)).trim().to_string();
    // not cut short: a response is the answer whoever asked is waiting for; its lines stay in their column
    let eid = serde_json::from_value::<model::Entity>(e["entity"].clone()).map(|x| x.id().to_string()).unwrap_or_default();
    let head = format!(
        "{:>5}  {:<16} {:<12} {:<20} {:<14} ",
        e["id"],
        when(s(e, "ts")),
        actor_text(&e["actor"]),
        s(e, "type"),
        eid
    );
    say!("{head}{}", indent(&summary, head.chars().count()));
}

// ------------------------------------------------------------------ commands

/// Print `data` as JSON or through `printer`, with the local files of any images in it.
fn out(o: Out, data: &Value, printer: impl FnOnce(&Value)) {
    let mut data = data.clone();
    with_image_files(&mut data);
    if o.json {
        println!("{}", serde_json::to_string_pretty(&data).expect("JSON"));
    } else {
        printer(&data);
    }
}

/// Who you are (`--as`, else $PLATE_ACTOR), if you said.
fn label(who: &Who) -> Option<String> {
    who.actor.clone().or_else(|| std::env::var("PLATE_ACTOR").ok()).map(|a| a.trim().to_string()).filter(|a| !a.is_empty())
}

/// Who you are, for anything that changes the plate: required.
fn agent(who: &Who) -> Result<String, ApiError> {
    model::agent_label(label(who).as_deref()).map_err(|e| usage(e.message))
}

/// `LABEL=URL`, or a bare URL (its own label). The label ends at the `=` before `http`, so URLs keep theirs.
fn parse_link(s: &str) -> Result<Value, ApiError> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(json!({"url": s}));
    }
    let at = lower.find("=http").or_else(|| s.find('=')).ok_or_else(|| usage(format!("--link must be LABEL=URL or a URL (got {s:?})")))?;
    Ok(json!({"label": s[..at].trim(), "url": s[at + 1..].trim()}))
}

/// "added …"/"replied …", and where the card is now: on the plate, or waiting in line for room.
fn placed(it: &Value, done: &str) {
    if s(it, "state") == "queued" {
        say!("{done}; the plate is full, so it waits in line and comes on by itself when there is room (item.resurfaced)");
    } else {
        say!("{done}");
    }
}

/// `plate skill`, with the database this CLI talks to.
fn skill() -> String {
    let db = crate::store::db_path().map_or_else(|_| "~/.plate/plate.db".to_string(), |p| p.display().to_string());
    SKILL.replace("`~/.plate/plate.db`", &format!("`{db}`"))
}

fn run(cmd: Option<Command>, top: Out) -> Result<(), ApiError> {
    match cmd.unwrap_or(Command::ShowPlate { out: top }) {
        Command::ShowPlate { out: o } => {
            let o = Out { json: o.json || top.json };
            out(o, &without_chart(api("GET", "/api/plate", None, None)?), print_plate)
        }
        Command::Add(a) => {
            let me = agent(&a.who)?;
            let mut body = json!({"task": a.task, "project": a.project});
            if let Some(link) = &a.link {
                body["link"] = parse_link(link)?;
            }
            if let Some(from_) = &a.from_ {
                body["from"] = json!(from_);
            }
            if !a.watch.is_empty() {
                body["watchers"] = json!(a.watch);
            }
            let res = api("POST", "/api/items", Some(body), Some(&me))?;
            out(a.out, &res["item"], |it| {
                placed(it, &format!("added {} to {}", s(it, "id"), s(it, "project")));
                say!("hear the answer: keep `plate events --follow --mine --as {me}` running in the background (see `plate skill`)");
            });
        }
        Command::Reply { id, text, who, out: o } => {
            let res = api("POST", &format!("/api/items/{id}/reply"), Some(json!({"text": text})), Some(&agent(&who)?))?;
            out(o, &res["item"], |it| placed(it, &format!("replied to {}; it is back for the person", s(it, "id"))));
        }
        Command::Cancel { id, reason, not_mine, who, out: o } => {
            let mut body = match reason.filter(|r| !r.is_empty()) {
                Some(reason) => json!({"reason": reason}),
                None => json!({}),
            };
            if not_mine {
                body["not_mine"] = json!(true);
            }
            let res = api("POST", &format!("/api/items/{id}/cancel"), Some(body), Some(&agent(&who)?))?;
            out(o, &res["item"], |it| say!("cancelled {}", s(it, "id")));
        }
        Command::Edit { id, task, project, from_, link, who, out: o } => {
            let me = agent(&who)?;
            let mut body = Map::new();
            if let Some(task) = task {
                body.insert("task".into(), json!(task));
            }
            if let Some(project) = project {
                body.insert("project".into(), json!(project));
            }
            if let Some(from_) = from_ {
                body.insert("from".into(), if from_.is_empty() { Value::Null } else { json!(from_) });
            }
            if let Some(link) = link {
                body.insert("link".into(), if link.is_empty() { Value::Null } else { parse_link(&link)? });
            }
            if body.is_empty() {
                return Err(usage("nothing to change; see `plate help edit`"));
            }
            let res = api("PATCH", &format!("/api/items/{id}"), Some(Value::Object(body)), Some(&me))?;
            out(o, &res["item"], |it| say!("updated {}", s(it, "id")));
        }
        Command::Show { id, out: o } => out(o, &api("GET", &format!("/api/items/{id}"), None, None)?, print_item),
        Command::Project { action: None } => project(ProjectCommand::List { archived: false, out: top })?,
        Command::Project { action: Some(action) } => project(action)?,
        Command::Watch(w) => watch(w, true)?,
        Command::Unwatch(w) => watch(w, false)?,
        Command::Events { since, limit, follow, mine, who, out: o } => {
            let me = if mine { Some(agent(&who)?) } else { None };
            let print = |e: &Value| {
                if let Some(me) = &me {
                    let watched = e["watchers"].as_array().is_some_and(|w| w.iter().any(|l| l == me.as_str()));
                    let actor = &e["actor"];
                    if !watched || (actor["type"].as_str() == Some("agent") && actor["label"].as_str() == Some(me.as_str())) {
                        return;
                    }
                }
                let mut e = e.clone();
                with_image_files(&mut e);
                if o.json {
                    println!("{e}");
                } else {
                    print_event(&e);
                }
                let _ = std::io::stdout().flush();
            };
            if follow {
                // server-sent events; each carries what changed (a send back carries the response)
                stream(since, label(&who).as_deref(), print)?;
            } else {
                let (since, limit) = (since.unwrap_or(0), limit.unwrap_or(200));
                let res = api("GET", &format!("/api/events?since={since}&limit={limit}"), None, None)?;
                res["events"].as_array().into_iter().flatten().for_each(print);
            }
        }
        Command::Skill => print!("{}", skill()),
        Command::Start => start()?,
        Command::Stop => stop()?,
        Command::Serve { port: p } => {
            // a mistake in the settings is a usage mistake, as for every other command
            let p = match p {
                Some(p) => p,
                None => port()?,
            };
            crate::store::db_path().map_err(usage)?;
            crate::server::serve(Some(p)).map_err(|e| ApiError::new(1, e))?
        }
    }
    Ok(())
}

/// Whether a daemon answers on PLATE_PORT (whichever database it serves).
fn running() -> Result<bool, ApiError> {
    match raw_api("GET", "/api/config", None, None) {
        Ok(_) => Ok(true),
        Err(e) if e.status == UNREACHABLE => Ok(false),
        Err(e) => Err(e),
    }
}

/// `plate serve`, detached from this shell, logging next to the database; returns once it answers. It agrees with
/// the client and `stop` on what runs where: one daemon per database, found by its lock file (pid and port).
fn start() -> Result<(), ApiError> {
    let (url, port) = (base_url()?, port()?);
    let db = crate::store::db_path().map_err(usage)?;
    if running()? {
        check_db()?; // with PLATE_DB set, the daemon on this port must serve it
        say!("Plate is already running at {url}");
        return Ok(());
    }
    if let Some((pid, other)) = crate::server::running_on(&db) {
        return Err(usage(format!(
            "Plate already runs on {} at port {other} (pid {pid}), not {port}: set PLATE_PORT={other}",
            db.display()
        )));
    }
    let dir = db.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
    crate::store::private_dir(&dir).map_err(|e| ApiError::new(1, e))?;
    let log_path = dir.join("daemon.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| ApiError::new(1, format!("cannot open {}: {e}", log_path.display())))?;
    let exe = std::env::current_exe().map_err(|e| ApiError::new(1, e.to_string()))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["serve", "--port", &port.to_string()])
        .env("PLATE_DB", &db)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|e| ApiError::new(1, e.to_string()))?)
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0); // not stopped by Ctrl-C in, or the closing of, this shell
    }
    let mut child = cmd.spawn().map_err(|e| ApiError::new(1, format!("cannot start the daemon: {e}")))?;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok(Some(status)) = child.try_wait() {
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            let last = log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").to_string();
            return Err(ApiError::new(1, format!("the daemon exited ({status}): {last}")));
        }
        if running()? {
            say!("Plate is running at {url} (log: {})", log_path.display());
            return Ok(());
        }
    }
    Err(ApiError::new(1, format!("the daemon started but doesn't answer at {url}; see {}", log_path.display())))
}

/// Stop the daemon that holds this database (SIGTERM, so it finishes cleanly), on whichever port it runs.
fn stop() -> Result<(), ApiError> {
    let db = crate::store::db_path().map_err(usage)?;
    let Some((pid, port)) = crate::server::running_on(&db) else {
        say!("Plate isn't running on {}", db.display());
        return Ok(());
    };
    let status = std::process::Command::new("kill")
        .arg(pid.to_string())
        .status()
        .map_err(|e| ApiError::new(1, format!("cannot stop pid {pid}: {e}")))?;
    if !status.success() {
        return Err(ApiError::new(1, format!("cannot stop pid {pid}")));
    }
    for _ in 0..100 {
        if crate::server::running_on(&db).is_none() {
            say!("stopped Plate (pid {pid}, port {port})");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(ApiError::new(1, format!("Plate (pid {pid}) is still running")))
}

fn project(action: ProjectCommand) -> Result<(), ApiError> {
    match action {
        ProjectCommand::Add { id, name, watch, who, out: o } => {
            let mut body = json!({"id": id, "name": name});
            if !watch.is_empty() {
                body["watchers"] = json!(watch);
            }
            let res = api("POST", "/api/projects", Some(body), Some(&agent(&who)?))?;
            out(o, &res["project"], |w| say!("added project {}", s(w, "id")));
        }
        ProjectCommand::Rename { id, name, who, out: o } => {
            let res = api("PATCH", &format!("/api/projects/{id}"), Some(json!({"name": name})), Some(&agent(&who)?))?;
            out(o, &res["project"], |w| say!("{} is now named {:?}", s(w, "id"), s(w, "name")));
        }
        ProjectCommand::List { archived, out: o } => {
            let projects = api("GET", &format!("/api/projects?archived={}", u8::from(archived)), None, None)?["projects"].clone();
            out(o, &projects, |list| {
                let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
                if list.is_empty() {
                    say!("{}", if archived { "(no archived projects)" } else { "(no projects)" });
                }
                list.iter().for_each(print_project);
            });
        }
        ProjectCommand::Archive { id, who, out: o } => {
            let res = api("POST", &format!("/api/projects/{id}/archive"), Some(json!({})), Some(&agent(&who)?))?;
            out(o, &res["project"], |w| {
                say!("archived {}; nothing is deleted: `plate project show {}` has its cards", s(w, "id"), s(w, "id"))
            });
        }
        ProjectCommand::Unarchive { id, who, out: o } => {
            let res = api("POST", &format!("/api/projects/{id}/unarchive"), Some(json!({})), Some(&agent(&who)?))?;
            out(o, &res["project"], |w| say!("{} is back", s(w, "id")));
        }
        ProjectCommand::Show { id, out: o } => out(o, &api("GET", &format!("/api/projects/{id}"), None, None)?, print_project_detail),
    }
    Ok(())
}

/// Resolve an id to (api path, current entity): cards first, then projects.
fn watch_target(w: &WatchArgs) -> Result<(String, Value), ApiError> {
    if !w.project {
        let path = format!("/api/items/{}", w.id);
        match api("GET", &path, None, None) {
            Ok(item) => return Ok((path, item)),
            Err(e) if e.status != 404 => return Err(e),
            Err(_) => {}
        }
    }
    let path = format!("/api/projects/{}", w.id);
    match api("GET", &path, None, None) {
        Ok(project) => Ok((path, project)),
        Err(e) if e.status == 404 => Err(ApiError::new(404, format!("no card or project '{}'", w.id))),
        Err(e) => Err(e),
    }
}

fn watch(w: WatchArgs, add: bool) -> Result<(), ApiError> {
    let me = agent(&w.who)?;
    let (path, entity) = watch_target(&w)?;
    let current: Vec<String> = entity["watchers"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let new: Vec<String> = if add {
        let mut new = current.clone();
        new.extend(w.label.iter().filter(|l| !current.contains(l)).cloned());
        new
    } else {
        current.into_iter().filter(|l| !w.label.contains(l)).collect()
    };
    let res = api("PATCH", &path, Some(json!({"watchers": new})), Some(&me))?;
    let entity = if res["item"].is_object() { &res["item"] } else { &res["project"] };
    out(w.out, entity, |e| {
        let watchers = labels(&e["watchers"]).filter(|l| !l.is_empty()).unwrap_or_else(|| "(none)".into());
        say!("{} watchers: {watchers}", s(e, "id"));
    });
    Ok(())
}

pub fn main() -> i32 {
    let cli = Cli::parse();
    match run(cli.command, cli.out) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("plate: {}", clean(&e.message));
            e.exit_code()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(model::agent_label(Some("@person")).is_err());
        assert!(model::agent_label(Some("")).is_err());
        assert_eq!(model::agent_label(Some(" ci ")).ok().unwrap(), "ci");
    }
}
