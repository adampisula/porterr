//! What the libraries hold already, and carrying it from one to another. Reading a library changes
//! nothing in it. Sending something makes an item, which then goes the way a download goes.

use crate::api::App;
use crate::art::{self, Found, Places};
use crate::conn::{Kind, Library};
use crate::db::{self, Conn, DeliveryRow, Item, ShelfRow, WorkRow};
use crate::deliver;
use crate::engine;
use crate::matcher;
use crate::media::{self, Media, Meta, Work};
use anyhow::{Context, Result, ensure};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tracing::{info, warn};

#[derive(Default)]
pub struct Shelf {
    /// Libraries that have to be read again.
    dirty: Mutex<BTreeSet<i64>>,
    reading: Mutex<Option<i64>>,
    errors: Mutex<HashMap<i64, String>>,
    /// Goes up with every change, so that browsers know when to fetch the list again.
    version: AtomicU64,
    wake: Notify,
}

impl App {
    /// Has libraries read again, soon.
    pub fn read_again(&self, libraries: impl IntoIterator<Item = i64>) {
        self.shelf.dirty.lock().unwrap().extend(libraries);
        self.shelf.wake.notify_one();
    }
    /// Reads them after so many seconds each, when an app was told to look for something.
    pub fn read_later(self: &Arc<Self>, libraries: Vec<i64>, seconds: &'static [u64]) {
        let app = self.clone();
        tokio::spawn(async move {
            for s in seconds {
                tokio::time::sleep(Duration::from_secs(*s)).await;
                app.read_again(libraries.iter().copied());
            }
        });
    }
    pub fn read_all(&self) {
        self.read_again(self.db.active(Kind::Library, None).unwrap_or_default().into_iter().map(|c| c.id));
    }
    /// Where small copies of covers are kept.
    pub fn covers(&self) -> PathBuf {
        self.data.join("covers")
    }
    pub fn shelf_changed(&self) {
        self.shelf.version.fetch_add(1, Ordering::Relaxed);
        self.changed();
    }
    pub fn shelf_state(&self) -> Result<Value> {
        let left: i64 = self.db.lock().query_row("SELECT COUNT(*) FROM shelf JOIN connections c ON c.id = library_id AND c.enabled WHERE state = 'new' AND gone_at IS NULL", [], |r| r.get(0))?;
        let mut reading = self.shelf.dirty.lock().unwrap().clone();
        reading.extend(*self.shelf.reading.lock().unwrap());
        Ok(json!({ "version": self.shelf.version.load(Ordering::Relaxed), "reading": reading, "left": left, "errors": *self.shelf.errors.lock().unwrap() }))
    }
}

pub async fn run(app: Arc<App>) {
    app.read_all();
    loop {
        let next = app.shelf.dirty.lock().unwrap().pop_first();
        if let Some(id) = next {
            *app.shelf.reading.lock().unwrap() = Some(id);
            app.changed();
            let r = tokio::time::timeout(Duration::from_secs(600), read(&app, id)).await.unwrap_or_else(|_| Err(anyhow::anyhow!("Reading it took too long.")));
            *app.shelf.reading.lock().unwrap() = None;
            match r {
                Ok(()) => _ = app.shelf.errors.lock().unwrap().remove(&id),
                Err(e) => {
                    warn!("library {id}: {e:#}");
                    app.shelf.errors.lock().unwrap().insert(id, format!("{e:#}"));
                }
            }
            app.shelf_changed();
            continue;
        }
        match covers(&app).await {
            Ok(true) => {
                app.shelf_changed();
                continue;
            }
            Ok(false) => {}
            Err(e) => warn!("covers: {e:#}"),
        }
        // One at a time, to go easy on the lookups.
        if let Some(row) = app.db.shelf("state = 'new' ORDER BY shelf.id LIMIT 1", &[]).ok().and_then(|mut r| r.pop()) {
            if let Err(e) = learn(&app, &row).await {
                warn!("“{}”: {e:#}", row.name);
                let _ = app.db.lock().execute("UPDATE shelf SET state = 'unsure' WHERE id = ?1 AND state = 'new'", [row.id]);
            }
            app.shelf_changed();
            continue;
        }
        if tokio::time::timeout(Duration::from_secs(6 * 3600), app.shelf.wake.notified()).await.is_err() {
            app.read_all();
            crate::assist::tidy_up(&app).await;
        }
    }
}

