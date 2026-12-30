//! Libraries that are folders. The apps differ in their default layout and in how they are told
//! that something new is there.

use super::{Delivery, Field, Held, Input, Kind, Library, Open, Settings, Type, field, send, send_cover};
use crate::art::{self, Found};
use crate::deliver;
use crate::media::{self, ALL, Media, Meta, Work, shelve};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FOLDER: Field = field("folder", "Folder", Input::Folder).hint("The folder this library reads").needed();
const AUDIO_LAYOUT: Field = field("audiobook_layout", "Layout for audiobooks", Input::Layout).default("{authors}/[{series}/][{number} - ]{title}/{file}.{ext}").only(Media::Audiobook);
const BOOK_LAYOUT: Field = field("book_layout", "Layout for books", Input::Layout).default("{series|title}/[{number:2} - ]{title}.{ext}").only(Media::Book);
const COMIC_LAYOUT: Field = field("comic_layout", "Layout for comics", Input::Layout).default("{series}/{series}[ Vol.{volume:2}][ Ch.{chapter:3}].{ext}").only(Media::Comic);
const SEEN_AS: Field = field("remote_folder", "The same folder in the app", Input::Text).hint("Only when the app sees it under another path");
const ADDRESS: Field = field("url", "Address", Input::Url).hint("Fill this in to have the app scan right after each delivery");

pub static AUDIOBOOKSHELF: Type = Type {
    kind: Kind::Library,
    id: "audiobookshelf",
    name: "Audiobookshelf",
    label: "ABS",
    about: "Audiobooks by author, series and title.",
    media: &[Media::Audiobook, Media::Book],
    fields: &[FOLDER, AUDIO_LAYOUT, BOOK_LAYOUT.default("{authors}/[{series}/][{number} - ]{title}/{title}.{ext}"), field("book_formats", "File types for books", Input::Text).default("epub, pdf, mobi, azw3").only(Media::Book), ADDRESS, field("key", "API key", Input::Secret).hint("Settings, API keys. It must belong to an admin"), field("library", "Library name", Input::Text).hint("Empty scans every library")],
    open: |s, http| open(s, http, App::Audiobookshelf),
};
pub static KAVITA: Type = Type {
    kind: Kind::Library,
    id: "kavita",
    name: "Kavita",
    label: "KAV",
    about: "Books and comics. Use one connection per Kavita library.",
    media: &[Media::Book, Media::Comic],
    fields: &[FOLDER, BOOK_LAYOUT, COMIC_LAYOUT, field("book_formats", "File types for books", Input::Text).default("epub, pdf").only(Media::Book), ADDRESS, field("key", "Auth key", Input::Secret).hint("From your Kavita account settings. It must belong to an admin"), SEEN_AS],
    open: |s, http| open(s, http, App::Kavita),
};
pub static STUMP: Type = Type {
    kind: Kind::Library,
    id: "stump",
    name: "Stump",
    label: "STU",
    about: "Books and comics, one folder per series.",
    media: &[Media::Book, Media::Comic],
    fields: &[FOLDER, BOOK_LAYOUT, COMIC_LAYOUT, field("book_formats", "File types for books", Input::Text).default("epub, pdf").only(Media::Book), ADDRESS, field("key", "API key", Input::Secret).hint("Settings, API keys. It needs the permission to scan libraries"), field("library", "Library name", Input::Text).hint("Empty scans every library")],
    open: |s, http| open(s, http, App::Stump),
};
pub static PLAIN: Type = Type {
    kind: Kind::Library,
    id: "folder",
    name: "Plain folder",
    label: "DIR",
    about: "Any other app that watches a folder, with a layout of your own.",
    media: ALL,
    fields: &[FOLDER, AUDIO_LAYOUT, BOOK_LAYOUT.default("{authors}/{title}.{ext}"), COMIC_LAYOUT, field("book_formats", "File types for books", Input::Text).hint("Such as epub, pdf. Empty takes everything").only(Media::Book)],
    open: |s, http| open(s, http, App::None),
};

/// Where files wait for a while after they were removed.
const ASIDE: &str = ".porterr-removed";

