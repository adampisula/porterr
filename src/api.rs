//! The web app and the API behind it.

use crate::auth::{self, Admin, User};
use crate::conn::{self, Input, Kind, Open, Query as Search, Settings, Source};
use crate::db::{self, Conn, Item};
use crate::media::{self, Media, Meta, Work};
use crate::torrent::{self, Torrent};
use anyhow::{Context, Result};
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, Semaphore, broadcast};
use tokio_stream::wrappers::BroadcastStream;
use tower_http::set_header::SetResponseHeaderLayer;

pub struct App {
    pub db: db::Db,
    pub http: reqwest::Client,
    pub public_url: Option<String>,
    /// Porterr's own folder.
    pub data: std::path::PathBuf,
    pub shelf: crate::shelf::Shelf,
    pub assist: crate::assist::Assist,
    pub open: Mutex<HashMap<i64, Open>>,
    /// Items being worked on.
    pub running: Mutex<HashSet<i64>>,
    /// Deliveries that may overwrite, once.
    pub replace: Mutex<HashSet<i64>>,
    /// How many items are copied at a time.
    pub slots: Semaphore,
    pub wake: Notify,
    pub login_failures: Mutex<Vec<i64>>,
    shares: Mutex<Vec<(String, i64, Vec<Given>)>>,
    events: broadcast::Sender<()>,
}

impl App {
    pub fn new(db: db::Db, http: reqwest::Client, public_url: Option<String>, data: std::path::PathBuf) -> Arc<App> {
        Arc::new(App { db, http, public_url, data, shelf: Default::default(), assist: Default::default(), open: Mutex::default(), running: Mutex::default(), replace: Mutex::default(), slots: Semaphore::new(2), wake: Notify::new(), login_failures: Mutex::default(), shares: Mutex::default(), events: broadcast::channel(32).0 })
    }
    /// Tells open browsers to fetch again.
    pub fn changed(&self) {
        let _ = self.events.send(());
    }
    fn is_running(&self, item: i64) -> bool {
        self.running.lock().unwrap().contains(&item)
    }
}

// ---- errors ----

pub type Api<T> = Result<T, Error>;
pub struct Error(StatusCode, String);
impl Error {
    pub fn new(code: StatusCode, text: impl Into<String>) -> Self {
        Error(code, text.into())
    }
    pub fn bad(text: impl Into<String>) -> Self {
        Error(StatusCode::BAD_REQUEST, text.into())
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}
impl From<anyhow::Error> for Error {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!("{e:#}");
        Error(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong in Porterr. Its log says more.".into())
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        anyhow::Error::from(e).into()
    }
}
/// For failures whose text is meant for the user.
fn say(e: anyhow::Error) -> Error {
    Error::bad(format!("{e:#}"))
}
fn missing() -> Error {
    Error(StatusCode::NOT_FOUND, "This is no longer here.".into())
}
fn busy() -> Error {
    Error(StatusCode::CONFLICT, "Porterr is working on this right now. Try again in a moment.".into())
}

pub fn router(app: Arc<App>) -> Router {
    let csp = "default-src 'self'; img-src 'self' https: data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";
    Router::new()
        .route("/api/me", get(auth::me))
        .route("/api/setup", post(auth::setup))
        .route("/api/login", post(auth::login))
        .route("/api/logout", post(auth::logout))
        .route("/api/password", post(auth::change_password))
        .route("/api/users", get(auth::users).post(auth::add_user))
        .route("/api/users/{id}", put(auth::edit_user).delete(auth::delete_user))
        .route("/api/tokens", get(auth::tokens).post(auth::add_token))
        .route("/api/tokens/{id}", delete(auth::delete_token))
        .route("/api/events", get(events))
        .route("/api/state", get(state))
        .route("/api/history", get(history))
        .route("/api/inspect", post(inspect))
        .route("/api/shares/{id}", get(share))
        .route("/api/items", post(add))
        .route("/api/items/{id}", get(item).delete(remove))
        .route("/api/items/{id}/retry", post(retry))
        .route("/api/items/{id}/preset", put(preset))
        .route("/api/items/{id}/deliveries", post(deliver_also))
        .route("/api/works/{id}", put(decide))
        .route("/api/deliveries/{id}/homes/{work}", get(homes).put(choose))
        .route("/api/folders", get(folders))
        .route("/api/works/{id}/preview", post(preview))
        .route("/api/shelf", get(shelf))
        .route("/api/covers/{name}", get(cover))
        .route("/api/shelf/{id}", get(shelved))
        .route("/api/shelf/read", post(read_shelf))
        .route("/api/shelf/scan/{library}", post(scan_shelf))
        .route("/api/shelf/meta", put(name_shelved))
        .route("/api/shelf/plan", post(plan_shelf))
        .route("/api/shelf/send", post(send_shelf))
        .route("/api/shelf/delete", post(delete_shelved))
        .route("/api/assist", get(assist).post(assist_start).delete(assist_stop))
        .route("/api/assist/{id}", post(assist_do).delete(assist_dismiss))
        .route("/api/assist/{id}/undo", post(assist_undo))
        .route("/api/search", post(search))
        .route("/api/types", get(types))
        .route("/api/connections", get(connections).post(create))
        .route("/api/connections/test", post(test))
        .route("/api/connections/{id}", put(edit).delete(disconnect))
        .route("/share", post(receive_share))
        .route("/healthz", get(async || "ok"))
        .fallback(page)
        .layer(DefaultBodyLimit::max(32 << 20))
        .layer(tower_http::compression::CompressionLayer::new())
        .layer(SetResponseHeaderLayer::overriding(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(csp)))
        .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::overriding(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")))
        .with_state(app)
}

#[derive(rust_embed::RustEmbed)]
#[folder = "web/dist"]
struct Web;

async fn page(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return Error(StatusCode::NOT_FOUND, "There is nothing at this address.".into()).into_response();
    }
    let (file, name) = match Web::get(path) {
        Some(f) if !path.is_empty() => (f, path),
        _ => match Web::get("index.html") {
            Some(f) => (f, "index.html"),
            None => return (StatusCode::NOT_FOUND, "The web app is not built. Run: make web").into_response(),
        },
    };
    let cache = if name.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    ([(header::CONTENT_TYPE, file.metadata.mimetype().to_owned()), (header::CACHE_CONTROL, cache.to_owned())], file.data.into_owned()).into_response()
}

async fn events(State(app): State<Arc<App>>, _: User) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // A client that fell behind gets one event, which is all it needs.
    Sse::new(BroadcastStream::new(app.events.subscribe()).map(|_| Ok(Event::default().data("state")))).keep_alive(KeepAlive::default())
}

