use super::{Delivery, Held, Home, Input, Kind, Library, Open, Type, field, send};
use crate::deliver::inside;
use crate::media::{self, Media, Meta, Shelved, Work, WorkFile};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub static TYPE: Type = Type {
    kind: Kind::Library,
    id: "tandem",
    name: "Tandem",
    label: "TAN",
    about: "Uploads e-books to be read aloud, and adds audiobooks to the e-book they belong to.",
    media: &[Media::Audiobook, Media::Book],
    fields: &[field("url", "Address", Input::Url).hint("Such as https://tandem.example.com").needed(), field("key", "Token", Input::Secret).hint("It must belong to an admin").needed(), field("username", "User name", Input::Text).hint("Only to copy books out of Tandem, which asks for a password there"), field("password", "Password", Input::Secret)],
    open: |s, http| Ok(Open::Library(Arc::new(Tandem { http: http.clone(), url: s.url("url")?, key: s.get("key").into(), username: s.get("username").into(), password: s.get("password").into() }))),
};

/// What Tandem reads, best first.
const FORMATS: &[&str] = &["epub", "azw3", "mobi", "azw", "fb2", "docx", "rtf", "lit", "pdf", "txt"];
const LIMIT: u64 = 200 << 20;
/// For one recording.
const AUDIO_LIMIT: u64 = 6 << 30;
const AUDIO_FILES: usize = 2000;
const AUDIO: &str = "Added to the e-book you choose in Tandem";

struct Tandem {
    http: reqwest::Client,
    url: String,
    key: String,
    username: String,
    password: String,
}

