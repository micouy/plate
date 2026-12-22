//! The Plate daemon: a loopback-only JSON API plus the web UI, which is embedded in release builds and read from
//! `web/` in debug builds (so the UI hot-reloads while you work on it).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::DefaultBodyLimit;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use axum::Router;
use rust_embed::RustEmbed;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::model::{self, PlateError};
use crate::store::{db_path, Store, IMAGE_MAX_BYTES};

pub const DEFAULT_PORT: u16 = 4340;
const MAX_BODY: usize = 256 * 1024;

#[derive(RustEmbed)]
#[folder = "web/"]
struct Web;

/// Published path, file name, content type.
const STATIC: &[(&str, &str, &str)] = &[
    ("/", "index.html", "text/html; charset=utf-8"),
    ("/index.html", "index.html", "text/html; charset=utf-8"),
    ("/app.js", "app.js", "text/javascript; charset=utf-8"),
    ("/alerts.js", "alerts.js", "text/javascript; charset=utf-8"),
    ("/hot.js", "hot.js", "text/javascript; charset=utf-8"),
    ("/markdown.js", "markdown.js", "text/javascript; charset=utf-8"),
    ("/icons.js", "icons.js", "text/javascript; charset=utf-8"),
    ("/dom.js", "dom.js", "text/javascript; charset=utf-8"),
    ("/state.js", "state.js", "text/javascript; charset=utf-8"),
    ("/markup.js", "markup.js", "text/javascript; charset=utf-8"),
    ("/keys.js", "keys.js", "text/javascript; charset=utf-8"),
    ("/defer.js", "defer.js", "text/javascript; charset=utf-8"),
    ("/say.js", "say.js", "text/javascript; charset=utf-8"),
    ("/images.js", "images.js", "text/javascript; charset=utf-8"),
    ("/lock.js", "lock.js", "text/javascript; charset=utf-8"),
    ("/styles.css", "styles.css", "text/css; charset=utf-8"),
    ("/favicon.svg", "favicon.svg", "image/svg+xml"),
    ("/rim-dark.svg", "rim-dark.svg", "image/svg+xml"),
    ("/rim-light.svg", "rim-light.svg", "image/svg+xml"),
    ("/plate.svg", "plate.svg", "image/svg+xml"),
];

pub struct App {
    pub store: Arc<Store>,
    /// The port actually listened on: the Host and Origin guard accepts only it.
    pub port: u16,
    pub chat_url: Option<String>,
    pub quiet: bool,
    /// Time between ': ping' comments on /api/stream.
    pub ping_every: Duration,
    /// How long GET /api/ui waits for a change before answering anyway.
    pub ui_wait: Duration,
    /// Extra Host/Origin names accepted besides loopback (from `$PLATE_ALLOWED_HOSTS`).
    pub allowed_hosts: Vec<String>,
}

impl App {
    pub fn new(store: Arc<Store>, port: u16) -> App {
        App {
            store,
            port,
            chat_url: None,
            quiet: false,
            ping_every: Duration::from_secs(15),
            ui_wait: Duration::from_secs(25),
            allowed_hosts: Vec::new(),
        }
    }
}

pub fn router(app: Arc<App>) -> Router {
    // room for a pasted screenshot; JSON bodies keep their own, smaller limit (MAX_BODY)
    Router::new().fallback(handle).layer(DefaultBodyLimit::max(IMAGE_MAX_BYTES + 1024)).with_state(app)
}

/// The daemon's port: `$PLATE_PORT`, else 4340. A set but invalid `PLATE_PORT` is a mistake, not the default.
pub fn port() -> std::result::Result<u16, String> {
    match std::env::var("PLATE_PORT") {
        Err(_) => Ok(DEFAULT_PORT),
        Ok(p) => p.trim().parse::<u16>().ok().filter(|&p| p > 0).ok_or_else(|| format!("PLATE_PORT must be a port number (got {p:?})")),
    }
}

/// The file a running daemon holds locked (and writes its pid to), next to the database.
pub fn lock_path(db: &std::path::Path) -> std::path::PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(".lock");
    name.into()
}