fn hash(p: &Path) -> Result<String> {
    Ok(crate::hex(&Sha256::digest(std::fs::read(p).with_context(|| format!("Can’t read {}", p.display()))?)))
}
fn is_epub(path: &str) -> bool {
    matches!(media::ext(path).as_str(), "epub" | "kepub")
}

/// Something Audiobookshelf lists, by its path in the library: a folder, or a file right in it.
struct AbsItem {
    id: String,
    at: String,
    meta: Meta,
    /// The mark of its cover, if it has one.
    cover: Option<String>,
}
fn abs_find<'a>(items: &'a [AbsItem], work: &Work) -> Option<&'a AbsItem> {
    // It sees the folder under another path, so compare the part below it.
    let first = &work.files.first()?.path;
    items.iter().filter(|i| !i.at.is_empty() && first.strip_prefix(&i.at).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))).max_by_key(|i| i.at.len())
}
/// Its short form names authors and series in one text each: “Dune #2, Other #1”.
fn abs_meta(m: &Value) -> Meta {
    let text = |k: &str| m[k].as_str().unwrap_or_default().trim().to_owned();
    let series = text("seriesName");
    let (series, number) = series.split_once(" #").map_or((series.as_str(), ""), |(s, n)| (s, n.split(',').next().unwrap_or_default().trim()));
    Meta { title: text("title"), authors: text("authorName").split(", ").map(str::to_owned).filter(|a| !a.is_empty()).collect(), series: series.into(), number: number.into(), year: text("publishedYear"), narrator: text("narratorName"), language: text("language"), asin: text("asin"), isbn: text("isbn"), ..Meta::default() }
}

#[derive(Clone, Copy, PartialEq)]
enum App {
    None,
    Audiobookshelf,
    Kavita,
    Stump,
}

struct Folder {
    http: reqwest::Client,
    app: App,
    folder: PathBuf,
    layouts: Vec<(Media, String)>,
    book_formats: Vec<String>,
    url: String,
    key: String,
    library: String,
    remote: String,
}

fn open(s: &Settings, http: &reqwest::Client, app: App) -> Result<Open> {
    let url = s.url("url")?;
    ensure!(url.is_empty() || !s.get("key").is_empty(), "Porterr needs a key to ask the app for a scan. Add one, or leave the address empty.");
    Ok(Open::Library(Arc::new(Folder {
        http: http.clone(),
        app,
        folder: s.get("folder").into(),
        layouts: [(Media::Audiobook, "audiobook_layout"), (Media::Book, "book_layout"), (Media::Comic, "comic_layout")].into_iter().map(|(m, k)| (m, s.get(k).to_owned())).filter(|(_, l)| !l.is_empty()).collect(),
        book_formats: s.list("book_formats"),
        url,
        key: s.get("key").into(),
        library: s.get("library").into(),
        remote: s.get("remote_folder").trim_end_matches('/').into(),
    })))
}

impl Folder {
    fn plan(&self, work: &Work, meta: &Meta, media: Media) -> Result<deliver::Plan> {
        let layout = &self.layouts.iter().find(|(m, _)| *m == media).with_context(|| format!("This library doesn’t take {}s.", media.word()))?.1;
        deliver::plan(work, meta, media, layout, if media == Media::Book { &self.book_formats } else { &[] })
    }

    async fn graphql(&self, query: &str, variables: Value) -> Result<Value> {
        let r = send("Stump", self.http.post(format!("{}/api/graphql", self.url)).bearer_auth(&self.key).json(&json!({ "query": query, "variables": variables }))).await?;
        let v: Value = r.json().await.context("Stump sent an answer Porterr can’t read. Porterr needs Stump 0.1 or newer")?;
        if let Some(e) = v.pointer("/errors/0/message").and_then(Value::as_str) {
            anyhow::bail!("Stump answered: {e}");
        }
        Ok(v["data"].clone())
    }

