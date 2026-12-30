//! Follows downloads and carries them on: find out what they are, ask when unsure, deliver.

use crate::api::App;
use crate::conn::{Client, Delivery, Event, Kind, Library, Message, Open, Query, Remote, Took};
use crate::db::{self, Item, WorkRow};
use crate::matcher::{self, Candidate};
use crate::media::{self, Media, Meta, Work};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::params;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;
use tracing::{info, warn};

impl App {
    /// Opens a connection, or returns the one that is open.
    pub fn open(&self, id: i64) -> Result<Open> {
        if let Some(o) = self.open.lock().unwrap().get(&id) {
            return Ok(o.clone());
        }
        let c = self.db.conn(id)?.context("This connection was removed.")?;
        let o = (crate::conn::type_of(&c.type_id)?.open)(&c.settings, &self.http)?;
        self.open.lock().unwrap().insert(id, o.clone());
        Ok(o)
    }
    pub fn client(&self, id: i64) -> Result<Arc<dyn Client>> {
        if let Open::Client(c) = self.open(id)? { Ok(c) } else { bail!("This connection is not a download client.") }
    }
    pub fn library(&self, id: i64) -> Result<Arc<dyn Library>> {
        if let Open::Library(c) = self.open(id)? { Ok(c) } else { bail!("This connection is not a library.") }
    }

    fn health(&self, id: i64, r: &Result<impl Sized>) {
        let error = r.as_ref().err().map(|e| format!("{e:#}"));
        if let Ok(true) = self.db.set_health(id, error.as_deref()) {
            if let Some(e) = &error {
                warn!("connection {id}: {e}");
            }
            self.changed();
        }
    }

    pub fn notify(self: &Arc<Self>, event: Event, item: i64, title: String, text: String) {
        let app = self.clone();
        tokio::spawn(async move {
            let link = app.public_url.as_ref().map(|u| format!("{u}/items/{item}"));
            let m = Message { event, title, text, link, item };
            for c in app.db.active(Kind::Notifier, None).unwrap_or_default() {
                if let Ok(Open::Notifier(n)) = app.open(c.id) && n.wants(event) {
                    app.health(c.id, &n.send(&m).await);
                }
            }
        });
    }

    /// Asks every lookup that knows this media type. Lookups that fail are noted and left out.
    pub async fn search(&self, q: &Query) -> Vec<(String, Meta)> {
        let mut all = self.db.active(Kind::Lookup, Some(q.media)).unwrap_or_default();
        // Between equal answers, a lookup that is only about this type knows better.
        all.sort_by_key(|c| crate::conn::TYPES.iter().find(|t| t.id == c.type_id).map_or(9, |t| t.media.len()));
        let asked = all.into_iter().map(|c| async move {
            let Ok(Open::Lookup(l)) = self.open(c.id) else { return vec![] };
            let found = tokio::time::timeout(Duration::from_secs(20), l.search(q)).await.unwrap_or_else(|_| bail!("{} took too long to answer.", c.name));
            self.health(c.id, &found);
            found.unwrap_or_default().into_iter().map(|mut m| {
                // “Batman Vol. 3” is what a series of comics is called.
                if q.media != Media::Comic {
                    media::unnumber(&mut m);
                }
                (c.name.clone(), m)
            }).collect()
        });
        futures_util::future::join_all(asked).await.into_iter().flatten().collect()
    }

    /// Where files wait that a library only hands out over the network.
    pub fn scratch(&self, item: i64) -> PathBuf {
        self.data.join("carry").join(item.to_string())
    }

    /// Starts work on an item unless it is being worked on. Returns whether it started.
    pub fn start(self: &Arc<Self>, id: i64) -> bool {
        if !self.running.lock().unwrap().insert(id) {
            return false;
        }
        let app = self.clone();
        tokio::spawn(async move {
            let _one_of_two = app.slots.acquire().await;
            if let Err(e) = work_on(&app, id).await {
                let text = format!("{e:#}");
                warn!("item {id}: {text}");
                let _ = app.db.set_state(id, "failed", Some(&text));
                let name = app.db.item(id).ok().flatten().map_or(String::new(), |i| i.name);
                app.notify(Event::Failed, id, format!("{name} did not arrive"), text);
            }
            app.running.lock().unwrap().remove(&id);
            app.changed();
        });
        true
    }
}