/// The daemon running on `db`, if any: its pid and port (from its lock file, "PID PORT").
pub fn running_on(db: &std::path::Path) -> Option<(u32, u16)> {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(lock_path(db)).ok()?;
    if file.try_lock().is_ok() {
        return None; // nobody holds it (dropping the file unlocks it)
    }
    let text = std::fs::read_to_string(lock_path(db)).ok()?;
    let mut parts = text.split_whitespace();
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// Lock the database for this daemon: one daemon per database, or two would write the same log unaware of each other.
fn lock(db: &std::path::Path, port: u16) -> std::result::Result<std::fs::File, String> {
    use std::io::Write;
    let path = lock_path(db);
    if let Some(dir) = db.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    if file.try_lock().is_err() {
        let held = std::fs::read_to_string(&path).unwrap_or_default();
        let mut held = held.split_whitespace();
        let (pid, port) = (held.next().unwrap_or("?"), held.next().unwrap_or("?"));
        return Err(format!(
            "Plate already runs on {} (pid {pid}, port {port}); use PLATE_PORT={port}, or stop it with `plate stop`",
            db.display()
        ));
    }
    file.set_len(0).and_then(|()| write!(file, "{} {port}", std::process::id())).map_err(|e| e.to_string())?;
    Ok(file)
}

/// Run the daemon in the foreground until Ctrl-C or SIGTERM.
pub fn serve(port: Option<u16>) -> std::result::Result<(), String> {
    let port = match port {
        Some(p) => p,
        None => self::port()?,
    };
    let db = db_path()?;
    let _lock = lock(&db, port)?; // held until the daemon exits
    // `$PLATE_BIND`, else loopback: bind another interface (e.g. 0.0.0.0) to serve a tailnet.
    let bind = std::env::var("PLATE_BIND").ok().map(|b| b.trim().to_string()).filter(|b| !b.is_empty()).unwrap_or_else(|| "127.0.0.1".to_string());
    // `$PLATE_ALLOWED_HOSTS`, comma-separated: extra Host/Origin names accepted besides loopback.
    let allowed_hosts: Vec<String> = std::env::var("PLATE_ALLOWED_HOSTS")
        .ok()
        .map(|s| s.split(',').map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect())
        .unwrap_or_default();
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind((bind.as_str(), port))
            .await
            .map_err(|e| format!("cannot listen on {bind}:{port}: {e}"))?;
        let store = Arc::new(Store::open(Some(db))?);
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let mut app = App::new(store.clone(), addr.port());
        app.chat_url = std::env::var("PLATE_CHAT_URL").ok().filter(|u| !u.is_empty());
        app.allowed_hosts = allowed_hosts;
        eprintln!("plated listening on http://{addr}/ (db {})", store.path.display());
        let beating = store.clone();
        tokio::spawn(async move {
            let mut beats = tokio::time::interval(crate::presence::BEAT);
            loop {
                beats.tick().await;
                beating.beat();
                beating.resurface_due(); // deferred cards come back on time, also with no page open
            }
        });
        // on Ctrl-C or SIGTERM: end the streams and let requests in flight finish, but don't wait more than a moment
        // for a page's open connections (it keeps reusing them), so `plate stop` always stops it
        let (stop, mut stopping) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            stopped().await;
            store.close();
            let _ = stop.send(true);
        });
        let mut graceful = stopping.clone();
        let server = axum::serve(listener, router(Arc::new(app)))
            .with_graceful_shutdown(async move {
                let _ = graceful.wait_for(|s| *s).await;
            });
        tokio::select! {
            served = server => served.map_err(|e| e.to_string()),
            _ = async {
                let _ = stopping.wait_for(|s| *s).await;
                tokio::time::sleep(Duration::from_secs(2)).await;
            } => Ok(()),
        }
    })
}