    fn name(&self) -> &'static str {
        match self.app {
            App::None => "This folder",
            App::Audiobookshelf => "Audiobookshelf",
            App::Kavita => "Kavita",
            App::Stump => "Stump",
        }
    }
    /// Audiobookshelf keeps its own details, and only its API changes them.
    fn by_api(&self) -> bool {
        self.app == App::Audiobookshelf && !self.url.is_empty()
    }
    fn abs(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http.request(method, format!("{}/api/{path}", self.url)).bearer_auth(&self.key)
    }
    /// Everything Audiobookshelf lists.
    async fn abs_items(&self) -> Result<Vec<AbsItem>> {
        let mut out = vec![];
        for library in self.libraries().await? {
            let v: Value = send("Audiobookshelf", self.abs(reqwest::Method::GET, &format!("libraries/{library}/items?limit=0&minified=1")).timeout(std::time::Duration::from_secs(120))).await?.json().await.context("Audiobookshelf sent an answer Porterr can’t read")?;
            out.extend(v["results"].as_array().into_iter().flatten().filter(|i| i["isMissing"] != true).filter_map(|i| Some(AbsItem { id: i["id"].as_str()?.to_owned(), at: i["relPath"].as_str()?.trim_matches('/').to_owned(), meta: abs_meta(&i["media"]["metadata"]), cover: i["media"]["coverPath"].as_str().map(|c| format!("{c} {}", i["updatedAt"])) })));
        }
        Ok(out)
    }
    /// What Audiobookshelf calls the item that holds these files. It scans first when it doesn't know them.
    async fn abs_item(&self, work: &Work) -> Result<String> {
        for n in 0..30 {
            if let Some(i) = abs_find(&self.abs_items().await?, work) {
                return Ok(i.id.clone());
            }
            if n == 0 {
                self.after(&[]).await?;
            }
            tokio::time::sleep(std::time::Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 2 })).await;
        }
        anyhow::bail!("Audiobookshelf doesn’t list these files. They are in its folder, and Porterr has asked it to scan. Look at the library there, then try again.")
    }

    /// What Audiobookshelf lists for files that are about to go. Found first, since a scan might get in between.
    async fn entry(&self, work: &Work) -> Option<(String, PathBuf)> {
        if !self.by_api() {
            return None;
        }
        abs_find(&self.abs_items().await.ok()?, work).map(|i| (i.id.clone(), self.folder.join(&i.at)))
    }
    /// Takes that out of Audiobookshelf, which would go on listing it as missing. Not when files of it are left.
    async fn drop_entry(&self, entry: Option<(String, PathBuf)>) -> Result<bool> {
        let Some((id, at)) = entry else { return Ok(false) };
        if at.is_file() || deliver::walk(&at, &[]).is_ok_and(|left| !left.is_empty()) {
            return Ok(false);
        }
        send("Audiobookshelf", self.abs(reqwest::Method::DELETE, &format!("items/{id}"))).await?;
        Ok(true)
    }

    /// Puts files aside, under names that no app reads. Returns their paths.
    fn put_aside(&self, files: &[String], mark: &str) -> Result<()> {
        let bin = self.bin(mark)?;
        for f in files {
            let (from, to) = (deliver::inside(&self.folder, f)?, deliver::inside(&bin, &format!("{f}.removed"))?);
            std::fs::create_dir_all(to.parent().context("no folder")?).with_context(|| format!("Porterr may not write in {}", self.folder.display()))?;
            if let Err(e) = std::fs::rename(&from, &to) {
                // All of them or none.
                for f in files.iter().take_while(|x| *x != f) {
                    let _ = std::fs::rename(deliver::inside(&bin, &format!("{f}.removed"))?, deliver::inside(&self.folder, f)?);
                }
                return Err(anyhow::Error::from(e).context(format!("Porterr may not move {}", from.display())));
            }
        }
        Ok(())
    }
    fn bin(&self, mark: &str) -> Result<PathBuf> {
        ensure!(!mark.is_empty() && mark.bytes().all(|c| c.is_ascii_alphanumeric()), "bad mark");
        Ok(self.folder.join(ASIDE).join(mark))
    }

    /// Ids of the libraries to scan, by the name in the settings.
    async fn libraries(&self) -> Result<Vec<String>> {
        let list = match self.app {
            App::Audiobookshelf => send("Audiobookshelf", self.http.get(format!("{}/api/libraries", self.url)).bearer_auth(&self.key)).await?.json::<Value>().await.context("Something answered at this address, but it isn’t Audiobookshelf")?["libraries"].clone(),
            App::Stump => self.graphql("{ libraries { nodes { id name } } }", json!({})).await?["libraries"]["nodes"].clone(),
            _ => return Ok(vec![]),
        };
        let all: Vec<(String, String)> = list.as_array().into_iter().flatten().filter(|l| l["mediaType"] != "podcast").filter_map(|l| Some((l["id"].as_str()?.to_owned(), l["name"].as_str()?.to_owned()))).collect();
        let names = all.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ");
        let ids: Vec<_> = all.iter().filter(|(_, n)| self.library.is_empty() || n.eq_ignore_ascii_case(&self.library)).map(|(id, _)| id.clone()).collect();
        ensure!(!ids.is_empty(), "There is no library called “{}”. It has: {names}", self.library);
        Ok(ids)
    }
}

