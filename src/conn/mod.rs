//! Connections: everything Porterr talks to. A type is one module that describes its own settings
//! and opens a connection from them. To add a type, write the module and list it in `TYPES`.

mod assistant;
mod folder;
mod lookups;
mod notify;
mod qbittorrent;
mod tandem;

use crate::art::{Found, Places};
use crate::db::Pick;
use crate::deliver::Progress;
use crate::media::{Media, Meta, Shelved, Work};
use crate::torrent::Torrent;
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Client,
    Library,
    Lookup,
    Notifier,
    Assistant,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Client => "client",
            Kind::Library => "library",
            Kind::Lookup => "lookup",
            Kind::Notifier => "notifier",
            Kind::Assistant => "assistant",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        [Kind::Client, Kind::Library, Kind::Lookup, Kind::Notifier, Kind::Assistant].into_iter().find(|k| k.word() == s)
    }
}

/// How the web page shows a setting. It draws the whole form from these.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    Text,
    Url,
    Secret,
    Toggle,
    Layout,
    /// A folder that Porterr sees.
    Folder,
    /// One of the field's `options`.
    Choice,
}

#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub input: Input,
    pub hint: &'static str,
    pub default: &'static str,
    pub required: bool,
    /// Only shown when the connection takes this media type.
    pub media: Option<Media>,
    /// What a choice offers: the value, and what people read.
    pub options: &'static [(&'static str, &'static str)],
}

pub const fn field(key: &'static str, label: &'static str, input: Input) -> Field {
    Field { key, label, input, hint: "", default: "", required: false, media: None, options: &[] }
}
impl Field {
    pub const fn hint(self, hint: &'static str) -> Self {
        Field { hint, ..self }
    }
    pub const fn default(self, default: &'static str) -> Self {
        Field { default, ..self }
    }
    pub const fn options(self, options: &'static [(&'static str, &'static str)]) -> Self {
        Field { options, ..self }
    }
    pub const fn needed(self) -> Self {
        Field { required: true, ..self }
    }
    pub const fn only(self, m: Media) -> Self {
        Field { media: Some(m), ..self }
    }
}

pub struct Type {
    pub kind: Kind,
    pub id: &'static str,
    pub name: &'static str,
    /// Up to four letters for the queue.
    pub label: &'static str,
    pub about: &'static str,
    /// What it can take. Empty when that makes no sense, as for notifications.
    pub media: &'static [Media],
    pub fields: &'static [Field],
    pub open: fn(&Settings, &reqwest::Client) -> Result<Open>,
}

pub static TYPES: &[&Type] = &[
    &qbittorrent::TYPE,
    &folder::AUDIOBOOKSHELF,
    &folder::KAVITA,
    &folder::STUMP,
    &tandem::TYPE,
    &folder::PLAIN,
    &lookups::OPEN_LIBRARY,
    &lookups::AUDIBLE,
    &lookups::ANILIST,
    &lookups::COMIC_VINE,
    &notify::NTFY,
    &notify::WEBHOOK,
    &assistant::OPENAI,
    &assistant::CLAUDE,
];

pub fn type_of(id: &str) -> Result<&'static Type> {
    TYPES.iter().find(|t| t.id == id).copied().with_context(|| format!("Porterr has no connection type “{id}”."))
}

/// An open connection, ready to use.
#[derive(Clone)]
pub enum Open {
    Client(Arc<dyn Client>),
    Library(Arc<dyn Library>),
    Lookup(Arc<dyn Lookup>),
    Notifier(Arc<dyn Notifier>),
    Assistant(Arc<dyn Assistant>),
}