/// Ctrl-C, or SIGTERM (`plate stop`).
async fn stopped() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("a SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

// ------------------------------------------------------------------ responses

fn base(status: u16, ctype: &str, body: Body) -> Response {
    let mut r = Response::new(body);
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(ctype).expect("a valid content type"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // no other site may frame the page (and click on it)
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("frame-ancestors 'none'"));
    r
}

fn send(status: u16, payload: &Value) -> Response {
    base(status, "application/json; charset=utf-8", Body::from(format!("{payload}\n")))
}

fn error(status: u16, msg: &str, details: &Map<String, Value>) -> Response {
    let mut body = Map::new();
    body.insert("error".into(), json!(msg));
    body.extend(details.clone());
    send(status, &Value::Object(body))
}

fn plate_error(e: &PlateError) -> Response {
    error(e.status(), &e.message, &e.details)
}

// ------------------------------------------------------------------ guards and parsing

fn loopback_ok(headers: &HeaderMap, port: u16, allowed_hosts: &[String]) -> bool {
    let mut names: Vec<String> = ["127.0.0.1", "localhost", "[::1]"].iter().map(|n| n.to_string()).collect();
    names.extend(allowed_hosts.iter().cloned());
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("").to_lowercase();
    if !names.iter().any(|n| host == *n || host == format!("{n}:{port}")) {
        return false;
    }
    match headers.get(header::ORIGIN) {
        None => true,
        Some(origin) => {
            let origin = origin.to_str().unwrap_or("").to_lowercase();
            names.iter().any(|n| origin == format!("http://{n}:{port}"))
        }
    }
}

fn body_json(headers: &HeaderMap, body: &Bytes) -> Result<Value, PlateError> {
    let length: usize =
        headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    if length > MAX_BODY || body.len() > MAX_BODY {
        return Err(PlateError::invalid("request body too large"));
    }
    if body.is_empty() {
        return Ok(json!({}));
    }
    let ctype = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if ctype.split(';').next().unwrap_or("").trim().to_lowercase() != "application/json" {
        return Err(PlateError::invalid("Content-Type must be application/json"));
    }
    serde_json::from_slice(body).map_err(|e| PlateError::invalid(format!("invalid JSON: {e}")))
}

/// The agent making the request: X-Plate-Actor, percent-encoded UTF-8 (so any label fits in a header).
fn actor(headers: &HeaderMap) -> Result<String, PlateError> {
    let raw = headers.get("X-Plate-Actor").map(|v| v.to_str().map_err(|_| PlateError::invalid("X-Plate-Actor must be percent-encoded UTF-8")));
    let label = raw.transpose()?.map(percent_decode).transpose()?;
    model::agent_label(label.as_deref())
}

/// What the person does (send back, defer, messages, images) is recorded as `@person`: only the web UI does it.
/// An agent's request says who it is, so one here is a mistake (nothing stops a process that leaves it out).
fn the_person(headers: &HeaderMap) -> Result<(), PlateError> {
    if headers.contains_key("X-Plate-Actor") {
        return Err(PlateError::invalid(
            "this is the person's to do, in the web UI: agents don't send back, defer or message a project",
        ));
    }
    Ok(())
}

/// `%XX` escapes as UTF-8 (and `+` as a space, as in a query string).
fn percent_decode(text: &str) -> Result<String, PlateError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match bytes[i] {
            b'%' if i + 2 < bytes.len() && hex(bytes[i + 1]).is_some() && hex(bytes[i + 2]).is_some() => {
                out.push((hex(bytes[i + 1]).expect("hex") * 16 + hex(bytes[i + 2]).expect("hex")) as u8);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| PlateError::invalid("percent-encoded text must be UTF-8"))
}

fn query(uri: &Uri) -> Result<BTreeMap<String, String>, PlateError> {
    let mut out = BTreeMap::new();
    for pair in uri.query().unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let (k, v) = (percent_decode(k)?, percent_decode(v)?);
        out.entry(k).or_insert(v);
    }
    Ok(out)
}

fn int(q: &BTreeMap<String, String>, name: &str, lo: i64, hi: i64) -> Result<Option<i64>, PlateError> {
    match q.get(name).map(String::as_str) {
        None | Some("") => Ok(None),
        Some(raw) => raw
            .parse::<i64>()
            .map(|v| Some(v.clamp(lo, hi)))
            .map_err(|_| PlateError::invalid(format!("{name} must be an integer"))),
    }
}

