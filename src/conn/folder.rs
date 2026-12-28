//! Libraries that are folders. The apps differ in their default layout and in how they are told
//! that something new is there.

use super::{Delivery, Field, Held, Input, Kind, Library, Open, Settings, Type, field, send};
use crate::deliver;
use crate::media::{ALL, Media, Meta, Work, shelve};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FOLDER: Field = field("folder", "Folder", Input::Text).hint("As Porterr sees it, such as /media/audiobooks").needed();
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

    /// Ids of the libraries to scan, by the name in the settings.
    async fn libraries(&self) -> Result<Vec<String>> {
        let list = match self.app {
            App::Audiobookshelf => send("Audiobookshelf", self.http.get(format!("{}/api/libraries", self.url)).bearer_auth(&self.key)).await?.json::<Value>().await.context("Something answered at this address, but it isn’t Audiobookshelf")?["libraries"].clone(),
            App::Stump => self.graphql("{ libraries { nodes { id name } } }", json!({})).await?["libraries"]["nodes"].clone(),
            _ => return Ok(vec![]),
        };
        let all: Vec<(String, String)> = list.as_array().into_iter().flatten().filter_map(|l| Some((l["id"].as_str()?.to_owned(), l["name"].as_str()?.to_owned()))).collect();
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
    async fn list(&self, media: &[Media], skip: &[PathBuf]) -> Result<Vec<Held>> {
        let (folder, skip, media) = (self.folder.clone(), skip.to_owned(), media.to_owned());
        tokio::task::spawn_blocking(move || Ok(shelve(&deliver::walk(&folder, &skip)?, &media).into_iter().map(|shelved| Held { shelved, meta: None }).collect())).await?
    }
    async fn fetch(&self, _: &Work, _: &Path) -> Result<PathBuf> {
        ensure!(self.folder.is_dir(), "The folder {} does not exist, or Porterr can’t see it.", self.folder.display());
        Ok(self.folder.clone())
    }
    async fn remove(&self, _: &Work, files: &[String]) -> Result<()> {
        let (folder, files) = (self.folder.clone(), files.to_owned());
        tokio::task::spawn_blocking(move || deliver::clear(&folder, &files)).await?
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