#[async_trait]
impl Library for Folder {
    async fn test(&self) -> Result<String> {
        let folder = self.folder.clone();
        tokio::task::spawn_blocking(move || deliver::check_folder(&folder)).await??;
        if self.url.is_empty() {
            return Ok("The folder is there, and Porterr can write in it".into());
        }
        if self.app == App::Kavita {
            let me: Value = send("Kavita", self.http.get(format!("{}/api/Account", self.url)).header("x-api-key", &self.key)).await?.json().await.context("Something answered at this address, but it isn’t Kavita")?;
            ensure!(me["roles"].as_array().is_none_or(|r| r.iter().any(|r| r == "Admin")), "This key belongs to a user who isn’t an admin, so Kavita won’t scan for it.");
        } else {
            self.libraries().await?;
        }
        Ok("Connected".into())
    }

    fn preview(&self, work: &Work, meta: &Meta, media: Media) -> Result<Vec<String>> {
        Ok(self.plan(work, meta, media)?.into_iter().map(|(_, to)| self.folder.join(to).display().to_string()).collect())
    }

    fn takes(&self, work: &Work, meta: &Meta, media: Media) -> Result<Vec<(String, Option<PathBuf>)>> {
        Ok(self.plan(work, meta, media)?.into_iter().map(|(from, to)| (from, Some(self.folder.join(to)))).collect())
    }

    fn size(&self, work: &Work, meta: &Meta, media: Media) -> Result<u64> {
        let plan = self.plan(work, meta, media)?;
        Ok(work.files.iter().filter(|f| plan.iter().any(|(from, _)| *from == f.path)).map(|f| f.size).sum())
    }

    async fn deliver(&self, d: Delivery<'_>) -> Result<Vec<String>> {
        let plan = self.plan(d.work, d.meta, d.media)?;
        let (root, folder) = (d.root.to_owned(), self.folder.clone());
        tokio::task::spawn_blocking(move || deliver::copy(&root, &folder, &plan, d.replace, &d.progress)).await?
    }