// ------------------------------------------------------------------ routes

enum Route<'a> {
    Config,
    Plate,
    Ui,
    ItemCreate,
    ItemGet(&'a str),
    ItemPatch(&'a str),
    ItemSendBack(&'a str),
    ItemReply(&'a str),
    ItemCancel(&'a str),
    ItemDefer(&'a str),
    ReadDefer,
    ProjectList,
    ProjectCreate,
    ProjectGet(&'a str),
    ProjectPatch(&'a str),
    ProjectArchive(&'a str),
    ProjectUnarchive(&'a str),
    ProjectMessage(&'a str),
    Events,
    ImageUpload,
    ImageGet(&'a str),
}

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The routes at `path`, by method.
fn routes(path: &str) -> Vec<(Method, Route<'_>)> {
    let parts: Vec<&str> = path.trim_start_matches("/api/").split('/').collect();
    match parts.as_slice() {
        ["config"] => vec![(Method::GET, Route::Config)],
        ["plate"] => vec![(Method::GET, Route::Plate)],
        ["ui"] => vec![(Method::GET, Route::Ui)],
        ["events"] => vec![(Method::GET, Route::Events)],
        ["items"] => vec![(Method::POST, Route::ItemCreate)],
        ["items", id] if is_id(id) => vec![(Method::GET, Route::ItemGet(id)), (Method::PATCH, Route::ItemPatch(id))],
        ["items", id, "send-back"] if is_id(id) => vec![(Method::POST, Route::ItemSendBack(id))],
        ["items", id, "reply"] if is_id(id) => vec![(Method::POST, Route::ItemReply(id))],
        ["items", id, "cancel"] if is_id(id) => vec![(Method::POST, Route::ItemCancel(id))],
        ["items", id, "defer"] if is_id(id) => vec![(Method::POST, Route::ItemDefer(id))],
        ["defer-command"] => vec![(Method::POST, Route::ReadDefer)],
        ["projects"] => vec![(Method::GET, Route::ProjectList), (Method::POST, Route::ProjectCreate)],
        ["projects", id] if is_id(id) => {
            vec![(Method::GET, Route::ProjectGet(id)), (Method::PATCH, Route::ProjectPatch(id))]
        }
        ["projects", id, "archive"] if is_id(id) => vec![(Method::POST, Route::ProjectArchive(id))],
        ["projects", id, "unarchive"] if is_id(id) => vec![(Method::POST, Route::ProjectUnarchive(id))],
        ["images"] => vec![(Method::POST, Route::ImageUpload)],
        ["images", id] if is_id(id) => vec![(Method::GET, Route::ImageGet(id))],
        ["projects", id, "messages"] if is_id(id) => vec![(Method::POST, Route::ProjectMessage(id))],
        _ => vec![],
    }
}

async fn handle(State(app): State<Arc<App>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let path = uri.path().to_string();
    let response = dispatch(&app, method.clone(), &uri, &headers, &body).await;
    if !app.quiet {
        eprintln!("{} {} {}", method, path, response.status().as_u16());
    }
    response
}

async fn dispatch(app: &App, method: Method, uri: &Uri, headers: &HeaderMap, body: &Bytes) -> Response {
    let none = Map::new();
    if method == Method::PUT {
        return error(405, "method not allowed", &none);
    }
    if method == Method::DELETE {
        return error(405, "method not allowed (the log is append-only; send back, cancel or archive instead)", &none);
    }
    if !loopback_ok(headers, app.port, &app.allowed_hosts) {
        return error(403, "only loopback Host/Origin allowed", &none);
    }
    let method = if method == Method::HEAD { Method::GET } else { method };
    let path = uri.path();
    if !path.starts_with("/api/") {
        let file = STATIC.iter().find(|(p, _, _)| *p == path);
        return match (method == Method::GET, file) {
            (true, Some((_, name, ctype))) => match Web::get(name) {
                Some(f) => base(200, ctype, Body::from(f.data.into_owned())),
                None => error(404, "not found", &none),
            },
            _ => error(404, "not found", &none),
        };
    }
    let q = match query(uri) {
        Ok(q) => q,
        Err(e) => return plate_error(&e),
    };
    if path == "/api/stream" {
        if method != Method::GET {
            return error(405, &format!("{method} not allowed on {path}"), &none);
        }
        return stream(app, headers, &q).unwrap_or_else(|e| plate_error(&e));
    }
    let candidates = routes(path);
    if candidates.is_empty() {
        return error(404, &format!("no route {path}"), &none);
    }
    let Some((_, route)) = candidates.into_iter().find(|(m, _)| *m == method) else {
        return error(405, &format!("{method} not allowed on {path}"), &none);
    };
    if let Route::ImageGet(id) = route {
        return match app.store.image(id) {
            Ok((mime, bytes)) => {
                let mut r = base(200, &mime, Body::from(bytes));
                // an image never changes under its id
                r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
                r
            }
            Err(e) => plate_error(&e),
        };
    }
    match run(app, route, headers, body, &q).await {
        Ok((status, payload)) => send(status, &payload),
        Err(e) => plate_error(&e),
    }
}

async fn run(
    app: &App,
    route: Route<'_>,
    headers: &HeaderMap,
    body: &Bytes,
    q: &BTreeMap<String, String>,
) -> Result<(u16, Value), PlateError> {
    let store = &app.store;
    let ok = |v: Value| Ok((200, v));
    match route {
        Route::Config => ok(json!({"chat_url": app.chat_url, "db": store.path.display().to_string(), "defer": crate::when::vocabulary()})),
        Route::Plate => ok(store.plate()),
        Route::Ui => ok(ui_changed(q.get("since").map(String::as_str).unwrap_or(""), app.ui_wait).await),
        Route::ItemCreate => Ok((201, store.create_item(&body_json(headers, body)?, &actor(headers)?)?)),
        Route::ItemGet(id) => ok(store.get_item(id)?),
        Route::ItemPatch(id) => ok(store.patch_item(id, &body_json(headers, body)?, &actor(headers)?)?),
        Route::ItemSendBack(id) => {
            the_person(headers)?;
            ok(store.send_back_item(id, &body_json(headers, body)?)?)
        }
        Route::ItemReply(id) => ok(store.reply_item(id, &body_json(headers, body)?, &actor(headers)?)?),
        Route::ItemCancel(id) => ok(store.cancel_item(id, &body_json(headers, body)?, &actor(headers)?)?),
        Route::ItemDefer(id) => {
            the_person(headers)?;
            ok(store.defer_item(id, &body_json(headers, body)?)?)
        }
        Route::ReadDefer => ok(store.read_defer(&body_json(headers, body)?)?),
        Route::ProjectList => ok(json!({"projects": store.list_projects(q.get("archived").is_some_and(|v| v != "0"))})),
        Route::ProjectCreate => Ok((201, store.create_project(&body_json(headers, body)?, &actor(headers)?)?)),
        Route::ProjectGet(id) => ok(store.get_project(id)?),
        Route::ProjectPatch(id) => ok(store.patch_project(id, &body_json(headers, body)?, &actor(headers)?)?),
        Route::ProjectArchive(id) => ok(store.archive_project(id, &actor(headers)?)?),
        Route::ProjectUnarchive(id) => ok(store.unarchive_project(id, &actor(headers)?)?),
        Route::ImageUpload => {
            the_person(headers)?;
            Ok((201, store.add_image(body)?))
        }
        Route::ImageGet(_) => unreachable!("served above"),
        Route::ProjectMessage(id) => {
            the_person(headers)?;
            Ok((201, store.message_project(id, &body_json(headers, body)?)?))
        }
        Route::Events => {
            // the newest `limit` after `since`, oldest first
            let since = int(q, "since", 0, 1_000_000_000_000)?.unwrap_or(0);
            let limit = int(q, "limit", 1, 1000)?.unwrap_or(200);
            ok(store.events(since, limit as usize))
        }
    }
}

// ------------------------------------------------------------------ hot reload

/// A hash of each web UI file and of all of them together; an open page hot-swaps or reloads on a change.
pub fn ui_files() -> Value {
    let mut files = BTreeMap::new();
    for (_, name, _) in STATIC {
        let data = Web::get(name).map(|f| f.data.into_owned()).unwrap_or_default();
        files.insert(name.to_string(), short_hash(&data));
    }
    let all = short_hash(serde_json::to_string(&files).expect("names and hashes").as_bytes());
    json!({"ui": all, "files": files})
}

fn short_hash(data: &[u8]) -> String {
    Sha256::digest(data).iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// GET /api/ui?since=HASH: the UI files' hashes, as soon as they differ from HASH (else after `wait`).
async fn ui_changed(since: &str, wait: Duration) -> Value {
    let deadline = Instant::now() + wait;
    loop {
        let current = ui_files();
        if current["ui"] != since || Instant::now() >= deadline {
            return current;
        }
        tokio::time::sleep(Duration::from_millis(300).min(wait)).await;
    }
}

// ------------------------------------------------------------------ server-sent events

/// GET /api/stream?since=N&as=LABEL (or Last-Event-ID): replay events with id > N, then push new ones.
///
/// With `as`, the label counts as listening while the stream is open, and the daemon remembers the last event
/// the label was sent: without `since`, the stream resumes there (see `Store::resume`). Without `as` (the web
/// UI), it also says `event: presence` whenever who listens changes. With `page` (the web UI), the person counts
/// as present while the stream is open (see presence.rs).
fn stream(app: &App, headers: &HeaderMap, q: &BTreeMap<String, String>) -> Result<Response, PlateError> {
    let last = headers.get("Last-Event-ID").and_then(|v| v.to_str().ok()).unwrap_or("").trim();
    let since = if last.is_empty() {
        int(q, "since", 0, 1_000_000_000_000)?
    } else {
        Some(last.parse::<i64>().map_err(|_| PlateError::invalid("Last-Event-ID must be an integer event id"))?)
    };
    let actor = q.get("as").map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
    let store = app.store.clone();
    let ping_every = app.ping_every;
    let (mut pos, mut backlog) = match (since, &actor) {
        (None, Some(a)) => store.resume(a),
        _ => (store.stream_position(since), vec![]),
    };
    let mut published = store.subscribe();
    let mut presence = store.subscribe_presence();
    let listening = actor.as_ref().map(|a| store.listen(a));
    let page = q.contains_key("page").then(|| store.page_open());
    let events = async_stream::stream! {
        let _listening = listening; // dropped with the stream: the label stops listening
        let _page = page; // dropped with the stream: the page closed
        let mut next_ping = tokio::time::Instant::now() + ping_every;
        let mut say_presence = false;
        loop {
            published.borrow_and_update();
            presence.borrow_and_update();
            let (envs, next, closed) = store.envelopes_from(pos);
            if closed {
                break;
            }
            pos = next;
            let envs: Vec<Value> = std::mem::take(&mut backlog).into_iter().chain(envs).collect();
            let mut chunk = String::new();
            for e in &envs {
                chunk.push_str(&format!("id: {}\nevent: plate\ndata: {e}\n\n", e["id"]));
            }
            if say_presence && actor.is_none() {
                chunk.push_str("event: presence\ndata: {}\n\n");
            }
            say_presence = false;
            if tokio::time::Instant::now() >= next_ping {
                chunk.push_str(": ping\n\n");
                next_ping = tokio::time::Instant::now() + ping_every;
            }
            if !chunk.is_empty() {
                yield Ok::<Bytes, std::io::Error>(Bytes::from(chunk));
                if let (Some(a), Some(last)) = (&actor, envs.iter().filter_map(|e| e["id"].as_i64()).max()) {
                    store.delivered(a, last);
                }
                continue;
            }
            tokio::select! {
                changed = published.changed() => if changed.is_err() { break },
                changed = presence.changed() => if changed.is_err() { break } else { say_presence = true },
                _ = tokio::time::sleep_until(next_ping) => {}
            }
        }
    };
    Ok(base(200, "text/event-stream; charset=utf-8", Body::from_stream(events)))
}