impl Open {
    /// Tries the connection without changing anything. The answer is a sentence for the user.
    pub async fn test(&self) -> Result<String> {
        match self {
            Open::Client(c) => c.test().await,
            Open::Library(c) => c.test().await,
            Open::Lookup(c) => c.test().await,
            Open::Notifier(c) => c.test().await,
            Open::Assistant(c) => c.test().await,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Remote {
    /// Lower case, every hash the client knows it by.
    pub hashes: Vec<String>,
    pub name: String,
    pub progress: f64,
    pub size: u64,
    /// Seconds.
    pub eta: Option<i64>,
    pub done: bool,
    pub error: Option<String>,
    /// The download folder as Porterr sees it.
    pub root: PathBuf,
}

pub enum Source {
    File { name: String, bytes: Vec<u8> },
    Magnet(String),
}

#[async_trait]
pub trait Client: Send + Sync {
    async fn test(&self) -> Result<String>;
    async fn add(&self, source: Source, torrent: &Torrent, media: Media) -> Result<()>;
    async fn list(&self) -> Result<Vec<Remote>>;
    /// Paths relative to `Remote::root`, without files that were deselected.
    async fn files(&self, hash: &str) -> Result<Vec<(String, u64)>>;
}

pub struct Delivery<'a> {
    pub root: &'a Path,
    pub work: &'a Work,
    pub meta: &'a Meta,
    pub media: Media,
    /// What a person chose, for a library that asks.
    pub pick: Option<&'a Pick>,
    /// Overwrite files that differ.
    pub replace: bool,
    pub progress: Progress,
}

/// What became of something that an app has to work on first.
pub enum Took {
    Yes,
    NotYet,
    /// With the reason the app gives.
    No(String),
}

#[async_trait]
pub trait Library: Send + Sync {
    async fn test(&self) -> Result<String>;
    /// Where the files of a work would go, for people to read.
    fn preview(&self, work: &Work, meta: &Meta, media: Media) -> Result<Vec<String>>;
    /// The files of a work that this library takes, each with where it ends up, unless that is out of sight.
    fn takes(&self, work: &Work, meta: &Meta, media: Media) -> Result<Vec<(String, Option<PathBuf>)>>;
    /// Bytes that `deliver` will report as progress.
    fn size(&self, work: &Work, meta: &Meta, media: Media) -> Result<u64>;
    async fn deliver(&self, d: Delivery<'_>) -> Result<Vec<String>>;
    /// Once after everything is there, for example to start a scan.
    async fn after(&self, _paths: &[String]) -> Result<()> {
        Ok(())
    }

    /// Its folder, when it is one that Porterr sees.
    fn folder(&self) -> Option<&Path> {
        None
    }
    /// Everything of these types that it holds already. `ours` are the types it gets from Porterr.
    /// `skip` are folders inside it that belong to other libraries.
    async fn list(&self, media: &[Media], ours: &[Media], skip: &[PathBuf]) -> Result<Vec<Held>>;
    /// Makes the files of a listed work readable, in `scratch` if need be. Returns the folder they are in.
    async fn fetch(&self, work: &Work, scratch: &Path) -> Result<PathBuf>;
    /// Deletes files of a listed work.
    async fn remove(&self, work: &Work, files: &[String]) -> Result<()>;

    /// Whether a person has to choose what in the app a work belongs to, see `homes`.
    fn asks(&self, _: Media) -> bool {
        false
    }
    /// Whether the app is done with what a person picked for it, which it may work on for hours.
    async fn took(&self, _: &Pick) -> Result<Took> {
        Ok(Took::Yes)
    }
    /// What a work can belong to.
    async fn homes(&self) -> Result<Vec<Home>> {
        Ok(vec![])
    }
    /// How `correct` changes what the app shows. The error says what to do by hand instead.
    fn corrects(&self, work: &Work, media: Media) -> Result<String>;
    /// Changes what the app shows for a listed work. Returns what `undo` needs. `mark` names this change.
    async fn correct(&self, work: &Work, meta: &Meta, media: Media, mark: &str) -> Result<Value>;
    /// Takes a listed work out. Returns what `undo` needs, or nothing when it is gone for good.
    async fn discard(&self, work: &Work, mark: &str) -> Result<Option<Value>>;
    async fn undo(&self, done: &Value) -> Result<()>;
    /// The cover, from the places that `list` gave. `had` is the mark of the one Porterr has, if any.
    async fn cover(&self, at: &[String], had: &str) -> Result<Found>;
    /// How it names folders and files of this type, when Porterr can move them.
    fn layout(&self, _: Media) -> Option<&str> {
        None
    }
    /// Moves files within its folder, all of them or none. Returns what `undo` needs.
    async fn arrange(&self, _: &[(String, String)]) -> Result<Value> {
        anyhow::bail!("This app keeps its files to itself.")
    }
    /// Drops what `undo` would have needed.
    async fn forget(&self, _done: &Value) {}
}

/// Something in an app that other files can be added to, such as an e-book that gets a recording.
#[derive(Debug, Clone, Serialize)]
pub struct Home {
    pub id: String,
    pub meta: Meta,
    /// How long it takes to read it aloud, as far as the app knows.
    pub seconds: Option<u64>,
    /// Whether it has a recording.
    pub taken: bool,
}

#[async_trait]
pub trait Assistant: Send + Sync {
    /// Answers with JSON that should fit the schema, which nobody guarantees.
    async fn ask(&self, system: &str, text: &str, schema: &Value) -> Result<String>;
    /// How many titles to show it at a time.
    fn batch(&self) -> usize;
    async fn test(&self) -> Result<String> {
        let schema = serde_json::json!({ "type": "object", "properties": { "word": { "type": "string" } }, "required": ["word"], "additionalProperties": false });
        let said = self.ask("Answer with JSON only.", "Answer with {\"word\": \"ready\"}.", &schema).await?;
        anyhow::ensure!(crate::assist::json_in(&said).is_some_and(|v| v["word"].is_string()), "It answered, but not in the form Porterr asked for. A larger model may do better.");
        Ok("Connected, and it answers".into())
    }
}

/// Something a library holds.
pub struct Held {
    pub shelved: Shelved,
    /// What the app itself says it is, when that settles it.
    pub meta: Option<Meta>,
    /// What the app shows for these files, which may well be wrong.
    pub shown: Option<Meta>,
    /// Whether they are in its folder, but the app doesn't know them.
    pub unseen: bool,
    pub cover: Places,
    pub sound: Option<Sound>,
}

/// What an app says about audio that it keeps out of sight.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sound {
    /// “Read by Scott Brick”, or the name of a voice.
    pub name: String,
    /// Whether the app read the book aloud itself, instead of getting a recording.
    pub made: bool,
    /// The files it was made of, as far as the app knows.
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Query {
    pub title: String,
    pub author: String,
    pub media: Media,
}

#[async_trait]
pub trait Lookup: Send + Sync {
    async fn search(&self, q: &Query) -> Result<Vec<Meta>>;
    async fn test(&self) -> Result<String> {
        let found = self.search(&Query { title: "Dune".into(), author: String::new(), media: Media::Book }).await?;
        anyhow::ensure!(!found.is_empty(), "It answered, but found nothing for “Dune”.");
        Ok("Connected".into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Ask,
    Failed,
    Delivered,
}
impl Event {
    pub fn key(self) -> &'static str {
        match self {
            Event::Ask => "on_ask",
            Event::Failed => "on_failed",
            Event::Delivered => "on_delivered",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Message {
    pub event: Event,
    pub title: String,
    pub text: String,
    /// Address of the item, when Porterr knows its own.
    pub link: Option<String>,
    pub item: i64,
}

#[async_trait]
pub trait Notifier: Send + Sync {
    async fn send(&self, m: &Message) -> Result<()>;
    fn wants(&self, e: Event) -> bool;
    async fn test(&self) -> Result<String> {
        self.send(&Message { event: Event::Delivered, title: "Porterr is connected".into(), text: "This is a test.".into(), link: None, item: 0 }).await?;
        Ok("Sent a test message".into())
    }
}

// ---- settings ----

#[derive(Debug, Clone, Default)]
pub struct Settings(pub Map<String, Value>);

impl Settings {
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).and_then(Value::as_str).unwrap_or_default().trim()
    }
    pub fn on(&self, key: &str) -> bool {
        matches!(self.0.get(key), Some(Value::Bool(true))) || self.get(key) == "true"
    }
    pub fn url(&self, key: &str) -> Result<String> {
        let u = self.get(key).trim_end_matches('/');
        if u.is_empty() {
            return Ok(String::new());
        }
        let ok = reqwest::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https") && p.host_str().is_some());
        anyhow::ensure!(ok, "“{u}” is not a web address. It should look like http://192.168.1.20:8080");
        Ok(u.to_owned())
    }
    pub fn list(&self, key: &str) -> Vec<String> {
        self.get(key).split([',', ' ']).map(|s| s.trim().trim_start_matches('.').to_lowercase()).filter(|s| !s.is_empty()).collect()
    }

    /// Checks what came from the form and fills the gaps. An empty secret keeps the saved one.
    pub fn accept(t: &Type, input: &Map<String, Value>, saved: Option<&Settings>) -> Result<Settings> {
        let mut out = Map::new();
        for f in t.fields {
            let v = match f.input {
                Input::Toggle => Value::Bool(match input.get(f.key) {
                    Some(v) => v.as_bool().unwrap_or(false),
                    None => f.default == "true",
                }),
                _ => {
                    let given = input.get(f.key).and_then(Value::as_str).map(str::trim);
                    let kept = saved.map(|s| s.get(f.key)).unwrap_or_default();
                    let v = match given {
                        Some("") | None if f.input == Input::Secret => kept,
                        // Clearing a layout or a list brings its default back.
                        Some("") | None if !f.default.is_empty() => f.default,
                        v => v.unwrap_or_default(),
                    };
                    if f.required && v.is_empty() {
                        bail!("“{}” can’t be empty.", f.label);
                    }
                    if f.input == Input::Choice && !f.options.iter().any(|(o, _)| *o == v) {
                        bail!("“{v}” is not a choice for “{}”.", f.label);
                    }
                    if f.input == Input::Layout {
                        crate::layout::check(v)?;
                    }
                    Value::String(v.to_owned())
                }
            };
            out.insert(f.key.to_owned(), v);
        }
        let s = Settings(out);
        for f in t.fields.iter().filter(|f| f.input == Input::Url) {
            s.url(f.key)?;
        }
        Ok(s)
    }

    /// For the web page: secrets are left out, and named in the second part when they are set.
    pub fn public(&self, t: &Type) -> (Map<String, Value>, Vec<&'static str>) {
        let secrets: Vec<_> = t.fields.iter().filter(|f| f.input == Input::Secret).map(|f| f.key).collect();
        let shown = self.0.iter().filter(|(k, _)| !secrets.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        (shown, secrets.into_iter().filter(|k| !self.get(k).is_empty()).collect())
    }
}

/// Sends a request and turns every failure into a sentence. Addresses stay out of errors, since
/// some of them carry a secret.
pub async fn send(who: &str, r: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    check(who, r.send().await).await
}

/// A cover from an app. Nothing when it has none any more.
pub async fn send_cover(who: &str, r: reqwest::RequestBuilder, had: &str) -> Result<Found> {
    let r = if had.is_empty() { r } else { r.header("if-none-match", had) };
    let r = r.send().await;
    match r.as_ref().map(|r| r.status().as_u16()) {
        Ok(304) => return Ok(Found::Same),
        Ok(404) => return Ok(Found::None),
        _ => {}
    }
    let mut r = check(who, r).await?;
    let mark = r.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let mut out = vec![];
    while let Some(c) = r.chunk().await.with_context(|| format!("{who} stopped in the middle of a cover"))? {
        out.extend_from_slice(&c);
        anyhow::ensure!(out.len() < 40 << 20, "The cover is too large.");
    }
    Ok(Found::New(out, mark))
}

pub async fn check(who: &str, r: reqwest::Result<reqwest::Response>) -> Result<reqwest::Response> {
    let r = match r {
        Ok(r) => r,
        Err(e) if e.is_timeout() => bail!("{who} took too long to answer."),
        Err(e) if e.is_connect() => {
            let e = anyhow::Error::from(e.without_url());
            if format!("{e:#}").contains("certificate") {
                bail!("{who} has a certificate that Porterr doesn’t trust. Add your CA to the server, then restart Porterr.");
            }
            bail!("{who} can’t be reached. Check the address, and that it is running.")
        }
        Err(e) => return Err(anyhow::Error::from(e.without_url()).context(format!("{who} did not answer"))),
    };
    match r.status().as_u16() {
        200..300 => Ok(r),
        401 | 403 => bail!("{who} refused the sign-in. Check the key or password."),
        code => {
            let text = r.text().await.unwrap_or_default();
            let said = serde_json::from_str::<Value>(&text).ok().and_then(|v| [v.pointer("/error/message"), v.get("message"), v.get("error"), v.get("detail"), v.get("title")].into_iter().flatten().find_map(|v| v.as_str().map(str::to_owned)));
            let said = said.or(Some(text.trim().to_owned()).filter(|t| !t.is_empty() && t.len() < 200 && !t.contains('<')));
            bail!("{who} answered with an error ({code}){}", said.map_or(".".into(), |s| format!(": {s}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_type_is_sound() {
        let client = reqwest::Client::new();
        let mut ids = std::collections::HashSet::new();
        for t in TYPES {
            assert!(ids.insert(t.id) && t.label.len() <= 4, "{}", t.id);
            for f in t.fields.iter().filter(|f| f.input == Input::Layout) {
                crate::layout::check(f.default).unwrap();
            }
            let mut input = Map::new();
            for f in t.fields.iter().filter(|f| f.required && f.default.is_empty()) {
                input.insert(f.key.into(), if f.input == Input::Url { "http://localhost:1" } else { "x" }.into());
            }
            let s = Settings::accept(t, &input, None).unwrap();
            let open = (t.open)(&s, &client).unwrap();
            let same = matches!((&open, t.kind), (Open::Client(_), Kind::Client) | (Open::Library(_), Kind::Library) | (Open::Lookup(_), Kind::Lookup) | (Open::Notifier(_), Kind::Notifier) | (Open::Assistant(_), Kind::Assistant));
            assert!(same, "{} opens as another kind", t.id);
        }
    }
    #[test]
    fn keeps_secrets() {
        let t = type_of("kavita").unwrap();
        let given = |k: &str, v: &str| Map::from_iter([("folder".to_owned(), Value::from("/x")), (k.to_owned(), Value::from(v))]);
        let first = Settings::accept(t, &given("key", "s3cret"), None).unwrap();
        let (shown, set) = first.public(t);
        assert!(!format!("{shown:?}").contains("s3cret"));
        assert_eq!(set, ["key"]);
        assert_eq!(Settings::accept(t, &given("key", ""), Some(&first)).unwrap().get("key"), "s3cret");
        assert!(Settings::accept(t, &given("url", "kavita.lan"), None).is_err());
        assert!(Settings::accept(t, &Map::new(), None).is_err());
    }
}
