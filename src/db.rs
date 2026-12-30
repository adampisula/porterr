use crate::art::Places;
use crate::conn::{self, Kind, Settings};
use crate::matcher::Candidate;
use crate::media::{Media, Meta, WorkFile};
use crate::recording::Recording;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

const SCHEMA: &str = "
CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE, password TEXT NOT NULL, admin INTEGER NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE sessions (hash TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users ON DELETE CASCADE, expires_at INTEGER NOT NULL);
CREATE TABLE tokens (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users ON DELETE CASCADE, name TEXT NOT NULL, hash TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL, used_at INTEGER);
CREATE TABLE connections (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, type TEXT NOT NULL, name TEXT NOT NULL, label TEXT NOT NULL, enabled INTEGER NOT NULL, media TEXT NOT NULL, settings TEXT NOT NULL, error TEXT, checked_at INTEGER);
CREATE TABLE items (
  id INTEGER PRIMARY KEY, media TEXT NOT NULL, client_id INTEGER, hashes TEXT NOT NULL, name TEXT NOT NULL, state TEXT NOT NULL,
  progress REAL NOT NULL DEFAULT 0, size INTEGER NOT NULL DEFAULT 0, eta INTEGER, error TEXT, root TEXT, preset TEXT,
  added_by TEXT NOT NULL, created_at INTEGER NOT NULL, seen_at INTEGER NOT NULL, done_at INTEGER);
CREATE INDEX items_state ON items (state);
CREATE TABLE works (id INTEGER PRIMARY KEY, item_id INTEGER NOT NULL REFERENCES items ON DELETE CASCADE, name TEXT NOT NULL, files TEXT NOT NULL, candidates TEXT NOT NULL, meta TEXT, state TEXT NOT NULL);
CREATE INDEX works_item ON works (item_id);
CREATE TABLE deliveries (
  id INTEGER PRIMARY KEY, item_id INTEGER NOT NULL REFERENCES items ON DELETE CASCADE, library_id INTEGER NOT NULL, name TEXT NOT NULL, label TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'waiting', progress REAL NOT NULL DEFAULT 0, paths TEXT NOT NULL DEFAULT '{}', error TEXT, conflict INTEGER NOT NULL DEFAULT 0, done_at INTEGER,
  UNIQUE (item_id, library_id));
";

/// Libraries as they are: what each holds already, and works that go from one to another.
const SCHEMA_2: &str = "
ALTER TABLE connections ADD COLUMN receives INTEGER NOT NULL DEFAULT 1;
ALTER TABLE items ADD COLUMN from_library INTEGER;
ALTER TABLE items ADD COLUMN from_name TEXT;
ALTER TABLE items ADD COLUMN shelf_id INTEGER;
ALTER TABLE items ADD COLUMN moves INTEGER NOT NULL DEFAULT 0;
CREATE TABLE shelf (
  id INTEGER PRIMARY KEY, library_id INTEGER NOT NULL, media TEXT NOT NULL, key TEXT NOT NULL, name TEXT NOT NULL, files TEXT NOT NULL, size INTEGER NOT NULL,
  meta TEXT NOT NULL, candidates TEXT NOT NULL DEFAULT '[]', state TEXT NOT NULL, gone_at INTEGER, UNIQUE (library_id, media, key));
";

/// Recordings that go to an e-book, and what the assistant suggests.
const SCHEMA_3: &str = "
ALTER TABLE items ADD COLUMN files TEXT NOT NULL DEFAULT '[]';
ALTER TABLE works ADD COLUMN recording TEXT;
ALTER TABLE deliveries ADD COLUMN picks TEXT NOT NULL DEFAULT '{}';
CREATE TABLE suggestions (
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL, ids TEXT NOT NULL, data TEXT NOT NULL, why TEXT NOT NULL, mark TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'open', result TEXT, undo TEXT, created_at INTEGER NOT NULL, done_at INTEGER);
";

/// What an app shows for the files in its folder, to compare it with what they are. Porterr looks at
/// everything once more, since it didn't note that before.
const SCHEMA_4: &str = "
ALTER TABLE shelf ADD COLUMN shown TEXT;
ALTER TABLE shelf ADD COLUMN unseen INTEGER NOT NULL DEFAULT 0;
UPDATE shelf SET state = 'new' WHERE state IN ('sure', 'unsure');
";