// ---- items ----

fn show(app: &App, i: &Item) -> Result<Value> {
    let works = app.db.works(i.id)?;
    let known = works.iter().filter_map(|w| w.meta.as_ref()).next().or(i.preset.as_ref());
    let mut v = serde_json::to_value(i)?;
    v["title"] = json!(if works.len() > 1 { i.name.as_str() } else { known.map_or(i.name.as_str(), |m| &m.title) });
    v["author"] = json!(known.filter(|_| works.len() <= 1).map(|m| m.authors.join(", ")).unwrap_or_default());
    v["cover"] = json!(known.map_or("", |m| &m.cover));
    v["works"] = json!(works);
    v["deliveries"] = json!(app.db.deliveries(i.id)?);
    v["running"] = json!(app.is_running(i.id));
    Ok(v)
}

async fn state(State(app): State<Arc<App>>, _: User) -> Api<Json<Value>> {
    let mut items = app.db.items("state != 'done' ORDER BY id DESC", &[])?;
    items.extend(app.db.items("state = 'done' ORDER BY done_at DESC LIMIT 6", &[])?);
    let items = items.iter().map(|i| show(&app, i)).collect::<Result<Vec<_>>>()?;
    let conns: Vec<_> = app.db.conns()?.iter().map(|c| json!({ "id": c.id, "kind": c.kind, "type": c.type_id, "name": c.name, "label": c.label, "media": c.media, "could": crate::conn::type_of(&c.type_id).map(|t| t.media).unwrap_or_default(), "enabled": c.enabled, "receives": c.receives, "error": c.error })).collect();
    Ok(Json(json!({ "items": items, "connections": conns, "shelf": app.shelf_state()?, "assist": app.assist.beat() })))
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    q: String,
    #[serde(default)]
    skip: i64,
}
async fn history(State(app): State<Arc<App>>, _: User, Query(p): Query<Page>) -> Api<Json<Value>> {
    const PAGE: usize = 40;
    let like = format!("%{}%", p.q.trim().replace(['%', '_'], " "));
    let mut items = app.db.items("name LIKE ?1 OR EXISTS (SELECT 1 FROM works WHERE item_id = items.id AND meta LIKE ?1) ORDER BY id DESC LIMIT ?2 OFFSET ?3", &[&like, &(PAGE as i64 + 1), &p.skip.max(0)])?;
    let more = items.len() > PAGE;
    items.truncate(PAGE);
    Ok(Json(json!({ "items": items.iter().map(|i| show(&app, i)).collect::<Result<Vec<_>>>()?, "more": more })))
}

async fn item(State(app): State<Arc<App>>, _: User, Path(id): Path<i64>) -> Api<Json<Value>> {
    let i = app.db.item(id)?.ok_or_else(missing)?;
    Ok(Json(show(&app, &i)?))
}