pub async fn run(app: Arc<App>) {
    // Whatever a restart interrupted.
    for i in app.db.items("state IN ('checking', 'delivering')", &[]).unwrap_or_default() {
        app.start(i.id);
    }
    let mut last_look = tokio::time::Instant::now();
    let mut last_check = tokio::time::Instant::now() - Duration::from_secs(3600);
    loop {
        if let Err(e) = follow(&app).await {
            warn!("following downloads: {e:#}");
        }
        if last_look.elapsed() > Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 30 }) {
            last_look = tokio::time::Instant::now();
            // Moves that wait for an app to finish with its copy.
            for i in app.db.items("state = 'delivering' AND moves", &[]).unwrap_or_default() {
                app.start(i.id);
            }
        }
        if last_check.elapsed() > Duration::from_secs(900) {
            last_check = tokio::time::Instant::now();
            tokio::spawn(check_libraries(app.clone()));
        }
        let _ = tokio::time::timeout(Duration::from_secs(4), app.wake.notified()).await;
    }
}

/// Clients are checked by using them and lookups are other people's servers, so only libraries.
async fn check_libraries(app: Arc<App>) {
    for c in app.db.active(Kind::Library, None).unwrap_or_default() {
        let r = match app.open(c.id) {
            Ok(o) => tokio::time::timeout(Duration::from_secs(30), o.test()).await.unwrap_or_else(|_| Err(anyhow::anyhow!("It took too long to answer."))),
            Err(e) => Err(e),
        };
        app.health(c.id, &r);
    }
}

async fn follow(app: &Arc<App>) -> Result<()> {
    let items = app.db.items("state IN ('downloading', 'gone')", &[])?;
    let mut clients: Vec<i64> = items.iter().filter_map(|i| i.client_id).collect();
    clients.sort_unstable();
    clients.dedup();
    for id in clients {
        let list = match app.client(id) {
            Ok(c) => c.list().await,
            Err(e) => Err(e),
        };
        app.health(id, &list);
        let Ok(list) = list else { continue };
        for i in items.iter().filter(|i| i.client_id == Some(id)) {
            let found = list.iter().find(|r| r.hashes.iter().any(|h| i.hashes.contains(h)));
            update(app, i, found)?;
        }
    }
    Ok(())
}

fn update(app: &Arc<App>, i: &Item, found: Option<&Remote>) -> Result<()> {
    let Some(r) = found else {
        // A new torrent can take a moment to appear.
        if i.state != "gone" && i.seen_at < crate::now() - 60_000 {
            app.db.set_state(i.id, "gone", Some("The download client no longer has this torrent."))?;
            app.changed();
        }
        return Ok(());
    };
    let state = if r.done { "checking" } else { "downloading" };
    let news = (r.progress - i.progress).abs() > 0.001 || r.eta != i.eta || r.error != i.error || i.state != state || r.size != i.size;
    // A magnet link may only get its real name now.
    app.db.lock().execute(
        "UPDATE items SET state = ?2, progress = ?3, size = ?4, eta = ?5, error = ?6, root = ?7, seen_at = ?8, name = ?9 WHERE id = ?1 AND state IN ('downloading', 'gone')",
        params![i.id, state, r.progress, r.size as i64, r.eta, r.error, r.root.display().to_string(), crate::now(), if r.name.is_empty() { &i.name } else { &r.name }],
    )?;
    if r.done {
        app.start(i.id);
    }
    if news {
        app.changed();
    }
    Ok(())
}

async fn work_on(app: &Arc<App>, id: i64) -> Result<()> {
    let Some(item) = app.db.item(id)? else { return Ok(()) };
    if app.db.works(id)?.is_empty() {
        app.db.set_state(id, "checking", None)?;
        app.changed();
        identify(app, &item).await?;
    }
    let mut works = app.db.works(id)?;
    if works.iter().any(|w| w.state == "unknown") {
        crate::shelf::resolve(app, &item, &works).await?;
        works = app.db.works(id)?;
    }
    let open: Vec<_> = works.iter().filter(|w| w.state == "asking").collect();
    if let Some(first) = open.first() {
        app.db.set_state(id, "review", None)?;
        let title = if open.len() == 1 { format!("Which {} is “{}”?", item.media.word(), first.name) } else { format!("{} needs {} answers", item.name, open.len()) };
        // Someone who sorts a library is looking at Porterr, and may have sent a hundred of these.
        if item.from_library.is_none() {
            app.notify(Event::Ask, id, title, "Porterr isn’t sure what this is. Open it to choose.".into());
        }
        return Ok(());
    }
    deliver(app, &item, &works).await
}