/// Lists a library and updates what Porterr knows about it.
async fn read(app: &Arc<App>, id: i64) -> Result<()> {
    let Some(conn) = app.db.conn(id)?.filter(|c| c.enabled && c.kind == Kind::Library) else { return Ok(()) };
    let library = app.library(id)?;
    let folder = library.folder().map(PathBuf::from);
    // A library inside this one lists its own.
    let mut skip = vec![];
    for o in app.db.conns()?.iter().filter(|o| o.id != id && o.kind == Kind::Library) {
        if let (Ok(o), Some(f)) = (app.library(o.id), &folder) {
            skip.extend(o.folder().filter(|p| *p != f && p.starts_with(f)).map(PathBuf::from));
        }
    }
    // What Porterr sends there is a choice. What is there already shows whatever was chosen, unless
    // another library in the same folder is for it.
    let mut kinds = crate::conn::type_of(&conn.type_id)?.media.to_vec();
    if let Some(f) = &folder {
        for o in app.db.active(Kind::Library, None)?.iter().filter(|o| o.id != id && app.library(o.id).is_ok_and(|l| l.folder() == Some(f))) {
            kinds.retain(|m| conn.media.contains(m) || !o.media.contains(m) && (conn.id < o.id || !crate::conn::type_of(&o.type_id).is_ok_and(|t| t.media.contains(m))));
        }
    }
    let held = library.list(&kinds, &conn.media, &skip).await?;
    let known = delivered(app, id)?;
    let now = crate::now();
    let mut c = app.db.lock();
    let t = c.transaction()?;
    let mut before: HashMap<(String, String), (i64, String, String)> = {
        let mut q = t.prepare("SELECT media, key, id, state, COALESCE(json_extract(files, '$[0].path'), '') FROM shelf WHERE library_id = ?1")?;
        q.query_map([id], |r| Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?, r.get(4)?))))?.collect::<rusqlite::Result<_>>()?
    };
    let keys: HashSet<(&str, &str)> = held.iter().map(|h| (h.shelved.media.word(), h.shelved.key.as_str())).collect();
    for h in &held {
        let (w, media) = (&h.shelved.work, h.shelved.media);
        let size: u64 = w.files.iter().map(|f| f.size).sum();
        let said = h.meta.clone().or_else(|| w.files.iter().find_map(|f| known.get(&folder.as_ref()?.join(&f.path).display().to_string())).cloned());
        // Files that Porterr moved are what they were, under another key.
        let moved = || {
            let (k, _) = before.iter().find(|((m, k), (_, _, first))| m == media.word() && !keys.contains(&(m.as_str(), k.as_str())) && w.files.iter().any(|f| f.path == *first))?;
            Some(k.clone())
        };
        let key = (media.word().to_owned(), h.shelved.key.clone());
        let key = if before.contains_key(&key) { key } else { moved().unwrap_or(key) };
        let row = match before.remove(&key) {
            Some((row, state, _)) => {
                t.execute("UPDATE shelf SET name = ?2, files = ?3, size = ?4, shown = COALESCE(?5, shown), unseen = ?6, sound = ?7, key = ?8, gone_at = NULL WHERE id = ?1", params![row, w.name, db::text(&w.files), size as i64, h.shown.as_ref().map(db::text), h.unseen, h.sound.as_ref().map(db::text), h.shelved.key])?;
                look(&t, row, &h.cover)?;
                if state == "set" && h.meta.is_none() {
                    continue;
                }
                row
            }
            None => {
                let guess = media::guess(w, media);
                t.execute("INSERT INTO shelf (library_id, media, key, name, files, size, meta, state, shown, unseen, sound) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'new', ?8, ?9, ?10)", params![id, media.word(), h.shelved.key, w.name, db::text(&w.files), size as i64, db::text(&guess), h.shown.as_ref().map(db::text), h.unseen, h.sound.as_ref().map(db::text)])?;
                let row = t.last_insert_rowid();
                look(&t, row, &h.cover)?;
                row
            }
        };
        if let Some(m) = said {
            t.execute("UPDATE shelf SET meta = ?2, state = 'set' WHERE id = ?1", params![row, db::text(&m)])?;
        }
    }
    // Kept for a while, since a share that isn't mounted looks like an empty library.
    for (row, ..) in before.into_values() {
        t.execute("UPDATE shelf SET gone_at = COALESCE(gone_at, ?2) WHERE id = ?1", params![row, now])?;
    }
    t.execute("DELETE FROM shelf WHERE gone_at < ?1", [now - 30 * 86_400_000])?;
    t.commit()?;
    let used: HashSet<String> = c.prepare("SELECT DISTINCT art FROM shelf")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    drop(c);
    for f in std::fs::read_dir(app.covers()).into_iter().flatten().flatten() {
        if !used.contains(&*f.file_name().to_string_lossy()) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    let count = |m: Media| Some(held.iter().filter(|h| h.shelved.media == m).count()).filter(|n| *n > 0).map(|n| format!("{n} {}{}", m.word(), if n == 1 { "" } else { "s" }));
    let counts: Vec<String> = media::ALL.iter().filter_map(|m| count(*m)).collect();
    info!("{} holds {}", conn.name, if counts.is_empty() { "nothing".to_owned() } else { counts.join(", ") });
    Ok(())
}