async fn remove(State(app): State<Arc<App>>, _: User, Path(id): Path<i64>) -> Api<Json<Value>> {
    if app.is_running(id) {
        return Err(busy());
    }
    app.db.lock().execute("DELETE FROM items WHERE id = ?1", [id])?;
    let _ = std::fs::remove_dir_all(app.scratch(id));
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, Default)]
struct Retry {
    /// A delivery that may overwrite the files in its way.
    replace: Option<i64>,
}
async fn retry(State(app): State<Arc<App>>, _: User, Path(id): Path<i64>, b: Option<Json<Retry>>) -> Api<Json<Value>> {
    let i = app.db.item(id)?.ok_or_else(missing)?;
    match i.state.as_str() {
        "gone" => {
            app.db.lock().execute("UPDATE items SET state = 'downloading', error = NULL, seen_at = ?2 WHERE id = ?1", params![id, crate::now()])?;
            app.wake.notify_one();
        }
        "failed" => {
            if let Some(d) = b.and_then(|b| b.0.replace).filter(|d| app.db.deliveries(id).is_ok_and(|all| all.iter().any(|x| x.id == *d))) {
                app.replace.lock().unwrap().insert(d);
            }
            if !app.start(id) {
                return Err(busy());
            }
        }
        _ => return Err(Error::bad("There is nothing to try again.")),
    }
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

fn tidy(mut m: Meta) -> Api<Meta> {
    m.title = m.title.trim().to_owned();
    m.authors = m.authors.iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect();
    if m.title.is_empty() { Err(Error::bad("It needs a title.")) } else { Ok(m) }
}

#[derive(Deserialize)]
struct Preset {
    meta: Option<Meta>,
}
/// Says what something is while it still downloads.
async fn preset(State(app): State<Arc<App>>, _: User, Path(id): Path<i64>, Json(b): Json<Preset>) -> Api<Json<Value>> {
    let meta = b.meta.map(tidy).transpose()?.map(|m| db::text(&m));
    let n = app.db.lock().execute("UPDATE items SET preset = ?2 WHERE id = ?1 AND state IN ('downloading', 'gone')", params![id, meta])?;
    if n == 0 {
        return Err(Error::new(StatusCode::CONFLICT, "It finished downloading in the meantime."));
    }
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct Also {
    library_id: i64,
}
async fn deliver_also(State(app): State<Arc<App>>, _: User, Path(id): Path<i64>, Json(b): Json<Also>) -> Api<Json<Value>> {
    let i = app.db.item(id)?.ok_or_else(missing)?;
    if app.is_running(id) {
        return Err(busy());
    }
    if i.moves || i.from_library == Some(b.library_id) {
        return Err(Error::bad("Send it from the Library page instead."));
    }
    let l = app.db.active(Kind::Library, Some(i.media))?.into_iter().find(|l| l.id == b.library_id).ok_or_else(|| Error::bad(format!("This library doesn’t take {}s.", i.media.word())))?;
    app.db.lock().execute("INSERT OR IGNORE INTO deliveries (item_id, library_id, name, label) VALUES (?1, ?2, ?3, ?4)", params![id, l.id, l.name, l.label])?;
    if matches!(i.state.as_str(), "done" | "failed") {
        app.start(id);
    }
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

// ---- deciding what something is ----

fn work_of(app: &App, id: i64) -> Api<(Item, db::WorkRow)> {
    let item: Option<i64> = rusqlite::OptionalExtension::optional(app.db.lock().query_row("SELECT item_id FROM works WHERE id = ?1", [id], |r| r.get(0)))?;
    let item = item.ok_or_else(missing)?;
    let w = app.db.works(item)?.into_iter().find(|w| w.id == id).ok_or_else(missing)?;
    Ok((app.db.item(item)?.ok_or_else(missing)?, w))
}

#[derive(Deserialize)]
struct Decision {
    /// Nothing means: leave this one out.
    meta: Option<Meta>,
}
async fn decide(State(app): State<Arc<App>>, _: User, Path(id): Path<i64>, Json(b): Json<Decision>) -> Api<Json<Value>> {
    let (item, w) = work_of(&app, id)?;
    if app.is_running(item.id) {
        return Err(busy());
    }
    if item.moves && item.state == "done" {
        return Err(Error::bad("It was moved, so correct it on the Library page."));
    }
    let meta = b.meta.map(tidy).transpose()?;
    if let (Some(m), Some(on)) = (&meta, item.shelf_id) {
        app.db.lock().execute("UPDATE shelf SET meta = ?2, state = 'set' WHERE id = ?1", params![on, db::text(m)])?;
        app.shelf_changed();
    }
    app.db.lock().execute("UPDATE works SET meta = ?2, state = ?3 WHERE id = ?1", params![id, meta.as_ref().map(db::text), if meta.is_some() { "set" } else { "skipped" }])?;
    // A new answer after delivering delivers again. The earlier copies stay, since only the user
    // can know whether an app or a person has changed them.
    let mut left = vec![];
    for mut d in app.db.deliveries(item.id)? {
        d.picks.remove(&w.id.to_string());
        if let Some(old) = d.paths.remove(&w.id.to_string()) {
            left.extend(old);
            app.db.lock().execute("UPDATE deliveries SET paths = ?2, picks = ?3, state = 'waiting', progress = 0, done_at = NULL WHERE id = ?1", params![d.id, db::text(&d.paths), db::text(&d.picks)])?;
        }
    }
    if app.db.works(item.id)?.iter().all(|w| w.state != "asking") {
        app.start(item.id);
    }
    app.changed();
    Ok(Json(json!({ "left": left })))
}

fn asking(app: &App, id: i64, work: i64) -> Api<(Item, db::WorkRow, db::DeliveryRow)> {
    let (item, w) = work_of(app, work)?;
    let d = app.db.deliveries(item.id)?.into_iter().find(|d| d.id == id && d.state == "asking").ok_or_else(missing)?;
    Ok((item, w, d))
}

/// What a recording may belong to, the likeliest first, and the parts it is made of.
async fn homes(State(app): State<Arc<App>>, _: User, Path((id, work)): Path<(i64, i64)>) -> Api<Json<Value>> {
    let (_, w, d) = asking(&app, id, work)?;
    let meta = w.meta.unwrap_or_default();
    let all = app.library(d.library_id).map_err(say)?.homes().await.map_err(|e| Error::new(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let metas: Vec<Meta> = all.iter().map(|h| h.meta.clone()).collect();
    let ranked = crate::matcher::closest(&meta, &metas);
    let homes: Vec<_> = ranked.iter().map(|(i, score, why)| json!({ "id": all[*i].id, "title": all[*i].meta.title, "author": all[*i].meta.authors.join(", "), "language": all[*i].meta.language, "seconds": all[*i].seconds, "taken": all[*i].taken, "score": score, "why": why })).collect();
    Ok(Json(json!({ "homes": homes, "recording": w.recording })))
}

#[derive(Deserialize)]
struct Choice {
    /// Nothing means: this library doesn't get it.
    home: Option<String>,
    #[serde(default)]
    files: Vec<String>,
}
async fn choose(State(app): State<Arc<App>>, user: User, Path((id, work)): Path<(i64, i64)>, Json(b): Json<Choice>) -> Api<Json<Value>> {
    let (item, w, mut d) = asking(&app, id, work)?;
    if app.is_running(item.id) {
        return Err(busy());
    }
    let pick = match b.home {
        None => None,
        Some(home) => {
            let homes = app.library(d.library_id).map_err(say)?.homes().await.map_err(|e| Error::new(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
            let h = homes.into_iter().find(|h| h.id == home).ok_or_else(|| Error::bad(format!("{} no longer has this e-book.", d.name)))?;
            // In playing order, and only files that belong to this download.
            let files: Vec<String> = w.recording.iter().flat_map(|r| &r.parts).map(|p| p.path.clone()).filter(|p| b.files.contains(p)).collect();
            if files.is_empty() || files.len() != b.files.iter().collect::<HashSet<_>>().len() {
                return Err(Error::bad("Choose at least one file, and only files of this download."));
            }
            tracing::info!("item {}: {} adds “{}” to “{}”, {} files", item.id, user.who(), w.name, h.meta.title, files.len());
            Some(db::Pick { home, title: h.meta.title, files })
        }
    };
    d.picks.insert(work.to_string(), pick);
    app.db.lock().execute("UPDATE deliveries SET picks = ?2 WHERE id = ?1", params![id, db::text(&d.picks)])?;
    // Everything is sent in one go, once every question has an answer.
    let open = |d: &db::DeliveryRow| app.db.works(item.id).is_ok_and(|all| all.iter().any(|w| w.state == "set" && !d.picks.contains_key(&w.id.to_string())));
    if !app.db.deliveries(item.id)?.iter().any(|d| d.state == "asking" && open(d)) {
        app.start(item.id);
    }
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct At {
    #[serde(default)]
    path: String,
}
/// The folders that Porterr can see, for choosing one.
async fn folders(_: Admin, Query(q): Query<At>) -> Api<Json<Value>> {
    let asked = std::path::PathBuf::from(if q.path.trim().is_empty() { "/" } else { q.path.trim() });
    if !asked.is_absolute() {
        return Err(Error::bad("A folder starts with a slash, such as /media/books."));
    }
    let found = tokio::task::spawn_blocking(move || {
        // From the nearest folder that exists, so that a half typed one helps too.
        let at = asked.ancestors().find(|p| p.is_dir()).unwrap_or(std::path::Path::new("/")).to_owned();
        let list = std::fs::read_dir(&at).with_context(|| format!("Porterr may not look into {}", at.display()))?;
        let mut names: Vec<String> = list.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).filter(|n| !n.starts_with('.') && (at != std::path::Path::new("/") || !matches!(n.as_str(), "bin" | "boot" | "dev" | "etc" | "lib" | "lib32" | "lib64" | "proc" | "root" | "run" | "sbin" | "sys" | "tmp" | "usr" | "var"))).collect();
        names.sort_by_key(|n| n.to_lowercase());
        anyhow::Ok(json!({ "path": at, "found": at == asked, "parent": at.parent(), "folders": names }))
    });
    Ok(Json(found.await.map_err(anyhow::Error::from)?.map_err(say)?))
}

#[derive(Deserialize)]
struct Preview {
    meta: Meta,
}
async fn preview(State(app): State<Arc<App>>, _: User, Path(id): Path<i64>, Json(b): Json<Preview>) -> Api<Json<Value>> {
    let (item, w) = work_of(&app, id)?;
    let work = Work { name: w.name, files: w.files };
    let all = app.db.deliveries(item.id)?.into_iter().map(|d| {
        let r = app.library(d.library_id).and_then(|l| l.preview(&work, &b.meta, item.media));
        let (paths, error) = r.map_or_else(|e| (vec![], Some(format!("{e:#}"))), |p| (p, None));
        json!({ "library_id": d.library_id, "name": d.name, "label": d.label, "paths": paths, "error": error })
    });
    Ok(Json(all.collect()))
}

#[derive(Deserialize)]
struct Ask {
    title: String,
    #[serde(default)]
    author: String,
    media: Media,
}
async fn search(State(app): State<Arc<App>>, _: User, Json(b): Json<Ask>) -> Api<Json<Value>> {
    if b.title.trim().is_empty() {
        return Err(Error::bad("Type a title to search for."));
    }
    if app.db.active(Kind::Lookup, Some(b.media))?.is_empty() {
        return Err(Error::bad(format!("No lookup knows {}s. Add one under Connections, or fill in the details yourself.", b.media.word())));
    }
    let said = Meta { title: b.title.trim().into(), authors: Some(b.author.trim().to_owned()).filter(|a| !a.is_empty()).into_iter().collect(), ..Meta::default() };
    let found = app.search(&Search { title: said.title.clone(), author: b.author.trim().into(), media: b.media }).await;
    Ok(Json(json!(crate::matcher::rank(found, None, &[said], b.media))))
}

// ---- what the libraries hold ----

async fn shelf(State(app): State<Arc<App>>, _: User) -> Api<Json<Value>> {
    let rows = app.db.shelf("1 ORDER BY shelf.id", &[])?;
    let groups = crate::shelf::titles(&rows);
    Ok(Json(rows.iter().zip(groups).map(|(r, group)| json!({ "id": r.id, "library_id": r.library_id, "media": r.media, "group": group, "title": r.meta.title, "author": r.meta.authors.join(", "), "series": r.meta.series, "number": r.meta.number, "cover": r.cover(), "own": !r.art.is_empty(), "size": r.size, "files": r.files.len(), "state": r.state, "unseen": r.unseen, "voice": r.sound.as_ref().map(|s| &s.name), "made": r.sound.as_ref().is_some_and(|s| s.made) })).collect()))
}

/// A cover that a library has. Its name is made of what is in it, so it never changes.
async fn cover(State(app): State<Arc<App>>, _: User, Path(name): Path<String>) -> Api<Response> {
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(missing());
    }
    let bytes = tokio::fs::read(app.covers().join(name)).await.map_err(|_| missing())?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=31536000, immutable")], bytes).into_response())
}

async fn shelved(State(app): State<Arc<App>>, _: User, Path(id): Path<i64>) -> Api<Json<Value>> {
    let r = app.db.shelf("shelf.id = ?1", &[&id])?.pop().ok_or_else(missing)?;
    let folder = app.library(r.library_id).ok().and_then(|l| l.folder().map(|f| f.display().to_string()));
    let mut v = serde_json::to_value(&r).map_err(anyhow::Error::from)?;
    v["folder"] = json!(folder);
    Ok(Json(v))
}

/// Reads every library again, and looks up again what was unclear.
async fn read_shelf(State(app): State<Arc<App>>, _: User) -> Api<Json<Value>> {
    app.db.lock().execute("UPDATE shelf SET state = 'new' WHERE state = 'unsure'", [])?;
    app.read_all();
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

/// Has an app look at its folder.
async fn scan_shelf(State(app): State<Arc<App>>, _: Admin, Path(id): Path<i64>) -> Api<Json<Value>> {
    app.library(id).map_err(say)?.after(&[]).await.map_err(say)?;
    app.read_later(vec![id], &[4, 20, 60, 240]);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct Naming {
    ids: Vec<i64>,
    meta: Meta,
    /// Also change what the apps show.
    #[serde(default)]
    apps: bool,
}
/// Says what something in a library is. Its files stay where they are.
async fn name_shelved(State(app): State<Arc<App>>, user: User, Json(b): Json<Naming>) -> Api<Json<Value>> {
    let new = tidy(b.meta)?;
    if b.apps {
        if !user.admin || user.token.is_some() {
            return Err(Error::new(StatusCode::FORBIDDEN, "Only an admin can change things in the apps."));
        }
        let id = crate::assist::by_hand(&app, &b.ids, new).map_err(say)?;
        let r = crate::assist::correct(&app, id).await;
        app.db.lock().execute("UPDATE suggestions SET state = ?2 WHERE id = ?1", params![id, if r.is_ok() { "done" } else { "failed" }])?;
        let said = r.map_err(say)?;
        return Ok(Json(json!({ "ok": true, "said": said })));
    }
    let meta = db::text(&new);
    for id in b.ids {
        app.db.lock().execute("UPDATE shelf SET meta = ?2, state = 'set' WHERE id = ?1", params![id, meta])?;
    }
    app.shelf_changed();
    Ok(Json(json!({ "ok": true })))
}

async fn plan_shelf(State(app): State<Arc<App>>, _: User, Json(o): Json<crate::shelf::Order>) -> Api<Json<Value>> {
    Ok(Json(json!(crate::shelf::preview(&app, &o)?)))
}

async fn send_shelf(State(app): State<Arc<App>>, user: User, Json(o): Json<crate::shelf::Order>) -> Api<Json<Value>> {
    if o.moves && (!user.admin || user.token.is_some()) {
        return Err(Error::new(StatusCode::FORBIDDEN, "Moving deletes the originals, so only an admin can do it. You can copy instead."));
    }
    Ok(Json(crate::shelf::send(&app, &o, &user.who())?))
}

#[derive(Deserialize)]
struct Those {
    ids: Vec<i64>,
}
/// Deletes titles from the libraries they are in. Those from a folder can be brought back for a while.
async fn delete_shelved(State(app): State<Arc<App>>, user: User, Json(b): Json<Those>) -> Api<Json<Value>> {
    if !user.admin || user.token.is_some() {
        return Err(Error::new(StatusCode::FORBIDDEN, "Only an admin can delete things from the libraries."));
    }
    let mut rows = app.db.shelf("1", &[])?;
    // A recording before the e-book it belongs to, which would take it along.
    rows.sort_by_key(|r| r.media != Media::Audiobook);
    // Goes on when the page is closed in the middle of it.
    let work = tokio::spawn(async move {
        let (mut gone, mut back, mut left, mut places) = (0, 0, vec![], vec![]);
        for r in rows.into_iter().filter(|r| b.ids.contains(&r.id)) {
            match crate::assist::delete(&app, r.id).await {
                Ok(can) => {
                    gone += 1;
                    back += i64::from(can);
                    places.push(r.library_id);
                }
                Err(e) => left.push(json!({ "title": r.meta.title, "why": format!("{e:#}") })),
            }
        }
        app.shelf_changed();
        app.read_again(places);
        json!({ "deleted": gone, "back": back, "left": left })
    });
    Ok(Json(work.await.map_err(anyhow::Error::from)?))
}

// ---- the assistant ----

async fn assist(State(app): State<Arc<App>>, _: Admin) -> Api<Json<Value>> {
    Ok(Json(crate::assist::view(&app)?))
}
#[derive(Deserialize)]
struct Wish {
    #[serde(default)]
    wish: String,
}
async fn assist_start(State(app): State<Arc<App>>, _: Admin, Json(b): Json<Wish>) -> Api<Json<Value>> {
    crate::assist::start(&app, b.wish.trim().chars().take(1000).collect()).map_err(say)?;
    Ok(Json(json!({ "ok": true })))
}
async fn assist_stop(State(app): State<Arc<App>>, _: Admin) -> Api<Json<Value>> {
    app.assist.stop();
    Ok(Json(json!({ "ok": true })))
}
async fn assist_do(State(app): State<Arc<App>>, Admin(me): Admin, Path(id): Path<i64>) -> Api<Json<Value>> {
    crate::assist::carry_out(&app, id, me.who()).map_err(say)?;
    Ok(Json(json!({ "ok": true })))
}
async fn assist_dismiss(State(app): State<Arc<App>>, _: Admin, Path(id): Path<i64>) -> Api<Json<Value>> {
    app.db.lock().execute("UPDATE suggestions SET state = 'dismissed' WHERE id = ?1 AND state IN ('open', 'failed')", [id])?;
    app.assist_changed();
    Ok(Json(json!({ "ok": true })))
}
async fn assist_undo(State(app): State<Arc<App>>, _: Admin, Path(id): Path<i64>) -> Api<Json<Value>> {
    crate::assist::undo(&app, id).await.map_err(say)?;
    Ok(Json(json!({ "ok": true })))
}

// ---- adding ----

/// A torrent as it was handed over.
#[derive(Clone)]
enum Given {
    File(String, Vec<u8>),
    Magnet(String),
}
impl Given {
    fn read(&self) -> Result<Torrent> {
        match self {
            Given::File(_, b) => torrent::read(b),
            Given::Magnet(m) => torrent::magnet(m),
        }
    }
    fn name(&self) -> String {
        match self {
            Given::File(n, _) => n.clone(),
            Given::Magnet(m) => m.chars().take(60).collect(),
        }
    }
}

#[derive(Default)]
struct Form {
    given: Vec<Given>,
    share: Option<String>,
    fields: HashMap<String, String>,
}

async fn read_form(app: &App, mut m: Multipart) -> Api<Form> {
    let mut f = Form::default();
    let broken = |e: axum::extract::multipart::MultipartError| Error::new(e.status(), format!("The upload did not arrive in one piece: {}", e.body_text()));
    while let Some(part) = m.next_field().await.map_err(broken)? {
        let name = part.name().unwrap_or_default().to_owned();
        if let Some(file) = part.file_name().map(str::to_owned) {
            let bytes = part.bytes().await.map_err(broken)?.to_vec();
            if !bytes.is_empty() {
                f.given.push(Given::File(file, bytes));
            }
        } else {
            let text = part.text().await.map_err(broken)?;
            match name.as_str() {
                "share" => f.share = Some(text),
                "magnet" => f.given.extend(text.split_whitespace().map(|l| Given::Magnet(l.to_owned()))),
                _ => _ = f.fields.insert(name, text),
            }
        }
    }
    if let Some(id) = &f.share {
        let shares = app.shares.lock().unwrap();
        let (_, _, given) = shares.iter().find(|(s, ..)| s == id).ok_or_else(|| Error::bad("This share has expired. Share it to Porterr again."))?;
        f.given.extend(given.iter().cloned());
    }
    if f.given.is_empty() {
        return Err(Error::bad("Choose a .torrent file or paste a magnet link."));
    }
    Ok(f)
}

fn known(app: &App, t: &Torrent) -> Result<Option<i64>> {
    let mine = t.hashes();
    Ok(app.db.items("1", &[])?.into_iter().find(|i| i.hashes.iter().any(|h| mine.contains(h))).map(|i| i.id))
}

fn describe(app: &App, given: &[Given]) -> Result<Value> {
    given
        .iter()
        .map(|g| {
            Ok(match g.read() {
                Ok(t) => json!({ "name": t.name, "size": t.files.iter().map(|f| f.1).sum::<u64>(), "files": t.files.len(), "media": media::guess_media(&t.files), "known": known(app, &t)? }),
                Err(e) => json!({ "name": g.name(), "error": format!("{e:#}").split(": ").next() }),
            })
        })
        .collect()
}

/// Says what torrents are, without adding them.
async fn inspect(State(app): State<Arc<App>>, _: User, m: Multipart) -> Api<Json<Value>> {
    let f = read_form(&app, m).await?;
    Ok(Json(describe(&app, &f.given)?))
}

async fn add(State(app): State<Arc<App>>, user: User, m: Multipart) -> Api<Json<Value>> {
    let mut f = read_form(&app, m).await?;
    // One of several, counted from 0. Lets the page add each with its own choices.
    if let Some(n) = f.fields.get("pick") {
        let one = n.trim().parse::<usize>().ok().and_then(|n| f.given.get(n).cloned());
        f.given = vec![one.ok_or_else(|| Error::bad("“pick” points at no torrent."))?];
    }
    let get = |k: &str| f.fields.get(k).map(|s| s.trim()).filter(|s| !s.is_empty());
    let asked = get("media").map(|m| Media::parse(m).ok_or_else(|| Error::bad("“media” has to be audiobook, book or comic."))).transpose()?;
    let ids: Option<Vec<i64>> = get("libraries").map(|l| l.split(',').map(|s| s.trim().parse().map_err(|_| Error::bad("“libraries” has to be a list of numbers."))).collect()).transpose()?;
    let client: Option<i64> = get("client").map(|c| c.parse().map_err(|_| Error::bad("“client” has to be a number."))).transpose()?;

    let (mut added, mut errors, mut code) = (vec![], vec![], StatusCode::BAD_REQUEST);
    for g in &f.given {
        match add_one(&app, &user, g, asked, ids.as_deref(), client).await {
            Ok(v) => added.push(v),
            Err(Error(c, e)) => {
                code = c;
                errors.push(json!({ "name": g.read().map_or(g.name(), |t| t.name), "error": e }));
            }
        }
    }
    if added.is_empty() {
        let first = errors[0]["error"].as_str().unwrap_or_default().to_owned();
        return Err(Error(code, if errors.len() == 1 { first } else { format!("None of the {} torrents could be added. {first}", errors.len()) }));
    }
    app.wake.notify_one();
    app.changed();
    Ok(Json(json!({ "added": added, "errors": errors })))
}

async fn add_one(app: &Arc<App>, user: &User, g: &Given, media: Option<Media>, libraries: Option<&[i64]>, client: Option<i64>) -> Api<Value> {
    let t = g.read().map_err(|e| Error::bad(e.to_string()))?;
    let media = media.or(media::guess_media(&t.files)).ok_or_else(|| Error::bad("Say whether this is an audiobook, a book or a comic."))?;
    if let Some(id) = known(app, &t)? {
        return Err(Error(StatusCode::CONFLICT, format!("“{}” is already in Porterr, as number {id}.", t.name)));
    }
    let takes: Vec<Conn> = app.db.active(Kind::Library, Some(media))?.into_iter().filter(|l| libraries.map_or(l.receives, |ids| ids.contains(&l.id))).collect();
    if takes.is_empty() {
        return Err(Error::bad(if libraries.is_some() { format!("Choose at least one library that takes {}s.", media.word()) } else { format!("No library takes {}s yet. Add one under Connections.", media.word()) }));
    }
    let clients = app.db.active(Kind::Client, Some(media))?;
    let c = clients.iter().find(|c| client.is_none_or(|id| id == c.id)).ok_or_else(|| Error::bad(format!("No download client takes {}s yet. Add one under Connections.", media.word())))?;
    let source = match g.clone() {
        Given::File(name, bytes) => Source::File { name, bytes },
        Given::Magnet(m) => Source::Magnet(m),
    };
    app.client(c.id).map_err(say)?.add(source, &t, media).await.map_err(|e| Error::new(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let item = Item { id: 0, media, client_id: Some(c.id), hashes: t.hashes(), name: t.name.clone(), state: String::new(), progress: 0.0, size: t.files.iter().map(|f| f.1).sum(), eta: None, error: None, root: None, preset: None, added_by: user.who(), created_at: 0, seen_at: 0, done_at: None, from_library: None, from_name: None, shelf_id: None, moves: false };
    let id = app.db.add_item(&item, &takes)?;
    tracing::info!("item {id}: {} added “{}”", item.added_by, t.name);
    Ok(json!({ "id": id, "name": t.name, "media": media }))
}

/// Android sends shared files here as a plain form, possibly before anyone has signed in. They
/// wait in memory for a few minutes until the page fetches them.
async fn receive_share(State(app): State<Arc<App>>, mut m: Multipart) -> Api<Redirect> {
    let mut given = vec![];
    while let Ok(Some(part)) = m.next_field().await {
        if let Some(file) = part.file_name().map(str::to_owned) {
            let bytes = part.bytes().await.unwrap_or_default().to_vec();
            if !bytes.is_empty() && bytes.len() < 10 << 20 {
                given.push(Given::File(file, bytes));
            }
        } else {
            let text = part.text().await.unwrap_or_default();
            given.extend(text.split_whitespace().filter(|w| w.starts_with("magnet:?")).map(|w| Given::Magnet(w.to_owned())));
        }
    }
    let id = crate::random_token();
    let mut shares = app.shares.lock().unwrap();
    shares.retain(|(_, at, _)| *at > crate::now() - 15 * 60_000);
    if shares.len() >= 8 {
        shares.remove(0);
    }
    shares.push((id.clone(), crate::now(), given));
    Ok(Redirect::to(&format!("/?share={id}")))
}
async fn share(State(app): State<Arc<App>>, _: User, Path(id): Path<String>) -> Api<Json<Value>> {
    let given = app.shares.lock().unwrap().iter().find(|(s, ..)| *s == id).map(|(_, _, g)| g.clone());
    let given = given.ok_or_else(|| Error(StatusCode::NOT_FOUND, "This share has expired. Share it to Porterr again.".into()))?;
    if given.is_empty() {
        return Err(Error::bad("There was no torrent file or magnet link in what you shared."));
    }
    Ok(Json(describe(&app, &given)?))
}

// ---- connections ----

async fn types(_: User) -> Json<Value> {
    Json(conn::TYPES.iter().map(|t| json!({ "id": t.id, "kind": t.kind, "name": t.name, "label": t.label, "about": t.about, "media": t.media, "fields": t.fields })).collect())
}

fn conn_view(c: &Conn) -> Result<Value> {
    let (settings, secrets) = c.settings.public(conn::type_of(&c.type_id)?);
    Ok(json!({ "id": c.id, "kind": c.kind, "type": c.type_id, "name": c.name, "label": c.label, "enabled": c.enabled, "receives": c.receives, "media": c.media, "settings": settings, "secrets": secrets, "error": c.error, "checked_at": c.checked_at }))
}
async fn connections(State(app): State<Arc<App>>, _: Admin) -> Api<Json<Value>> {
    Ok(Json(app.db.conns()?.iter().map(conn_view).collect::<Result<Vec<_>>>()?.into()))
}

#[derive(Deserialize)]
struct Draft {
    /// The saved connection being edited, so that its secrets are known.
    #[serde(default)]
    id: i64,
    #[serde(rename = "type")]
    type_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    label: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default = "yes")]
    receives: bool,
    #[serde(default)]
    media: Vec<Media>,
    #[serde(default)]
    settings: Map<String, Value>,
}
fn yes() -> bool {
    true
}

impl Draft {
    fn accept(self, app: &App) -> Api<(Conn, Open)> {
        let t = conn::type_of(&self.type_id).map_err(say)?;
        let saved = if self.id == 0 { None } else { Some(app.db.conn(self.id)?.filter(|c| c.type_id == self.type_id).ok_or_else(missing)?) };
        // Otherwise a changed address could be used to read a saved key.
        if let Some(s) = &saved {
            let moved = t.fields.iter().filter(|f| f.input == Input::Url).any(|f| self.settings.get(f.key).and_then(Value::as_str).is_some_and(|v| v.trim() != s.settings.get(f.key)));
            let blank = |k: &str| self.settings.get(k).and_then(Value::as_str).is_none_or(|v| v.trim().is_empty());
            if moved && let Some(f) = t.fields.iter().find(|f| f.input == Input::Secret && !s.settings.get(f.key).is_empty() && blank(f.key)) {
                return Err(Error::bad(format!("The address changed, so enter the {} again.", f.label.to_lowercase())));
            }
        }
        let mut media: Vec<Media> = self.media.into_iter().filter(|m| t.media.contains(m)).collect();
        media.sort_unstable();
        media.dedup();
        if media.is_empty() && !t.media.is_empty() {
            return Err(Error::bad("Choose what this connection takes."));
        }
        let settings = Settings::accept(t, &self.settings, saved.as_ref().map(|s| &s.settings)).map_err(say)?;
        let open = (t.open)(&settings, &app.http).map_err(say)?;
        let or = |s: String, d: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty()).unwrap_or(d.to_owned());
        let label: String = or(self.label, t.label).to_uppercase().chars().filter(|c| c.is_alphanumeric()).take(4).collect();
        let c = Conn { id: self.id, kind: t.kind, type_id: self.type_id, name: or(self.name, t.name).chars().take(60).collect(), label: or(label, t.label), enabled: self.enabled, receives: self.receives, media, settings, error: None, checked_at: None };
        Ok((c, open))
    }
}

async fn test(State(app): State<Arc<App>>, _: Admin, Json(b): Json<Draft>) -> Api<Json<Value>> {
    let (_, open) = b.accept(&app)?;
    let said = tokio::time::timeout(std::time::Duration::from_secs(30), open.test()).await.map_err(|_| Error::bad("It took too long to answer."))?.map_err(say)?;
    Ok(Json(json!({ "ok": said })))
}
async fn save(app: Arc<App>, b: Draft) -> Api<Json<Value>> {
    let (c, open) = b.accept(&app)?;
    if c.enabled && c.kind == Kind::Library {
        let same = app.db.conns()?.into_iter().find(|o| o.id != c.id && o.kind == Kind::Library && o.label == c.label);
        if let Some(o) = same {
            return Err(Error::bad(format!("{} already uses the short name {}. Give this one another.", o.name, c.label)));
        }
    }
    let id = app.db.save_conn(&c)?;
    app.open.lock().unwrap().insert(id, open.clone());
    // Notifications are not tested by saving, since that would send one.
    if c.enabled && c.kind != Kind::Notifier {
        let a = app.clone();
        tokio::spawn(async move {
            let r = tokio::time::timeout(std::time::Duration::from_secs(30), open.test()).await.unwrap_or_else(|_| Err(anyhow::anyhow!("It took too long to answer.")));
            let _ = a.db.set_health(id, r.err().map(|e| format!("{e:#}")).as_deref());
            a.changed();
        });
    }
    if c.kind == Kind::Library {
        app.read_all();
        app.shelf_changed();
    }
    app.changed();
    app.wake.notify_one();
    Ok(Json(conn_view(&app.db.conn(id)?.context("just saved")?)?))
}
async fn create(State(app): State<Arc<App>>, _: Admin, Json(b): Json<Draft>) -> Api<Json<Value>> {
    save(app, Draft { id: 0, ..b }).await
}
async fn edit(State(app): State<Arc<App>>, _: Admin, Path(id): Path<i64>, Json(b): Json<Draft>) -> Api<Json<Value>> {
    if id == 0 {
        return Err(missing());
    }
    save(app, Draft { id, ..b }).await
}
async fn disconnect(State(app): State<Arc<App>>, _: Admin, Path(id): Path<i64>) -> Api<Json<Value>> {
    {
        let mut c = app.db.lock();
        let t = c.transaction()?;
        t.execute("DELETE FROM connections WHERE id = ?1", [id])?;
        t.execute("DELETE FROM shelf WHERE library_id = ?1", [id])?;
        // What it already has stays in the history. What it was still to get is dropped, and items
        // that only waited for it are finished.
        t.execute("DELETE FROM deliveries WHERE library_id = ?1 AND state != 'done'", [id])?;
        t.execute("UPDATE items SET state = 'done', done_at = ?1 WHERE (state = 'failed' AND EXISTS (SELECT 1 FROM deliveries WHERE item_id = items.id) OR state = 'review' AND NOT EXISTS (SELECT 1 FROM works WHERE item_id = items.id AND state = 'asking')) AND NOT EXISTS (SELECT 1 FROM deliveries WHERE item_id = items.id AND state != 'done')", [crate::now()])?;
        t.commit()?;
    }
    app.open.lock().unwrap().remove(&id);
    app.read_all();
    app.shelf_changed();
    Ok(Json(json!({ "ok": true })))
}