    fn folder(&self) -> Option<&Path> {
        Some(&self.folder)
    }
    async fn list(&self, media: &[Media], ours: &[Media], skip: &[PathBuf]) -> Result<Vec<Held>> {
        let (folder, skip, media, ours) = (self.folder.clone(), skip.to_owned(), media.to_owned(), ours.to_owned());
        let mut held: Vec<Held> = tokio::task::spawn_blocking(move || anyhow::Ok(shelve(&deliver::walk(&folder, &skip)?, &media, &ours).into_iter().map(|shelved| Held { cover: art::places(&folder, &shelved.work, shelved.media), shelved, meta: None, shown: None, unseen: false, sound: None }).collect())).await??;
        if self.by_api() {
            match self.abs_items().await {
                Ok(items) => {
                    for h in &mut held {
                        let Some(i) = abs_find(&items, &h.shelved.work) else { continue };
                        h.shown = Some(i.meta.clone());
                        if let Some(mark) = &i.cover {
                            h.cover.at.insert(0, format!("/api/items/{}/cover?raw=1", i.id));
                            h.cover.tag = format!("{mark} {}", h.cover.tag);
                        }
                    }
                    // When it knows none of them, its library is another folder, and this says nothing.
                    if items.is_empty() || held.iter().any(|h| h.shown.is_some()) {
                        for h in held.iter_mut().filter(|h| h.shown.is_none() && h.shelved.media == Media::Audiobook) {
                            // A scan needs a moment after a delivery.
                            let changed = h.shelved.work.files.first().and_then(|f| std::fs::metadata(self.folder.join(&f.path)).ok()?.modified().ok()?.elapsed().ok());
                            h.unseen = changed.is_some_and(|d| d.as_secs() > 180);
                        }
                    }
                }
                Err(e) => tracing::warn!("Porterr can’t see what Audiobookshelf lists: {e:#}"),
            }
        }
        Ok(held)
    }
    async fn cover(&self, at: &[String], _: &str) -> Result<Found> {
        for at in at {
            if at.starts_with('/') {
                if let Found::New(b, _) = send_cover(self.name(), self.http.get(format!("{}{at}", self.url)).bearer_auth(&self.key), "").await? {
                    return Ok(Found::New(b, String::new()));
                }
                continue;
            }
            let path = deliver::inside(&self.folder, at)?;
            if let Some(b) = tokio::task::spawn_blocking(move || art::from_file(&path)).await? {
                return Ok(Found::New(b, String::new()));
            }
        }
        Ok(Found::None)
    }
    async fn fetch(&self, _: &Work, _: &Path) -> Result<PathBuf> {
        ensure!(self.folder.is_dir(), "The folder {} does not exist, or Porterr can’t see it.", self.folder.display());
        Ok(self.folder.clone())
    }
    async fn remove(&self, work: &Work, files: &[String]) -> Result<()> {
        let entry = if files.is_empty() { None } else { self.entry(work).await };
        let (folder, files) = (self.folder.clone(), files.to_owned());
        tokio::task::spawn_blocking(move || deliver::clear(&folder, &files)).await??;
        if let Err(e) = self.drop_entry(entry).await {
            tracing::warn!("{e:#}");
        }
        Ok(())
    }