/// Notes where a cover may be, and whether Porterr has to look there again.
fn look(c: &rusqlite::Connection, row: i64, at: &Places) -> rusqlite::Result<usize> {
    c.execute(
        "UPDATE shelf SET art_at = ?2, art = CASE WHEN ?4 THEN art ELSE '' END, art_tag = CASE WHEN ?4 THEN art_tag ELSE '' END, art_due = ?4 AND (?3 = '' OR ?3 != art_tag) WHERE id = ?1",
        params![row, db::text(at), at.tag, !at.at.is_empty()],
    )
}

/// Gets the next few covers. Returns whether there were any to get.
async fn covers(app: &Arc<App>) -> Result<bool> {
    let due = app.db.shelf("art_due ORDER BY shelf.id LIMIT 12", &[])?;
    for r in &due {
        let had = if r.art.is_empty() || !app.covers().join(&r.art).is_file() { "" } else { &r.art_tag };
        match cover(app, r, had).await {
            Ok(Some((art, tag))) => app.db.lock().execute("UPDATE shelf SET art = ?2, art_tag = ?3, art_due = 0 WHERE id = ?1", params![r.id, art, tag])?,
            Ok(None) => app.db.lock().execute("UPDATE shelf SET art_due = 0 WHERE id = ?1", [r.id])?,
            // Tried again when the library is read the next time. Until then an older one will do.
            Err(e) => {
                warn!("the cover of “{}”: {e:#}", r.meta.title);
                app.db.lock().execute("UPDATE shelf SET art_due = 0 WHERE id = ?1", [r.id])?
            }
        };
    }
    Ok(!due.is_empty())
}
/// Its name and mark, or nothing when it is the one Porterr has. The name is empty when there is none.
async fn cover(app: &Arc<App>, r: &ShelfRow, had: &str) -> Result<Option<(String, String)>> {
    let library = app.library(r.library_id)?;
    let (bytes, tag) = match tokio::time::timeout(Duration::from_secs(60), library.cover(&r.art_at.at, had)).await.context("It took too long.")?? {
        Found::Same => return Ok(None),
        Found::None => return Ok(Some((String::new(), r.art_at.tag.clone()))),
        Found::New(b, tag) => (b, if r.art_at.tag.is_empty() { tag } else { r.art_at.tag.clone() }),
    };
    let folder = app.covers();
    let (title, kept) = (r.meta.title.clone(), tag.clone());
    tokio::task::spawn_blocking(move || {
        let small = match art::small(&bytes) {
            Ok(s) => s,
            // Looking again would not change that.
            Err(e) => {
                warn!("the cover of “{title}” can’t be shown: {e:#}");
                return Ok(Some((String::new(), kept)));
            }
        };
        let name = art::name(&small);
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join(&name), small).context("Porterr can’t keep covers in its folder")?;
        Ok(Some((name, kept)))
    }).await?
}