/// Covers, as the libraries have them.
const SCHEMA_5: &str = "
ALTER TABLE shelf ADD COLUMN art TEXT NOT NULL DEFAULT '';
ALTER TABLE shelf ADD COLUMN art_at TEXT NOT NULL DEFAULT '{}';
ALTER TABLE shelf ADD COLUMN art_tag TEXT NOT NULL DEFAULT '';
ALTER TABLE shelf ADD COLUMN art_due INTEGER NOT NULL DEFAULT 0;
";

/// What an app says about its audio.
const SCHEMA_6: &str = "
ALTER TABLE shelf ADD COLUMN sound TEXT;
";

pub struct Db(Mutex<Connection>);

/// Tokens and sessions are random, so a plain hash protects them.
pub fn hash(secret: &str) -> String {
    crate::hex(&Sha256::digest(secret))
}

#[derive(Debug, Clone)]
pub struct Conn {
    pub id: i64,
    pub kind: Kind,
    pub type_id: String,
    pub name: String,
    pub label: String,
    pub enabled: bool,
    /// Whether a library gets new downloads without being picked.
    pub receives: bool,
    pub media: Vec<Media>,
    pub settings: Settings,
    pub error: Option<String>,
    pub checked_at: Option<i64>,
}

/// downloading → checking → (review) → delivering → done or failed. "gone" when the client lost it.
#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub id: i64,
    pub media: Media,
    pub client_id: Option<i64>,
    pub hashes: Vec<String>,
    pub name: String,
    pub state: String,
    pub progress: f64,
    pub size: u64,
    pub eta: Option<i64>,
    pub error: Option<String>,
    #[serde(skip)]
    pub root: Option<String>,
    pub preset: Option<Meta>,
    pub added_by: String,
    pub created_at: i64,
    #[serde(skip)]
    pub seen_at: i64,
    pub done_at: Option<i64>,
    /// The library it comes from, when it is not a download.
    pub from_library: Option<i64>,
    pub from_name: Option<String>,
    #[serde(skip)]
    pub shelf_id: Option<i64>,
    /// Whether the originals are deleted once every copy is there.
    pub moves: bool,
}