async fn identify(app: &Arc<App>, item: &Item) -> Result<()> {
    let client = app.client(item.client_id.context("The download client was removed.")?)?;
    let hash = item.hashes.first().context("no hash")?;
    // v2 torrents go by a shortened hash, so use the one the client itself gives.
    let remote = client.list().await?.into_iter().find(|r| r.hashes.iter().any(|h| item.hashes.contains(h))).context("The download client no longer has this torrent.")?;
    let files = client.files(remote.hashes.first().unwrap_or(hash)).await?;
    let root = remote.root.clone();
    let found = media::works(&item.name, &files, item.media);
    ensure!(!found.is_empty(), "There are no {} files in this download.", item.media.word());
    let sample = crate::deliver::inside(&root, &found[0].files[0].path)?;
    ensure!(sample.is_file(), "Porterr can’t see {}. Check the download folders in the settings of the download client, and that they are mounted.", sample.display());
    let all: Vec<media::WorkFile> = files.iter().map(|(path, size)| media::WorkFile { path: path.clone(), size: *size }).collect();
    app.db.lock().execute("UPDATE items SET root = ?2, files = ?3 WHERE id = ?1", params![item.id, root.display().to_string(), db::text(&all)])?;

    let alone = found.len() == 1;
    let mut rows = vec![];
    for w in found {
        let (r, copy) = (root.clone(), w.clone());
        let tags = tokio::task::spawn_blocking(move || media::tags(&r, &copy)).await?;
        let to: Vec<i64> = app.db.deliveries(item.id)?.iter().map(|d| d.library_id).collect();
        let (meta, candidates) = match item.preset.clone().filter(|_| alone) {
            Some(m) => (Some(m), vec![]),
            None => {
                let candidates = recognise(app, item.media, names(item.media, std::iter::once(&w.name).chain(alone.then_some(&item.name))), tags.as_ref()).await;
                let sure = matcher::sure(&candidates).map(|c| c.meta.clone()).or_else(|| same_place(app, &to, item.media, &w, &candidates));
                (sure, candidates)
            }
        };
        info!("item {}: “{}” is {}", item.id, w.name, meta.as_ref().map_or("unclear".into(), |m| format!("“{}”", m.title)));
        rows.push((w, meta, candidates));
    }
    let mut c = app.db.lock();
    let t = c.transaction()?;
    for (w, meta, candidates) in rows {
        let state = if meta.is_some() { "set" } else { "asking" };
        t.execute("INSERT INTO works (item_id, name, files, candidates, meta, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![item.id, w.name, db::text(&w.files), db::text(&candidates), meta.map(|m| db::text(&m)), state])?;
    }
    t.commit()?;
    Ok(())
}

/// The best candidate, if every library would put the files in the same place for its namesakes.
pub fn same_place(app: &App, to: &[i64], media: Media, w: &Work, candidates: &[Candidate]) -> Option<Meta> {
    let (first, rivals) = matcher::namesakes(candidates)?;
    for id in to {
        let library = app.library(*id).ok()?;
        let paths = library.preview(w, first, media).ok()?;
        if !rivals.iter().all(|r| library.preview(w, r, media).is_ok_and(|p| p == paths)) {
            return None;
        }
    }
    Some(first.clone())
}

/// Every way to read the names a download goes by.
fn names<'a>(media: Media, all: impl Iterator<Item = &'a String>) -> Vec<Meta> {
    let mut names = vec![];
    for n in all {
        if media == Media::Comic {
            names.push(Meta { title: media::comic(n).title, ..Meta::default() });
            names.push(media::readings(n).remove(0));
        } else {
            names.extend(media::readings(n));
        }
    }
    names
}

/// Asks the lookups about what the tags and the names say, and ranks the answers.
pub async fn recognise(app: &App, media: Media, mut names: Vec<Meta>, tags: Option<&Meta>) -> Vec<Candidate> {
    names.retain(|m| !media::plain(&m.title).is_empty());
    names.dedup();
    let mut found = vec![];
    // The tags first, then the likeliest readings of the name.
    let mut asked: Vec<(String, String)> = vec![];
    for m in tags.into_iter().chain(&names).take(4) {
        let q = Query { title: m.title.clone(), author: if media == Media::Comic { String::new() } else { m.authors.first().cloned().unwrap_or_default() }, media };
        let key = (media::plain(&q.title), media::plain(&q.author));
        if asked.contains(&key) {
            continue;
        }
        asked.push(key);
        found.extend(app.search(&q).await);
        if matcher::sure(&matcher::rank(found.clone(), tags, &names, media)).is_some() {
            break;
        }
    }
    matcher::rank(found, tags, &names, media)
}