/// What Porterr itself put into a library, by path.
fn delivered(app: &App, library: i64) -> Result<HashMap<String, Meta>> {
    let c = app.db.lock();
    let mut q = c.prepare("SELECT d.paths, w.id, w.meta FROM deliveries d JOIN works w ON w.item_id = d.item_id WHERE d.library_id = ?1 AND w.meta IS NOT NULL ORDER BY w.id")?;
    let rows = q.query_map([library], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = HashMap::new();
    for (paths, work, meta) in rows {
        let (Ok(mut paths), Ok(meta)) = (serde_json::from_str::<BTreeMap<String, Vec<String>>>(&paths), serde_json::from_str::<Meta>(&meta)) else { continue };
        out.extend(paths.remove(&work.to_string()).unwrap_or_default().into_iter().map(|p| (p, meta.clone())));
    }
    Ok(out)
}

/// Works out what one thing in a library is.
async fn learn(app: &Arc<App>, row: &ShelfRow) -> Result<()> {
    let library = app.library(row.library_id)?;
    let root = library.folder().map(PathBuf::from);
    let work = Work { name: row.name.clone(), files: row.files.clone() };
    let copy = work.clone();
    let tags = tokio::task::spawn_blocking(move || media::tags(&root?, &copy)).await?;
    let mut names = media::shelf_readings(&work, row.media);
    names.extend(row.shown.iter().filter(|m| !m.authors.is_empty()).cloned());
    let candidates = engine::recognise(app, row.media, names, tags.as_ref()).await;
    // Other apps show what is written in the EPUB.
    let shown = row.shown.as_ref().or(tags.as_ref().filter(|_| row.media == Media::Book && work.files.iter().any(|f| media::ext(&f.path) == "epub") && library.corrects(&work, row.media).is_ok()));
    let sure = matcher::sure(&candidates).map(|c| &c.meta).or_else(|| matcher::namesakes(&candidates).map(|n| n.0));
    // A comic only needs its series, and here the folder and the files agree on that.
    let filed = row.media == Media::Comic && row.files.iter().all(|f| f.path.rsplit('/').nth(1).is_some_and(|d| media::plain(d) == media::plain(&row.name)));
    let state = if sure.is_some() { "sure" } else if filed { "set" } else { "unsure" };
    let meta = sure.or(tags.as_ref()).unwrap_or(&row.meta);
    app.db.lock().execute("UPDATE shelf SET meta = ?2, candidates = ?3, state = ?4, shown = ?5 WHERE id = ?1 AND state = 'new'", params![row.id, db::text(meta), db::text(&candidates), state, shown.map(db::text)])?;
    Ok(())
}

/// The same for every copy of one title, whichever library it is in.
pub fn group(media: Media, m: &Meta) -> String {
    let title = media::plain(&m.title);
    let title = ["the ", "a ", "an "].iter().find_map(|a| title.strip_prefix(a)).unwrap_or(&title);
    // Comics are series, and their lookups disagree on whom to name.
    let author = if media == Media::Comic { String::new() } else { m.authors.first().map(|a| media::plain(a)).unwrap_or_default() };
    format!("{}|{title}|{author}", media.word())
}

/// Which rows are one title for a person, whatever library they are in and whether they are read or
/// heard. Gives each row the id of the first one of its title.
pub fn titles(rows: &[ShelfRow]) -> Vec<i64> {
    let mut names: BTreeMap<(bool, String), BTreeMap<String, Vec<usize>>> = BTreeMap::new();
    for (n, r) in rows.iter().enumerate() {
        // Comics are series. The novel of the same name is something else.
        let comic = r.media == Media::Comic;
        let (head, tail) = if comic { (media::plain(&r.meta.title), String::new()) } else { media::bare(&r.meta.title) };
        names.entry((comic, head)).or_default().entry(tail).or_default().push(n);
    }
    let mut out: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let mut join = |mine: &[usize]| {
        let first = mine.iter().map(|n| rows[*n].id).min().unwrap_or_default();
        mine.iter().for_each(|n| out[*n] = first);
    };
    for ((comic, _), mut tails) in names {
        if comic {
            tails.values().for_each(|t| join(t));
            continue;
        }
        // “Dune: Book One in the Dune Chronicles” is “Dune”, unless there is a “Book Two” as well.
        let placed: Vec<String> = tails.keys().filter(|t| media::says_place(t)).cloned().collect();
        if let [one] = placed.as_slice() && let Some(more) = tails.remove(one) {
            tails.entry(String::new()).or_default().extend(more);
        }
        // “Sapiens” is “Sapiens: A Brief History of Humankind”, as long as that is the only one that
        // goes on, no library has both, and they aren’t different parts of a series.
        if tails.len() == 2 && let Some(short) = tails.remove("") {
            let place = |n: &usize| (rows[*n].library_id, rows[*n].media);
            let (tail, mut long) = tails.pop_first().expect("two");
            let other = |n: &usize, m: &usize| place(n) == place(m) || { let (a, b) = (&rows[*n].meta.number, &rows[*m].meta.number); !a.is_empty() && !b.is_empty() && a != b };
            if short.iter().any(|n| long.iter().any(|m| other(n, m))) {
                tails.insert(String::new(), short);
            } else {
                long.extend(short);
            }
            tails.insert(tail, long);
        }
        for same in tails.into_values() {
            let (known, unknown): (Vec<usize>, Vec<usize>) = same.into_iter().partition(|n| !rows[*n].meta.authors.is_empty());
            let mut by: Vec<Vec<usize>> = vec![];
            for n in known {
                match by.iter_mut().find(|b| b.iter().any(|m| matcher::share_author(&rows[*m].meta, &rows[n].meta))) {
                    Some(b) => b.push(n),
                    None => by.push(vec![n]),
                }
            }
            // Without an author it can only be told when there is one to choose from.
            match by.as_mut_slice() {
                [one] => one.extend(unknown),
                _ => by.push(unknown),
            }
            by.iter().for_each(|b| join(b));
        }
    }
    out
}

// ---- from one library to others ----

#[derive(Debug, Deserialize)]
pub struct Order {
    pub ids: Vec<i64>,
    pub to: Vec<i64>,
    #[serde(default)]
    pub moves: bool,
    /// Use the names as they are shown, instead of asking about unclear ones.
    #[serde(default)]
    pub trust: bool,
}

struct Plan {
    row: ShelfRow,
    /// Nothing when it has to be looked up or asked about first.
    meta: Option<Meta>,
    /// Where it goes: the library, and the paths there.
    to: Vec<(Conn, Vec<String>)>,
    /// Libraries that have it, so a copy would only double it.
    there: Vec<String>,
    /// Files that no library takes.
    stays: Vec<String>,
    /// Why it can't go.
    not: Option<String>,
}

fn plans(app: &App, o: &Order) -> Result<Vec<Plan>> {
    let all = app.db.shelf("1", &[])?;
    let held: HashSet<(i64, String)> = all.iter().map(|r| (r.library_id, group(r.media, &r.meta))).collect();
    let busy: HashSet<i64> = app.db.items("shelf_id IS NOT NULL AND state != 'done'", &[])?.iter().filter_map(|i| i.shelf_id).collect();
    let libraries: Vec<Conn> = app.db.active(Kind::Library, None)?.into_iter().filter(|c| o.to.contains(&c.id)).collect();
    let wanted: HashSet<i64> = o.ids.iter().copied().collect();
    all.into_iter().filter(|r| wanted.contains(&r.id)).map(|row| plan(app, o, row, &libraries, &held, &busy)).collect()
}

fn plan(app: &App, o: &Order, row: ShelfRow, libraries: &[Conn], held: &HashSet<(i64, String)>, busy: &HashSet<i64>) -> Result<Plan> {
    let mut fits: Vec<&Conn> = libraries.iter().filter(|c| if c.id == row.library_id { o.moves } else { c.media.contains(&row.media) }).collect();
    let mut there = vec![];
    if !o.moves {
        let g = group(row.media, &row.meta);
        fits.retain(|c| {
            let has = held.contains(&(c.id, g.clone()));
            if has {
                there.push(c.name.clone());
            }
            !has
        });
    }
    let work = Work { name: row.name.clone(), files: row.files.clone() };
    let ids: Vec<i64> = fits.iter().map(|c| c.id).collect();
    let meta = match row.state.as_str() {
        "set" => Some(row.meta.clone()),
        "sure" if matcher::sure(&row.candidates).is_some() => Some(row.meta.clone()),
        "sure" => engine::same_place(app, &ids, row.media, &work, &row.candidates),
        "new" => None,
        _ => o.trust.then(|| row.meta.clone()),
    };
    let mut p = Plan { row, meta, to: vec![], there, stays: vec![], not: None };
    if busy.contains(&p.row.id) {
        p.not = Some("It is on its way already.".into());
    } else if o.moves && p.row.sound.as_ref().is_some_and(|s| s.made) {
        p.not = Some("Tandem read this aloud itself, so it can be copied but not moved.".into());
    } else if fits.is_empty() {
        p.not = Some(if p.there.is_empty() { format!("None of these libraries takes {}s.", p.row.media.word()) } else { format!("{} has it already.", p.there.join(" and ")) });
    }
    let (mut taken, mut moved) = (HashSet::new(), false);
    for c in fits {
        let library = app.library(c.id)?;
        match library.takes(&work, p.meta.as_ref().unwrap_or(&p.row.meta), p.row.media) {
            Ok(files) => {
                let from = (c.id == p.row.library_id).then(|| library.folder().map(PathBuf::from)).flatten();
                moved |= files.iter().any(|(src, dst)| from.is_none() || from.as_ref().map(|f| f.join(src)) != *dst);
                p.to.push((c.clone(), library.preview(&work, p.meta.as_ref().unwrap_or(&p.row.meta), p.row.media)?));
                taken.extend(files.into_iter().map(|f| f.0));
            }
            Err(e) => p.not = p.not.take().or(Some(format!("{} can’t take it. {e:#}", c.name))),
        }
    }
    if p.not.is_none() && p.meta.is_some() && !moved {
        p.not = Some("It is in the right place already.".into());
    }
    p.stays = work.files.iter().map(|f| f.path.clone()).filter(|f| !taken.contains(f)).collect();
    Ok(p)
}

/// Where everything would go, for people to read first.
pub fn preview(app: &App, o: &Order) -> Result<Vec<Value>> {
    Ok(plans(app, o)?.into_iter().map(|p| {
        let to: Vec<_> = p.to.iter().map(|(c, paths)| json!({ "library_id": c.id, "name": c.name, "label": c.label, "paths": paths })).collect();
        json!({ "id": p.row.id, "media": p.row.media, "title": p.meta.as_ref().unwrap_or(&p.row.meta).title, "asks": p.meta.is_none(), "to": to, "there": p.there, "stays": p.stays, "not": p.not })
    }).collect())
}

/// Starts carrying. Returns how many went, and why others didn't.
pub fn send(app: &Arc<App>, o: &Order, by: &str) -> Result<Value> {
    let (mut ids, mut left) = (vec![], vec![]);
    for p in plans(app, o)? {
        if let Some(why) = p.not {
            left.push(json!({ "title": p.row.meta.title, "why": why }));
            continue;
        }
        let from = app.db.conn(p.row.library_id)?.context("This library was removed.")?;
        let (state, r, now) = (if p.meta.is_some() { "set" } else if p.row.state == "new" { "unknown" } else { "asking" }, &p.row, crate::now());
        let mut c = app.db.lock();
        let t = c.transaction()?;
        t.execute(
            "INSERT INTO items (media, hashes, name, state, progress, size, added_by, created_at, seen_at, from_library, from_name, shelf_id, moves) VALUES (?1, '[]', ?2, 'checking', 1, ?3, ?4, ?5, ?5, ?6, ?7, ?8, ?9)",
            params![r.media.word(), r.name, r.size as i64, by, now, from.id, from.name, r.id, o.moves],
        )?;
        let id = t.last_insert_rowid();
        t.execute("INSERT INTO works (item_id, name, files, candidates, meta, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![id, r.name, db::text(&r.files), db::text(&r.candidates), p.meta.as_ref().map(db::text), state])?;
        for (l, _) in &p.to {
            t.execute("INSERT INTO deliveries (item_id, library_id, name, label) VALUES (?1, ?2, ?3, ?4)", params![id, l.id, l.name, l.label])?;
        }
        t.commit()?;
        ids.push(id);
    }
    info!("{by} sends {} titles{}", ids.len(), if o.moves { " and removes the originals" } else { "" });
    ids.iter().for_each(|id| _ = app.start(*id));
    app.changed();
    Ok(json!({ "started": ids.len(), "left": left }))
}

/// Looks up works that were sent before Porterr knew what they are.
pub async fn resolve(app: &Arc<App>, item: &Item, works: &[WorkRow]) -> Result<()> {
    for w in works.iter().filter(|w| w.state == "unknown") {
        let library = app.library(item.from_library.context("no library")?)?;
        let (root, work) = (library.folder().map(PathBuf::from), Work { name: w.name.clone(), files: w.files.clone() });
        let copy = work.clone();
        let tags = tokio::task::spawn_blocking(move || media::tags(&root?, &copy)).await?;
        let candidates = engine::recognise(app, item.media, media::shelf_readings(&work, item.media), tags.as_ref()).await;
        let to: Vec<i64> = app.db.deliveries(item.id)?.iter().map(|d| d.library_id).collect();
        let meta = matcher::sure(&candidates).map(|c| c.meta.clone()).or_else(|| engine::same_place(app, &to, item.media, &work, &candidates));
        app.db.lock().execute("UPDATE works SET candidates = ?2, meta = ?3, state = ?4 WHERE id = ?1", params![w.id, db::text(&candidates), meta.as_ref().map(db::text), if meta.is_some() { "set" } else { "asking" }])?;
    }
    Ok(())
}

/// Deletes the originals of a move. What was compared with every copy goes, and nothing goes when one
/// of them differs. What an app took in where Porterr can't compare it is put aside, to be brought
/// back if need be. Returns a note about what stayed.
pub async fn clear(app: &Arc<App>, item: &Item, root: &std::path::Path, works: &[(&WorkRow, Work, &Meta)]) -> Result<Option<String>> {
    let source = app.library(item.from_library.context("no library")?)?;
    let targets: Vec<(Arc<dyn Library>, DeliveryRow)> = app.db.deliveries(item.id)?.into_iter().map(|d| {
        ensure!(d.state == "done", "Not every copy is there yet.");
        Ok((app.library(d.library_id)?, d))
    }).collect::<Result<_>>()?;
    ensure!(!targets.is_empty(), "It went nowhere, so nothing was deleted.");
    let (mut stayed, mut removed) = (vec![], vec![]);
    let mut aside = false;
    for (row, work, meta) in works {
        let mut copies: BTreeMap<String, Vec<Option<PathBuf>>> = BTreeMap::new();
        for (t, d) in &targets {
            // Only what a person picked was sent there, which may be nothing.
            let picked = t.asks(item.media).then(|| d.picks.get(&row.id.to_string()).cloned().flatten().map(|p| p.files).unwrap_or_default());
            for (from, to) in t.takes(work, meta, item.media)? {
                if picked.as_ref().is_none_or(|p| p.contains(&from)) {
                    copies.entry(from).or_default().push(to);
                }
            }
        }
        let unseen: HashSet<String> = copies.iter().filter(|(_, to)| to.iter().all(Option::is_none)).map(|(f, _)| f.clone()).collect();
        stayed.extend(work.files.iter().filter(|f| !copies.contains_key(&f.path)).map(|f| f.path.clone()));
        let from = root.to_owned();
        let gone = tokio::task::spawn_blocking(move || compared(&from, copies)).await??;
        let (sent, same): (Vec<String>, Vec<String>) = gone.into_iter().partition(|f| source.folder().is_some() && unseen.contains(f));
        source.remove(work, &same).await?;
        if !sent.is_empty() {
            let part = Work { name: work.name.clone(), files: work.files.iter().filter(|f| sent.contains(&f.path)).cloned().collect() };
            let to = targets.iter().map(|(_, d)| d.name.as_str()).collect::<Vec<_>>().join(" and ");
            crate::assist::put_aside(app, &*source, item, &part, &meta.title, &to).await?;
            aside = true;
        }
        removed.extend(same);
        removed.extend(sent);
    }
    if let Some(folder) = source.folder() {
        stayed.extend(deliver::leftovers(folder, &removed));
        stayed.sort();
        stayed.dedup();
        let paths: Vec<String> = removed.iter().map(|f| folder.join(f).display().to_string()).collect();
        if let Err(e) = source.after(&paths).await {
            warn!("item {}: {e:#}", item.id);
        }
    }
    let more = if stayed.len() > 3 { format!(" and {} more", stayed.len() - 3) } else { String::new() };
    let mut notes = vec![];
    if aside {
        notes.push("The originals can be brought back for 30 days, under Clean up.".to_owned());
    }
    if !stayed.is_empty() {
        notes.push(format!("Stayed behind, because it wasn’t copied: {}{more}", stayed.iter().take(3).cloned().collect::<Vec<_>>().join(", ")));
    }
    Ok((!notes.is_empty()).then(|| notes.join(" ")))
}

/// Which originals may be deleted. Fails when a copy is missing or differs.
fn compared(root: &std::path::Path, copies: BTreeMap<String, Vec<Option<PathBuf>>>) -> Result<Vec<String>> {
    let mut out = vec![];
    for (from, to) in copies {
        let src = deliver::inside(root, &from)?;
        // From an earlier try that got this far.
        if !src.exists() && to.iter().flatten().all(|d| d.is_file()) {
            continue;
        }
        let mut home = false;
        for dst in to.iter().flatten() {
            if deliver::same_file(&src, dst) {
                home = true;
            } else {
                ensure!(deliver::same_bytes(&src, dst)?, "{} is not the same as the original.", dst.display());
            }
        }
        // It already is where it should be, so there is no second copy to rely on.
        if !home {
            out.push(from);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_copies() {
        let m = |t: &str, a: &str| Meta { title: t.into(), authors: vec![a.into()], ..Meta::default() };
        assert_eq!(group(Media::Book, &m("The Dark Forest", "Cixin Liu")), group(Media::Book, &m("Dark Forest", "Cixin Liu")));
        assert_ne!(group(Media::Book, &m("Dune", "Frank Herbert")), group(Media::Book, &m("Dune", "Brian Herbert")));
        assert_ne!(group(Media::Book, &m("Dune", "Frank Herbert")), group(Media::Audiobook, &m("Dune", "Frank Herbert")));
        assert_eq!(group(Media::Comic, &m("Berserk", "A")), group(Media::Comic, &m("BERSERK", "B")));
    }
    #[test]
    fn combines_titles() {
        let r = |id: i64, library_id: i64, media: Media, t: &str, a: &str| ShelfRow {
            id, library_id, media, name: String::new(), files: vec![], size: 0, meta: Meta { title: t.into(), authors: Some(a.to_owned()).filter(|a| !a.is_empty()).into_iter().collect(), ..Meta::default() },
            candidates: vec![], state: "sure".into(), shown: None, unseen: false, art: String::new(), art_at: Places::default(), art_tag: String::new(), sound: None,
        };
        use Media::{Audiobook as A, Book as B, Comic as C};
        let go = |rows: &[ShelfRow]| titles(rows);
        assert_eq!(go(&[r(1, 1, B, "Dune", "Frank Herbert"), r(2, 1, A, "Dune", "Frank Herbert"), r(3, 2, A, "Dune (Unabridged)", "Herbert Frank"), r(4, 1, B, "Dune Messiah", "Frank Herbert"), r(5, 3, C, "Dune", "Frank Herbert"), r(6, 2, B, "dune", "")]), [1, 1, 1, 4, 5, 1]);
        assert_eq!(go(&[r(1, 1, B, "Emma", "Jane Austen"), r(2, 2, B, "Emma", "Ann Other"), r(3, 3, B, "Emma", "")]), [1, 2, 3], "the third could be either");
        assert_eq!(go(&[r(1, 1, B, "Sapiens", "Yuval Noah Harari"), r(2, 2, A, "Sapiens: A Brief History of Humankind", "Yuval Noah Harari")]), [1, 1]);
        assert_eq!(go(&[r(1, 1, B, "Dune: House Atreides", "Brian Herbert"), r(2, 1, B, "Dune: House Harkonnen", "Brian Herbert"), r(3, 2, B, "Dune", "Frank Herbert")]), [1, 2, 3]);
        assert_eq!(go(&[r(1, 1, B, "Dune", "Frank Herbert"), r(2, 1, B, "Dune: House Atreides", "Brian Herbert"), r(3, 2, A, "Dune: House Atreides", "Brian Herbert")]), [1, 2, 2]);
        assert_eq!(go(&[r(1, 1, B, "Dune", "Frank Herbert"), r(2, 2, A, "Dune: House Atreides", "Brian Herbert")]), [1, 2], "another author");
        let long = "Dune: Book One in the Dune Chronicles";
        assert_eq!(go(&[r(1, 1, B, "Dune", "Frank Herbert"), r(2, 1, B, "Dune: House Atreides", "Brian Herbert"), r(3, 1, B, long, "Frank Herbert")]), [1, 2, 1]);
        assert_eq!(go(&[r(1, 1, B, "Dawn", "A B"), r(2, 1, B, "Dawn: Book One of Night", "A B"), r(3, 1, B, "Dawn: Book Two of Night", "A B")]), [1, 2, 3], "they are two books");
        assert!(go(&[]).is_empty());
    }
    #[test]
    fn deletes_only_what_was_compared() {
        let d = tempfile::tempdir().unwrap();
        let p = |n: &str| d.path().join(n);
        for (n, t) in [("a", "one"), ("a2", "one"), ("b", "two"), ("b2", "twO")] {
            std::fs::write(p(n), t).unwrap();
        }
        let go = |v: &[(&str, &[&str])]| compared(d.path(), v.iter().map(|(f, t)| (f.to_string(), t.iter().map(|t| Some(p(t))).collect())).collect());
        assert_eq!(go(&[("a", &["a2"])]).unwrap(), ["a"]);
        assert!(go(&[("a", &["a2"]), ("b", &["b2"])]).is_err(), "one bad copy stops everything");
        assert!(go(&[("a", &["nope"])]).is_err() && go(&[("a", &["a2", "nope"])]).is_err());
        assert!(go(&[("a", &["a"])]).unwrap().is_empty(), "a file that is in place stays");
        std::fs::hard_link(p("a"), p("link")).unwrap();
        assert!(go(&[("a", &["link"])]).unwrap().is_empty());
    }
}