    fn corrects(&self, work: &Work, media: Media) -> Result<String> {
        if self.by_api() {
            return Ok("Changes it in Audiobookshelf".into());
        }
        if media == Media::Book && work.files.iter().any(|f| is_epub(&f.path)) {
            return Ok("Writes it into the EPUB file".into());
        }
        let who = self.name();
        Err(anyhow::anyhow!(match (self.app, media) {
            (App::Audiobookshelf, _) => "Audiobookshelf keeps its own details. Add its address and key to the connection, or change them there.".into(),
            (_, Media::Comic) => format!("{who} goes by the names of comic files. Move it within this library to rename them."),
            _ => format!("{who} goes by the file’s name here. Move it within this library to rename it."),
        }))
    }
    async fn correct(&self, work: &Work, meta: &Meta, media: Media, mark: &str) -> Result<Value> {
        self.corrects(work, media)?;
        if self.by_api() {
            let id = self.abs_item(work).await?;
            let item: Value = send("Audiobookshelf", self.abs(reqwest::Method::GET, &format!("items/{id}?expanded=1"))).await?.json().await?;
            let old = &item["media"]["metadata"];
            let mut new = json!({ "title": meta.title });
            // It may know more than Porterr does, such as a second series. That stays unless it is wrong.
            let authors: Vec<&str> = old["authors"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str()).collect();
            let first = &old["series"][0];
            let same = first["name"] == meta.series.as_str() && first["sequence"].as_str().unwrap_or_default() == meta.number;
            if !meta.authors.is_empty() && authors != meta.authors {
                new["authors"] = meta.authors.iter().map(|a| json!({ "name": a })).collect();
            }
            if !meta.series.is_empty() && !same {
                new["series"] = json!([{ "name": meta.series, "sequence": Some(&meta.number).filter(|n| !n.is_empty()) }]);
            }
            if !meta.year.is_empty() {
                new["publishedYear"] = json!(meta.year);
            }
            let before: serde_json::Map<String, Value> = new.as_object().into_iter().flatten().map(|(k, _)| (k.clone(), old[k].clone())).collect();
            send("Audiobookshelf", self.abs(reqwest::Method::PATCH, &format!("items/{id}/media")).json(&json!({ "metadata": new }))).await?;
            return Ok(json!({ "item": id, "metadata": before }));
        }
        let (folder, bin, meta) = (self.folder.clone(), self.bin(mark)?, meta.clone());
        let files: Vec<String> = work.files.iter().map(|f| f.path.clone()).filter(|p| is_epub(p)).collect();
        let done = tokio::task::spawn_blocking(move || {
            let mut done = serde_json::Map::new();
            // Every copy is written and checked before the first original is touched.
            let mut ready = vec![];
            let result = files.iter().try_for_each(|f| {
                let from = deliver::inside(&folder, f)?;
                let part = from.with_file_name(format!(".{}.porterr", media::file_name(f)));
                let changed = crate::epub::write(&from, &part, &meta).with_context(|| media::file_name(f).to_owned());
                if matches!(changed, Ok(true)) { ready.push((f.clone(), from, part)) } else { let _ = std::fs::remove_file(&part); }
                changed.map(|_| ())
            });
            if let Err(e) = result {
                ready.iter().for_each(|(_, _, part)| _ = std::fs::remove_file(part));
                return Err(e);
            }
            for (f, from, part) in ready {
                let aside = bin.join(format!("{f}.removed"));
                std::fs::create_dir_all(aside.parent().context("no folder")?)?;
                done.insert(f, json!(hash(&part)?));
                std::fs::rename(&from, &aside)?;
                std::fs::rename(&part, &from)?;
            }
            anyhow::Ok(done)
        }).await??;
        if let Err(e) = self.after(&done.keys().map(|f| self.folder.join(f).display().to_string()).collect::<Vec<_>>()).await {
            tracing::warn!("{e:#}");
        }
        Ok(json!({ "mark": mark, "written": done }))
    }
    async fn discard(&self, work: &Work, mark: &str) -> Result<Option<Value>> {
        let entry = self.entry(work).await;
        let mut files: Vec<String> = work.files.iter().map(|f| f.path.clone()).collect();
        self.put_aside(&files, mark)?;
        // Covers and notes that only made sense beside it. What went before can be undone, so an error here must not hide that.
        let left = deliver::leftovers(&self.folder, &files);
        match self.put_aside(&left, mark) {
            Ok(()) => files.extend(left),
            Err(e) => tracing::warn!("{e:#}"),
        }
        if let Err(e) = deliver::clear(&self.folder, &files) {
            tracing::warn!("{e:#}");
        }
        let paths: Vec<String> = files.iter().map(|f| self.folder.join(f).display().to_string()).collect();
        let told = match self.drop_entry(entry).await {
            Ok(true) => Ok(()),
            Ok(false) => self.after(&paths).await,
            Err(e) => Err(e),
        };
        if let Err(e) = told {
            tracing::warn!("{e:#}");
        }
        Ok(Some(json!({ "mark": mark, "removed": files })))
    }
    async fn undo(&self, done: &Value) -> Result<()> {
        if let Some(id) = done["item"].as_str() {
            send("Audiobookshelf", self.abs(reqwest::Method::PATCH, &format!("items/{id}/media")).json(&json!({ "metadata": done["metadata"] }))).await?;
            return Ok(());
        }
        if let Ok(moves) = serde_json::from_value::<Vec<(String, String)>>(done["moved"].clone()) {
            return self.arrange(&moves.into_iter().map(|(a, b)| (b, a)).collect::<Vec<_>>()).await.map(|_| ());
        }
        let bin = self.bin(done["mark"].as_str().unwrap_or_default())?;
        let mut back = vec![];
        for f in done["removed"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let to = deliver::inside(&self.folder, f)?;
            ensure!(!to.exists(), "Something else is at {} now.", to.display());
            back.push((f, to));
        }
        for (f, sum) in done["written"].as_object().into_iter().flatten() {
            let to = deliver::inside(&self.folder, f)?;
            ensure!(hash(&to).is_ok_and(|h| sum == &h), "{} was moved or changed since.", to.display());
            back.push((f, to));
        }
        for (f, to) in &back {
            let from = deliver::inside(&bin, &format!("{f}.removed"))?;
            std::fs::create_dir_all(to.parent().context("no folder")?)?;
            std::fs::rename(&from, to).with_context(|| format!("Porterr can’t bring back {}", to.display()))?;
        }
        self.forget(done).await;
        if let Err(e) = self.after(&back.iter().map(|(_, p)| p.display().to_string()).collect::<Vec<_>>()).await {
            tracing::warn!("{e:#}");
        }
        Ok(())
    }
    fn layout(&self, media: Media) -> Option<&str> {
        self.layouts.iter().find(|(m, _)| *m == media).map(|(_, l)| l.as_str())
    }
    async fn arrange(&self, moves: &[(String, String)]) -> Result<Value> {
        let (folder, pairs) = (self.folder.clone(), moves.to_owned());
        tokio::task::spawn_blocking(move || deliver::shift(&folder, &pairs)).await??;
        // Both places, since an app may have to notice that the old one is empty.
        let paths: Vec<String> = moves.iter().flat_map(|(a, b)| [b, a]).map(|f| self.folder.join(f).display().to_string()).collect();
        if let Err(e) = self.after(&paths).await {
            tracing::warn!("{e:#}");
        }
        Ok(json!({ "moved": moves }))
    }
    async fn forget(&self, done: &Value) {
        if let Ok(bin) = self.bin(done["mark"].as_str().unwrap_or_default()) {
            let _ = std::fs::remove_dir_all(&bin);
            let _ = std::fs::remove_dir(self.folder.join(ASIDE));
        }
    }