async fn deliver(app: &Arc<App>, item: &Item, works: &[WorkRow]) -> Result<()> {
    let mut works: Vec<(&WorkRow, Work, &Meta)> = works.iter().filter(|w| w.state == "set").filter_map(|w| Some((w, Work { name: w.name.clone(), files: w.files.clone() }, w.meta.as_ref()?))).collect();
    if works.is_empty() {
        app.db.set_state(item.id, "done", None)?;
        return Ok(());
    }
    app.db.set_state(item.id, "delivering", None)?;
    let item = app.db.item(item.id)?.context("The item was removed.")?;
    let scratch = app.scratch(item.id);
    let root = match item.from_library {
        None => PathBuf::from(item.root.as_deref().context("Porterr doesn’t know where the files are.")?),
        Some(from) => {
            let (library, mut root) = (app.library(from)?, PathBuf::new());
            for (_, w, _) in &mut works {
                root = library.fetch(w, &scratch).await?;
                // An app may not say how large its files are.
                for f in w.files.iter_mut().filter(|f| f.size == 0) {
                    f.size = std::fs::metadata(crate::deliver::inside(&root, &f.path)?).map_or(0, |m| m.len());
                }
            }
            root
        }
    };
    for d in app.db.deliveries(item.id)?.into_iter().filter(|d| d.state != "done") {
        if app.library(d.library_id).is_ok_and(|l| l.asks(item.media)) && works.iter().any(|(w, ..)| !d.picks.contains_key(&w.id.to_string())) {
            listen(app, &item, &root, &works).await?;
            app.db.lock().execute("UPDATE deliveries SET state = 'asking', progress = 0, error = NULL, conflict = 0 WHERE id = ?1", [d.id])?;
            continue;
        }
        let replace = app.replace.lock().unwrap().remove(&d.id);
        app.db.lock().execute("UPDATE deliveries SET state = 'copying', progress = 0, error = NULL, conflict = 0 WHERE id = ?1", [d.id])?;
        app.changed();
        let result = deliver_to(app, &item, &root, &works, &d, replace).await;
        let c = app.db.lock();
        match &result {
            Ok(note) => c.execute("UPDATE deliveries SET state = 'done', progress = 1, error = ?2, done_at = ?3 WHERE id = ?1", params![d.id, note, crate::now()])?,
            Err(e) => c.execute("UPDATE deliveries SET state = 'failed', error = ?2, conflict = ?3 WHERE id = ?1", params![d.id, format!("{e:#}"), e.chain().any(|c| c.is::<crate::deliver::Conflict>())])?,
        };
        drop(c);
        app.changed();
    }
    let all = app.db.deliveries(item.id)?;
    let title = match works.as_slice() {
        [(_, _, m)] => m.title.clone(),
        _ => item.name.clone(),
    };
    let failed: Vec<_> = all.iter().filter(|d| d.state == "failed").collect();
    if let Some(first) = failed.first() {
        app.db.set_state(item.id, "failed", None)?;
        app.notify(Event::Failed, item.id, format!("{title} did not reach {}", failed.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ")), first.error.clone().unwrap_or_default());
    } else if let Some(d) = all.iter().find(|d| d.state == "asking") {
        app.db.set_state(item.id, "review", None)?;
        if item.from_library.is_none() {
            app.notify(Event::Ask, item.id, format!("Which e-book does “{title}” belong to?"), format!("{} adds the recording to an e-book. Open it to choose.", d.name));
        }
    } else {
        let mut note = None;
        if item.moves {
            // Tandem looks at a recording for a while, and may turn it down in the end.
            for d in &all {
                let library = app.library(d.library_id)?;
                for pick in d.picks.values().flatten() {
                    match library.took(pick).await {
                        Ok(Took::Yes) => {}
                        Ok(Took::No(why)) => bail!("{} couldn’t use the recording, so the originals are still there. It says: {why} Settle it in {} and try again, or remove this from Porterr and start over.", d.name, d.name),
                        // Asked again after a while, without keeping others from their turn.
                        Ok(Took::NotYet) => return Ok(()),
                        Err(e) => {
                            warn!("item {}: {e:#}", item.id);
                            return Ok(());
                        }
                    }
                }
            }
            note = crate::shelf::clear(app, &item, &root, &works).await.context("Every copy arrived, but the originals are still there")?;
        }
        if item.from_library.is_some() {
            let _ = std::fs::remove_dir_all(&scratch);
        }
        app.db.set_state(item.id, "done", note.as_deref())?;
        info!("item {}: delivered “{title}”", item.id);
        let changed: Vec<i64> = all.iter().map(|d| d.library_id).chain(item.from_library.filter(|_| item.moves)).collect();
        app.read_again(changed.iter().copied());
        // Once more when the apps have had time to notice.
        app.read_later(changed, &[240]);
        if item.from_library.is_some() {
            return Ok(());
        }
        app.notify(Event::Delivered, item.id, title, format!("Delivered to {}", all.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    Ok(())
}

/// Finds out what the parts of each audiobook are, for a person to check.
async fn listen(app: &Arc<App>, item: &Item, root: &std::path::Path, works: &[(&WorkRow, Work, &Meta)]) -> Result<()> {
    let every: Vec<Work> = app.db.works(item.id)?.into_iter().map(|w| Work { name: w.meta.map_or(w.name, |m| m.title), files: w.files }).collect();
    let all = app.db.files(item.id)?;
    for (row, work, _) in works.iter().filter(|(r, ..)| r.recording.is_none()) {
        let (root, work, all, mut others) = (root.to_owned(), work.clone(), all.clone(), every.clone());
        others.retain(|o| o.files.first() != work.files.first());
        let r = tokio::task::spawn_blocking(move || crate::recording::read(&root, &work, &all, &others.iter().collect::<Vec<_>>())).await?;
        app.db.lock().execute("UPDATE works SET recording = ?2 WHERE id = ?1", params![row.id, db::text(&r)])?;
    }
    Ok(())
}

/// Returns a note when everything arrived but the app could not be told.
async fn deliver_to(app: &Arc<App>, item: &Item, root: &std::path::Path, works: &[(&WorkRow, Work, &Meta)], d: &db::DeliveryRow, replace: bool) -> Result<Option<String>> {
    let library = app.library(d.library_id)?;
    let todo: Vec<_> = works.iter().filter(|(row, ..)| !d.paths.contains_key(&row.id.to_string())).collect();
    let mut total = 0;
    let all = app.db.files(item.id)?;
    let size = |f: &String| all.iter().chain(works.iter().flat_map(|(_, w, _)| &w.files)).find(|x| x.path == *f).map_or(0, |x| x.size);
    let picked = |row: &WorkRow| d.picks.get(&row.id.to_string());
    for (row, w, m) in &todo {
        total += match picked(row) {
            None => library.size(w, m, item.media)?,
            Some(p) => p.iter().flat_map(|p| &p.files).map(size).sum(),
        };
    }
    let (copied, told) = (AtomicU64::new(0), AtomicI64::new(0));
    let (a, id) = (app.clone(), d.id);
    let progress: crate::deliver::Progress = Arc::new(move |n| {
        let at = copied.fetch_add(n, Ordering::Relaxed) + n;
        let now = crate::now();
        if now - told.load(Ordering::Relaxed) > 700 {
            told.store(now, Ordering::Relaxed);
            let _ = a.db.lock().execute("UPDATE deliveries SET progress = ?2 WHERE id = ?1", params![id, (at as f64 / total.max(1) as f64).min(1.0)]);
            a.changed();
        }
    });
    let mut paths = d.paths.clone();
    for (row, w, m) in todo {
        let went = match picked(row) {
            // Left out by a person.
            Some(None) => vec![],
            p => library.deliver(Delivery { root, work: w, meta: m, media: item.media, pick: p.and_then(Option::as_ref), replace, progress: progress.clone() }).await?,
        };
        paths.insert(row.id.to_string(), went);
        app.db.lock().execute("UPDATE deliveries SET paths = ?2 WHERE id = ?1", params![d.id, db::text(&paths)])?;
    }
    let all: Vec<String> = paths.into_values().flatten().collect();
    let told = library.after(&all).await;
    app.health(d.library_id, &told);
    Ok(told.err().map(|e| format!("The files are there, but the scan didn’t start: {e:#}")))
}