/// Something a library holds.
#[derive(Debug, Clone, Serialize)]
pub struct ShelfRow {
    pub id: i64,
    pub library_id: i64,
    pub media: Media,
    pub name: String,
    pub files: Vec<WorkFile>,
    pub size: u64,
    pub meta: Meta,
    pub candidates: Vec<Candidate>,
    /// new (not looked up yet), sure, unsure, or set by a person, a delivery or the app.
    pub state: String,
    /// What the app or the file itself says, where that is known apart from `meta`.
    pub shown: Option<Meta>,
    /// Whether the app hasn't noticed these files in its folder.
    pub unseen: bool,
    /// The cover that the library has, by the name Porterr keeps it under. Empty when it has none.
    pub art: String,
    #[serde(skip)]
    pub art_at: Places,
    #[serde(skip)]
    pub art_tag: String,
    /// What the app says about its audio, when Porterr can't see the files.
    pub sound: Option<crate::conn::Sound>,
}
impl ShelfRow {
    /// Address of a cover: the one the library has, or else the one a lookup found.
    pub fn cover(&self) -> String {
        if self.art.is_empty() { self.meta.cover.clone() } else { format!("/api/covers/{}", self.art) }
    }
    /// The details that people see in the app now.
    pub fn current(&self) -> &Meta {
        self.shown.as_ref().filter(|m| !m.title.is_empty()).unwrap_or(&self.meta)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkRow {
    pub id: i64,
    pub name: String,
    pub files: Vec<WorkFile>,
    pub candidates: Vec<Candidate>,
    pub meta: Option<Meta>,
    /// asking, set or skipped. "unknown" until a work from a library has been looked up.
    pub state: String,
    /// The parts of an audiobook, once a library had to know them.
    #[serde(skip)]
    pub recording: Option<Recording>,
}

/// What a person chose for a work: the thing inside the app that it belongs to, and the files to send.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pick {
    pub home: String,
    pub title: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeliveryRow {
    pub id: i64,
    pub library_id: i64,
    pub name: String,
    pub label: String,
    /// waiting, asking, copying, done or failed.
    pub state: String,
    pub progress: f64,
    /// Where each work went, by its id. Works in here are not delivered again.
    pub paths: std::collections::BTreeMap<String, Vec<String>>,
    /// By work. Nothing for one that was left out.
    pub picks: std::collections::BTreeMap<String, Option<Pick>>,
    pub error: Option<String>,
    pub conflict: bool,
    pub done_at: Option<i64>,
}

fn json<T: DeserializeOwned + Default>(s: Option<String>) -> T {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}
pub fn text<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("serializable")
}

fn conn_row(r: &Row) -> rusqlite::Result<Conn> {
    Ok(Conn {
        id: r.get("id")?,
        kind: Kind::parse(&r.get::<_, String>("kind")?).unwrap_or(Kind::Library),
        type_id: r.get("type")?,
        name: r.get("name")?,
        label: r.get("label")?,
        enabled: r.get("enabled")?,
        receives: r.get("receives")?,
        media: json(r.get("media")?),
        settings: Settings(json(r.get("settings")?)),
        error: r.get("error")?,
        checked_at: r.get("checked_at")?,
    })
}
fn item_row(r: &Row) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get("id")?,
        media: Media::parse(&r.get::<_, String>("media")?).unwrap_or(Media::Book),
        client_id: r.get("client_id")?,
        hashes: json(r.get("hashes")?),
        name: r.get("name")?,
        state: r.get("state")?,
        progress: r.get("progress")?,
        size: r.get::<_, i64>("size")? as u64,
        eta: r.get("eta")?,
        error: r.get("error")?,
        root: r.get("root")?,
        preset: r.get::<_, Option<String>>("preset")?.and_then(|s| serde_json::from_str(&s).ok()),
        added_by: r.get("added_by")?,
        created_at: r.get("created_at")?,
        seen_at: r.get("seen_at")?,
        done_at: r.get("done_at")?,
        from_library: r.get("from_library")?,
        from_name: r.get("from_name")?,
        shelf_id: r.get("shelf_id")?,
        moves: r.get("moves")?,
    })
}
fn work_row(r: &Row) -> rusqlite::Result<WorkRow> {
    Ok(WorkRow { id: r.get("id")?, name: r.get("name")?, files: json(r.get("files")?), candidates: json(r.get("candidates")?), meta: r.get::<_, Option<String>>("meta")?.and_then(|s| serde_json::from_str(&s).ok()), state: r.get("state")?, recording: r.get::<_, Option<String>>("recording")?.and_then(|s| serde_json::from_str(&s).ok()) })
}
fn shelf_row(r: &Row) -> rusqlite::Result<ShelfRow> {
    Ok(ShelfRow { id: r.get("id")?, library_id: r.get("library_id")?, media: Media::parse(&r.get::<_, String>("media")?).unwrap_or(Media::Book), name: r.get("name")?, files: json(r.get("files")?), size: r.get::<_, i64>("size")? as u64, meta: json(r.get("meta")?), candidates: json(r.get("candidates")?), state: r.get("state")?, shown: r.get::<_, Option<String>>("shown")?.and_then(|s| serde_json::from_str(&s).ok()), unseen: r.get("unseen")?, art: r.get("art")?, art_at: json(r.get("art_at")?), art_tag: r.get("art_tag")?, sound: r.get::<_, Option<String>>("sound")?.and_then(|s| serde_json::from_str(&s).ok()) })
}
fn delivery_row(r: &Row) -> rusqlite::Result<DeliveryRow> {
    Ok(DeliveryRow { id: r.get("id")?, library_id: r.get("library_id")?, name: r.get("name")?, label: r.get("label")?, state: r.get("state")?, progress: r.get("progress")?, paths: json(r.get("paths")?), picks: json(r.get("picks")?), error: r.get("error")?, conflict: r.get("conflict")?, done_at: r.get("done_at")? })
}

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        let c = Connection::open(path)?;
        c.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")?;
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            c.execute_batch(&format!("BEGIN; {SCHEMA} PRAGMA user_version = 1; COMMIT;"))?;
        }
        let before = path.with_extension(format!("v{version}.db"));
        if (1..6).contains(&version) && !before.exists() {
            c.execute("VACUUM INTO ?1", [before.display().to_string()])?;
        }
        for (n, schema) in [(2, SCHEMA_2), (3, SCHEMA_3), (4, SCHEMA_4), (5, SCHEMA_5), (6, SCHEMA_6)] {
            if version < n {
                c.execute_batch(&format!("BEGIN; {schema} PRAGMA user_version = {n}; COMMIT;"))?;
            }
        }
        Ok(Db(Mutex::new(c)))
    }
    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn all<T>(&self, sql: &str, args: &[&dyn rusqlite::ToSql], f: fn(&Row) -> rusqlite::Result<T>) -> Result<Vec<T>> {
        let c = self.lock();
        let mut q = c.prepare_cached(sql)?;
        Ok(q.query_map(args, f)?.collect::<rusqlite::Result<_>>()?)
    }

    // ---- connections ----

    pub fn conns(&self) -> Result<Vec<Conn>> {
        self.all("SELECT * FROM connections ORDER BY id", &[], conn_row)
    }
    pub fn conn(&self, id: i64) -> Result<Option<Conn>> {
        Ok(self.all("SELECT * FROM connections WHERE id = ?1", &[&id], conn_row)?.pop())
    }
    /// Those in use, optionally only the ones that take a media type.
    pub fn active(&self, kind: Kind, media: Option<Media>) -> Result<Vec<Conn>> {
        Ok(self.conns()?.into_iter().filter(|c| c.enabled && c.kind == kind && media.is_none_or(|m| c.media.contains(&m))).collect())
    }
    pub fn save_conn(&self, c: &Conn) -> Result<i64> {
        let db = self.lock();
        let kind = conn::type_of(&c.type_id)?.kind.word();
        if c.id == 0 {
            db.execute("INSERT INTO connections (kind, type, name, label, enabled, media, settings, receives) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)", params![kind, c.type_id, c.name, c.label, c.enabled, text(&c.media), text(&c.settings.0), c.receives])?;
            return Ok(db.last_insert_rowid());
        }
        db.execute("UPDATE connections SET name = ?2, label = ?3, enabled = ?4, media = ?5, settings = ?6, receives = ?7, error = NULL WHERE id = ?1", params![c.id, c.name, c.label, c.enabled, text(&c.media), text(&c.settings.0), c.receives])?;
        db.execute("UPDATE deliveries SET name = ?2, label = ?3 WHERE library_id = ?1", params![c.id, c.name, c.label])?;
        Ok(c.id)
    }
    /// Returns whether that is news.
    pub fn set_health(&self, id: i64, error: Option<&str>) -> Result<bool> {
        let c = self.lock();
        let before: Option<Option<String>> = c.query_row("SELECT error FROM connections WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        c.execute("UPDATE connections SET error = ?2, checked_at = ?3 WHERE id = ?1", params![id, error, crate::now()])?;
        Ok(before.flatten().as_deref() != error)
    }

    // ---- items ----

    pub fn items(&self, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Item>> {
        self.all(&format!("SELECT * FROM items WHERE {filter}"), args, item_row)
    }
    pub fn item(&self, id: i64) -> Result<Option<Item>> {
        Ok(self.items("id = ?1", &[&id])?.pop())
    }
    pub fn add_item(&self, i: &Item, libraries: &[Conn]) -> Result<i64> {
        let mut c = self.lock();
        let t = c.transaction()?;
        t.execute(
            "INSERT INTO items (media, client_id, hashes, name, state, size, added_by, created_at, seen_at) VALUES (?1, ?2, ?3, ?4, 'downloading', ?5, ?6, ?7, ?7)",
            params![i.media.word(), i.client_id, text(&i.hashes), i.name, i.size as i64, i.added_by, crate::now()],
        )?;
        let id = t.last_insert_rowid();
        for l in libraries {
            t.execute("INSERT INTO deliveries (item_id, library_id, name, label) VALUES (?1, ?2, ?3, ?4)", params![id, l.id, l.name, l.label])?;
        }
        t.commit()?;
        Ok(id)
    }
    pub fn set_state(&self, id: i64, state: &str, error: Option<&str>) -> Result<()> {
        let done = (state == "done").then(crate::now);
        self.lock().execute("UPDATE items SET state = ?2, error = ?3, done_at = ?4, eta = NULL WHERE id = ?1", params![id, state, error, done])?;
        Ok(())
    }

    // ---- what libraries hold ----

    pub fn shelf(&self, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<ShelfRow>> {
        self.all(&format!("SELECT shelf.* FROM shelf JOIN connections c ON c.id = library_id AND c.enabled WHERE gone_at IS NULL AND {filter}"), args, shelf_row)
    }

    /// Every file of a download, also those that no work took.
    pub fn files(&self, item: i64) -> Result<Vec<WorkFile>> {
        Ok(json(self.lock().query_row("SELECT files FROM items WHERE id = ?1", [item], |r| r.get(0)).optional()?))
    }
    pub fn works(&self, item: i64) -> Result<Vec<WorkRow>> {
        self.all("SELECT * FROM works WHERE item_id = ?1 ORDER BY id", &[&item], work_row)
    }
    pub fn deliveries(&self, item: i64) -> Result<Vec<DeliveryRow>> {
        self.all("SELECT * FROM deliveries WHERE item_id = ?1 ORDER BY library_id", &[&item], delivery_row)
    }
}