    async fn after(&self, paths: &[String]) -> Result<()> {
        if self.url.is_empty() {
            return Ok(());
        }
        match self.app {
            App::None => {}
            App::Audiobookshelf => {
                for id in self.libraries().await? {
                    send("Audiobookshelf", self.http.post(format!("{}/api/libraries/{id}/scan", self.url)).bearer_auth(&self.key)).await?;
                }
            }
            App::Stump => {
                for id in self.libraries().await? {
                    self.graphql("mutation($id: ID!) { scanLibrary(id: $id) }", json!({ "id": id })).await?;
                }
            }
            App::Kavita => {
                // Kavita scans the series that a folder belongs to, by the path it knows.
                let mut folders: Vec<PathBuf> = paths.iter().filter_map(|p| {
                    let mut rel = Path::new(p).strip_prefix(&self.folder).ok()?.parent()?;
                    // After a move its folder may be gone.
                    while !self.folder.join(rel).is_dir() {
                        rel = rel.parent()?;
                    }
                    Some(if self.remote.is_empty() { self.folder.join(rel) } else { Path::new(&self.remote).join(rel) })
                }).collect();
                folders.sort();
                folders.dedup();
                for f in folders {
                    send("Kavita", self.http.post(format!("{}/api/Library/scan-folder", self.url)).header("x-api-key", &self.key).json(&json!({ "apiKey": self.key, "folderPath": f, "abortOnNoSeriesMatch": false }))).await?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_audiobookshelf_lists() {
        let item = |id: &str, at: &str| AbsItem { id: id.into(), at: at.into(), meta: Meta::default(), cover: None };
        let items = [item("a", "Dune"), item("b", "Dune Messiah - Frank Herbert (M4B)"), item("c", "Dune_ Book One [B0].m4b"), item("d", "Dune/Two")];
        let find = |p: &str| abs_find(&items, &Work { name: String::new(), files: vec![media::WorkFile { path: p.into(), size: 1 }] }).map(|i| i.id.as_str());
        assert_eq!((find("Dune Messiah - Frank Herbert (M4B)/Dune Messiah.m4b"), find("Dune_ Book One [B0].m4b"), find("Dune/x.mp3"), find("Dune/Two/x.mp3")), (Some("b"), Some("c"), Some("a"), Some("d")));
        assert_eq!((find("Dune 2/x.mp3"), find("Else.m4b")), (None, None));
        let m = abs_meta(&json!({ "title": "Dune Messiah", "authorName": "Frank Herbert, Bo Reed", "seriesName": "Dune #2, Best Of #1", "publishedYear": null }));
        assert_eq!((m.series.as_str(), m.number.as_str(), m.authors.len(), m.year.as_str()), ("Dune", "2", 2, ""));
        assert_eq!(abs_meta(&json!({ "seriesName": "One, Two" })).series, "One, Two");
    }
}