/// A listed book is one file, in a folder named by its id.
fn id(work: &Work) -> Result<&str> {
    let id = work.files.first().and_then(|f| f.path.split_once('/')).map_or("", |(id, _)| id);
    ensure!(!id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')), "Tandem gave this book an id that Porterr can’t use.");
    Ok(id)
}

fn ready(b: &Value) -> bool {
    b["status"].as_str().is_none_or(|s| s == "ready")
}
fn details(b: &Value) -> Meta {
    let text = |k: &str| b[k].as_str().unwrap_or_default().trim().to_owned();
    let number = |k: &str| b[k].as_f64().map(|n| n.to_string()).unwrap_or_default();
    Meta { title: text("title"), authors: text("author").split([',', ';', '&']).map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect(), series: text("series"), number: number("series_index"), year: number("year"), language: text("language"), ..Meta::default() }
}

fn pick(work: &Work) -> Result<&WorkFile> {
    let f = FORMATS.iter().find_map(|e| work.files.iter().find(|f| media::ext(&f.path) == *e)).context("Tandem can’t read any of these files.")?;
    ensure!(f.size <= LIMIT, "This file is larger than the 200 MB that Tandem takes.");
    Ok(f)
}

impl Tandem {
    async fn books(&self) -> Result<Vec<Value>> {
        let mut v: Value = send("Tandem", self.http.get(format!("{}/api/v1/books", self.url)).bearer_auth(&self.key)).await?.json().await.context("Something answered at this address, but it isn’t Tandem")?;
        Ok(v["books"].as_array_mut().map(std::mem::take).unwrap_or_default())
    }
    async fn patch(&self, id: &str, details: &Value) -> Result<()> {
        send("Tandem", self.http.patch(format!("{}/api/v1/books/{id}", self.url)).bearer_auth(&self.key).json(details)).await?;
        Ok(())
    }

    /// Adds a recording to an e-book: exactly the files that were chosen, or none.
    async fn record(&self, d: Delivery<'_>) -> Result<Vec<String>> {
        let pick = d.pick.context("Choose the e-book it belongs to first.")?;
        ensure!(!pick.files.is_empty(), "Choose at least one file.");
        ensure!(pick.files.len() <= AUDIO_FILES, "Tandem takes up to {AUDIO_FILES} files at once, and these are {}.", pick.files.len());
        ensure!(!pick.home.is_empty() && pick.home.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')), "Tandem gave this book an id that Porterr can’t use.");
        let at = format!("{}/api/v1/admin/books/{}/audiobook", self.url, pick.home);
        // The folders above are the same for every file, and say nothing to Tandem.
        let above = crate::recording::common(pick.files.iter().map(String::as_str));
        let mut files = vec![];
        for f in &pick.files {
            let path = inside(d.root, f)?;
            let size = tokio::fs::metadata(&path).await.with_context(|| format!("Can’t read {}", path.display()))?.len();
            files.push((f[above.len()..].to_owned(), path, size));
        }
        ensure!(files.iter().map(|f| f.2).sum::<u64>() <= AUDIO_LIMIT, "Together these files are larger than the 6 GB that Tandem takes.");
        let sent: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
        let names = |i: &Value| i["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect::<Vec<_>>();
        let sorted = |v: &[String]| {
            let mut v = v.to_vec();
            v.sort();
            v
        };
        let done = vec![format!("Added to “{}” as a recording of {} {}", pick.title, sent.len(), if sent.len() == 1 { "file" } else { "files" })];
        // An earlier try may have arrived although its answer didn't.
        let there: Value = send("Tandem", self.http.get(&at).bearer_auth(&self.key)).await?.json().await.context("Tandem sent an answer Porterr can’t read")?;
        if there["imports"].as_array().into_iter().flatten().any(|i| i["state"] != "failed" && sorted(&names(i)) == sorted(&sent)) {
            return Ok(done);
        }
        // Names with folders in them have to arrive as they are.
        let mut form = Form::new().percent_encode_noop().text("name", if d.meta.narrator.is_empty() { "Audiobook".to_owned() } else { format!("Read by {}", d.meta.narrator) });
        for (name, path, size) in files {
            let progress = d.progress.clone();
            // Opened when its turn comes, since there may be more of them than files a program may have open.
            let open = async move { tokio::fs::File::open(path).await.map(|f| tokio_util::io::ReaderStream::with_capacity(f, 1 << 18)) };
            let stream = futures_util::TryStreamExt::try_flatten(futures_util::stream::once(open)).inspect(move |c| progress(c.as_ref().map_or(0, |b| b.len() as u64)));
            form = form.part("file", Part::stream_with_length(reqwest::Body::wrap_stream(stream), size).file_name(name));
        }
        let import: Value = send("Tandem", self.http.post(&at).bearer_auth(&self.key).timeout(Duration::from_secs(6 * 3600)).multipart(form)).await?.json().await.context("Tandem sent an answer Porterr can’t read")?;
        let took = names(&import);
        if sorted(&took) != sorted(&sent) {
            let without: Vec<_> = sent.iter().filter(|s| !took.contains(s)).cloned().collect();
            bail!("Tandem took only {} of {} files. It left out {}. Look at the recording in Tandem, and remove it there before you try again.", took.len(), sent.len(), without.iter().take(3).cloned().collect::<Vec<_>>().join(", "));
        }
        ensure!(took == sent, "Tandem has all {} files, but plays them in another order than you saw. Check the order in Tandem.", sent.len());
        Ok(done)
    }
}

#[async_trait]
impl Library for Tandem {
    async fn test(&self) -> Result<String> {
        send("Tandem", self.http.get(format!("{}/api/v1/books", self.url)).bearer_auth(&self.key)).await?.json::<serde_json::Value>().await.context("Something answered at this address, but it isn’t Tandem")?;
        Ok("Connected".into())
    }
    fn preview(&self, work: &Work, _: &Meta, media: Media) -> Result<Vec<String>> {
        if media == Media::Audiobook {
            return Ok(vec![AUDIO.into()]);
        }
        Ok(vec![format!("Upload of {}", media::file_name(&pick(work)?.path))])
    }
    fn takes(&self, work: &Work, _: &Meta, media: Media) -> Result<Vec<(String, Option<PathBuf>)>> {
        if media == Media::Audiobook {
            return Ok(work.files.iter().filter(|f| media::is_audio(&f.path)).map(|f| (f.path.clone(), None)).collect());
        }
        Ok(vec![(pick(work)?.path.clone(), None)])
    }
    fn size(&self, work: &Work, _: &Meta, media: Media) -> Result<u64> {
        if media == Media::Audiobook {
            return Ok(work.files.iter().filter(|f| media::is_audio(&f.path)).map(|f| f.size).sum());
        }
        Ok(pick(work)?.size)
    }
    async fn deliver(&self, d: Delivery<'_>) -> Result<Vec<String>> {
        if d.media == Media::Audiobook {
            return self.record(d).await;
        }
        let f = pick(d.work)?;
        let path = inside(d.root, &f.path)?;
        let file = tokio::fs::File::open(&path).await.with_context(|| format!("Can’t read {}", path.display()))?;
        let size = file.metadata().await?.len();
        let progress = d.progress.clone();
        let stream = tokio_util::io::ReaderStream::with_capacity(file, 1 << 18).inspect(move |c| progress(c.as_ref().map_or(0, |b| b.len() as u64)));
        let name = format!("{}.{}", crate::layout::clean(&d.meta.title), media::ext(&f.path));
        let form = Form::new().part("file", Part::stream_with_length(reqwest::Body::wrap_stream(stream), size).file_name(name.clone()));
        // Converting a long PDF takes Tandem minutes.
        send("Tandem", self.http.post(format!("{}/api/v1/books", self.url)).bearer_auth(&self.key).timeout(Duration::from_secs(1800)).multipart(form)).await?;
        Ok(vec![format!("Uploaded as {name}")])
    }

    fn asks(&self, media: Media) -> bool {
        media == Media::Audiobook
    }
    async fn homes(&self) -> Result<Vec<Home>> {
        Ok(self.books().await?.iter().filter(|b| ready(b)).filter_map(|b| Some(Home { id: b["id"].as_str()?.to_owned(), meta: details(b), seconds: b["est_duration_ms"].as_u64().map(|ms| ms / 1000).filter(|s| *s > 0), taken: b["has_audiobook"].as_bool().unwrap_or(false) })).collect())
    }
    fn keeps(&self, media: Media) -> bool {
        // It makes a voice out of a recording, in a lower quality.
        media != Media::Audiobook
    }

    fn corrects(&self, _: &Work, _: Media) -> Result<String> {
        Ok("Changes it in Tandem".into())
    }
    async fn correct(&self, work: &Work, meta: &Meta, _: Media, _: &str) -> Result<Value> {
        let id = id(work)?;
        let old = self.books().await?.into_iter().find(|b| b["id"] == id).context("Tandem no longer has this book.")?;
        let mut new = json!({ "title": meta.title });
        if !meta.authors.is_empty() {
            new["author"] = json!(meta.authors.join(", "));
        }
        if !meta.series.is_empty() {
            new["series"] = json!(meta.series);
            new["series_index"] = json!(meta.number.parse::<f64>().ok());
        }
        if let Ok(y) = meta.year.parse::<u32>() {
            new["year"] = json!(y);
        }
        let before: serde_json::Map<String, Value> = new.as_object().into_iter().flatten().map(|(k, _)| (k.clone(), old[k].clone())).collect();
        self.patch(id, &new).await?;
        Ok(json!({ "book": id, "details": before }))
    }
    async fn discard(&self, work: &Work, _: &str) -> Result<Option<Value>> {
        send("Tandem", self.http.delete(format!("{}/api/v1/books/{}", self.url, id(work)?)).bearer_auth(&self.key)).await?;
        Ok(None)
    }
    async fn undo(&self, done: &Value) -> Result<()> {
        self.patch(done["book"].as_str().context("no book")?, &done["details"]).await
    }

    async fn list(&self, media: &[Media], _: &[PathBuf]) -> Result<Vec<Held>> {
        // Recordings are part of a book there, so only books are listed.
        if !media.contains(&Media::Book) {
            return Ok(vec![]);
        }
        Ok(self.books().await?.iter().filter(|b| ready(b)).filter_map(|b| {
            let meta = details(b);
            let (id, title) = (b["id"].as_str().unwrap_or_default().to_owned(), meta.title.clone());
            let work = Work { name: title.clone(), files: vec![WorkFile { path: format!("{id}/{}.epub", crate::layout::clean(&title)), size: 0 }] };
            (!id.is_empty() && !title.is_empty()).then(|| Held { shelved: Shelved { media: Media::Book, key: id, work }, meta: Some(meta) })
        }).collect())
    }
    async fn fetch(&self, work: &Work, scratch: &Path) -> Result<PathBuf> {
        ensure!(!self.username.is_empty() && !self.password.is_empty(), "Tandem only hands out its files for a user name and password. Add them to the Tandem connection.");
        let to = inside(scratch, &work.files[0].path)?;
        tokio::fs::create_dir_all(to.parent().context("no folder")?).await?;
        let mut r = send("Tandem", self.http.get(format!("{}/opds/books/{}/download", self.url, id(work)?)).basic_auth(&self.username, Some(&self.password)).timeout(Duration::from_secs(1800))).await?;
        let mut file = tokio::fs::File::create(&to).await?;
        while let Some(c) = r.chunk().await.context("Tandem stopped in the middle of the book")? {
            tokio::io::AsyncWriteExt::write_all(&mut file, &c).await?;
        }
        file.sync_all().await?;
        Ok(scratch.to_owned())
    }
    async fn remove(&self, work: &Work, files: &[String]) -> Result<()> {
        if !files.is_empty() {
            send("Tandem", self.http.delete(format!("{}/api/v1/books/{}", self.url, id(work)?)).bearer_auth(&self.key)).await?;
        }
        Ok(())
    }
}
