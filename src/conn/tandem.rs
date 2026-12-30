use super::{Delivery, Held, Home, Input, Kind, Library, Open, Sound, Took, Type, field, send, send_cover};
use crate::art::{Found, Places};
use crate::deliver::inside;
use crate::media::{self, Media, Meta, Shelved, Work, WorkFile};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use futures_util::{StreamExt, TryStreamExt};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::collections::HashMap;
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
    fields: &[field("url", "Address", Input::Url).hint("Such as https://tandem.example.com").needed(), field("key", "Token", Input::Secret).hint("It must belong to an admin").needed(), field("username", "User name", Input::Text).hint("Only for a Tandem older than 0.11, which asks for a password when books are copied out of it"), field("password", "Password", Input::Secret)],
    open: |s, http| Ok(Open::Library(Arc::new(Tandem { http: http.clone(), url: s.url("url")?, key: s.get("key").into(), username: s.get("username").into(), password: s.get("password").into() }))),
};

/// What Tandem reads, best first.
const FORMATS: &[&str] = &["epub", "azw3", "mobi", "azw", "fb2", "docx", "rtf", "lit", "pdf", "txt"];
const LIMIT: u64 = 200 << 20;
/// For one recording.
const AUDIO_LIMIT: u64 = 6 << 30;
const AUDIO_FILES: usize = 2000;
const AUDIO: &str = "Added to the e-book you choose in Tandem";

const MADE: &str = "Tandem read this aloud itself, so only Tandem can delete it.";

/// A finished recording.
struct Import {
    id: String,
    voice: String,
    name: String,
    files: Vec<String>,
}

struct Tandem {
    http: reqwest::Client,
    url: String,
    key: String,
    username: String,
    password: String,
}

fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
/// A listed book is one file, in a folder named by its id.
fn id(work: &Work) -> Result<&str> {
    let id = work.files.first().and_then(|f| f.path.split_once('/')).map_or("", |(id, _)| id);
    ensure!(plain_id(id), "Tandem gave this book an id that Porterr can’t use.");
    Ok(id)
}

/// The voice of a listed recording, whose file is in a folder named by it. Porterr 0.6 had none.
fn voice(work: &Work) -> Option<&str> {
    match work.files.first()?.path.split('/').collect::<Vec<_>>().as_slice() {
        [_, voice, _] => Some(voice),
        _ => None,
    }
}

/// Whether this is the recording of a book, and not the book.
fn recording(work: &Work) -> bool {
    work.files.first().is_some_and(|f| media::is_audio(&f.path))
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
        // Every version has it here. Newer ones also have it next to the other things about a book.
        send("Tandem", self.http.patch(format!("{}/api/v1/admin/books/{id}", self.url)).bearer_auth(&self.key).json(details)).await?;
        Ok(())
    }

    /// Whether it makes files of its recordings for other programs, which it does since 0.11.
    async fn hands_out(&self) -> Result<bool> {
        let v: Value = send("Tandem", self.http.get(format!("{}/api/v1/info", self.url))).await?.json().await.context("Something answered at this address, but it isn’t Tandem")?;
        let mut parts = v["api_version"].as_str().unwrap_or_default().split('.').map(|n| n.parse::<u32>().unwrap_or(0));
        Ok((parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= (1, 11))
    }

    /// The finished recordings of a book.
    async fn imports(&self, id: &str) -> Result<Vec<Import>> {
        let v: Value = send("Tandem", self.http.get(format!("{}/api/v1/admin/books/{id}/audiobook", self.url)).bearer_auth(&self.key)).await?.json().await.context("Tandem sent an answer Porterr can’t read")?;
        Ok(v["imports"].as_array().into_iter().flatten().filter(|i| i["state"] == "done").filter_map(|i| {
            let text = |k: &str| i[k].as_str().map(str::to_owned);
            Some(Import { id: text("id")?, voice: text("profile_id")?, name: text("name").unwrap_or_default(), files: i["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect() })
        }).collect())
    }
    /// All audio of a book that a file can be made of, by voice: its recordings, then what Tandem has read
    /// aloud from beginning to end.
    async fn sounds(&self, id: &str, recorded: bool) -> Result<Vec<(String, Sound)>> {
        let imports = if recorded { self.imports(id).await? } else { vec![] };
        let v = self.exports(id).await?;
        let mut out: Vec<(String, Sound)> = v["voices"].as_array().into_iter().flatten().filter_map(|v| {
            let (voice, name) = (v["profile_id"].as_str()?, v["name"].as_str().unwrap_or_default());
            let mine = imports.iter().find(|i| i.voice == voice);
            Some((voice.to_owned(), Sound { name: mine.map(|i| i.name.clone()).filter(|n| !n.is_empty()).unwrap_or(name.to_owned()), made: mine.is_none(), files: mine.map(|i| i.files.clone()).unwrap_or_default() }))
        }).filter(|(voice, _)| plain_id(voice)).collect();
        out.sort_by_key(|(_, s)| s.made);
        Ok(out)
    }
    /// What Tandem says about the files of a book.
    async fn exports(&self, id: &str) -> Result<Value> {
        let v: Value = send("Tandem", self.http.get(format!("{}/api/v1/books/{id}/exports", self.url)).bearer_auth(&self.key)).await?.json().await.context("Tandem sent an answer Porterr can’t read")?;
        Ok(v)
    }
    /// Which import a listed recording is.
    async fn import(&self, work: &Work) -> Result<String> {
        let mut all = self.imports(id(work)?).await?;
        ensure!(!all.is_empty() || voice(work).is_none(), "{MADE}");
        if let Some(v) = voice(work) {
            all.retain(|i| i.voice == v);
            ensure!(!all.is_empty(), "{MADE}");
        }
        ensure!(!all.is_empty(), "Tandem has no finished recording of this book.");
        ensure!(all.len() == 1, "Tandem has {} recordings of this book in one voice. Delete the one you mean on the page of the book in Tandem.", all.len());
        Ok(all.remove(0).id)
    }
    async fn forget_recording(&self, import: &str) -> Result<()> {
        ensure!(plain_id(import), "Tandem gave this recording an id that Porterr can’t use.");
        send("Tandem", self.http.delete(format!("{}/api/v1/admin/audiobooks/{import}", self.url)).bearer_auth(&self.key)).await?;
        Ok(())
    }

    /// Has Tandem make one file of a recording, which takes minutes, and returns its address and size.
    async fn export(&self, id: &str, voice: Option<&str>) -> Result<(String, u64)> {
        ensure!(self.hands_out().await?, "This Tandem can’t hand out recordings yet. Update it to 0.11 or newer, then try again.");
        let at = format!("{}/api/v1/books/{id}/exports", self.url);
        let end = tokio::time::Instant::now() + Duration::from_secs(6 * 3600);
        let mut asked = false;
        let there = self.sounds(id, true).await?;
        let voice = there.iter().find(|(v, s)| voice.map_or(!s.made, |w| w == v)).context("Tandem no longer has this recording.")?.0.as_str();
        loop {
            let v = self.exports(id).await?;
            // There is one at a time for each book, and it may be of another voice.
            match v["exports"].as_array().into_iter().flatten().find(|e| e["kind"] == "m4b") {
                Some(e) if e["state"] == "running" => {}
                Some(e) if e["profile_id"] == voice && e["state"] == "done" => {
                    let file = e["file_url"].as_str().filter(|u| u.starts_with("/api/")).context("Tandem doesn’t say where the file is.")?;
                    return Ok((format!("{}{file}", self.url), e["bytes"].as_u64().unwrap_or(0)));
                }
                Some(e) if e["profile_id"] == voice && asked => bail!("Tandem couldn’t make a file of this recording. {}", e["error"].as_str().unwrap_or_default()),
                _ => {
                    send("Tandem", self.http.post(&at).bearer_auth(&self.key).json(&json!({ "kind": "m4b", "profile_id": voice }))).await?;
                    asked = true;
                }
            }
            ensure!(tokio::time::Instant::now() < end, "Tandem is still making the file after six hours.");
            tokio::time::sleep(Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 4 })).await;
        }
    }

    /// Adds a recording to an e-book: exactly the files that were chosen, or none.
    async fn record(&self, d: Delivery<'_>) -> Result<Vec<String>> {
        let pick = d.pick.context("Choose the e-book it belongs to first.")?;
        ensure!(!pick.files.is_empty(), "Choose at least one file.");
        ensure!(pick.files.len() <= AUDIO_FILES, "Tandem takes up to {AUDIO_FILES} files at once, and these are {}.", pick.files.len());
        ensure!(plain_id(&pick.home), "Tandem gave this book an id that Porterr can’t use.");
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
            let stream = futures_util::stream::once(open).try_flatten().inspect(move |c| progress(c.as_ref().map_or(0, |b| b.len() as u64)));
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
        if self.hands_out().await? { Ok("Connected".into()) } else { Ok("Connected. Books can be copied out of this Tandem with a user name and password, and recordings once it is 0.11 or newer".into()) }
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
    async fn took(&self, pick: &crate::db::Pick) -> Result<Took> {
        let v: Value = send("Tandem", self.http.get(format!("{}/api/v1/admin/books/{}/audiobook", self.url, pick.home)).bearer_auth(&self.key)).await?.json().await.context("Tandem sent an answer Porterr can’t read")?;
        let above = crate::recording::common(pick.files.iter().map(String::as_str));
        let mut sent: Vec<&str> = pick.files.iter().map(|f| &f[above.len()..]).collect();
        sent.sort_unstable();
        // An older try with the same files may have failed.
        let mine: Vec<&Value> = v["imports"].as_array().into_iter().flatten().filter(|i| {
            let mut names: Vec<&str> = i["files"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            names.sort_unstable();
            names == sent
        }).collect();
        Ok(if mine.iter().any(|i| i["state"] == "done") {
            Took::Yes
        } else if mine.iter().any(|i| i["state"] != "failed") {
            Took::NotYet
        } else {
            Took::No(mine.last().map_or("It no longer has the recording.", |i| i["message"].as_str().unwrap_or("It doesn’t say why.")).to_owned())
        })
    }
    async fn homes(&self) -> Result<Vec<Home>> {
        Ok(self.books().await?.iter().filter(|b| ready(b)).filter_map(|b| Some(Home { id: b["id"].as_str()?.to_owned(), meta: details(b), seconds: b["est_duration_ms"].as_u64().map(|ms| ms / 1000).filter(|s| *s > 0), taken: b["has_audiobook"].as_bool().unwrap_or(false) })).collect())
    }
    fn corrects(&self, _: &Work, media: Media) -> Result<String> {
        ensure!(media != Media::Audiobook, "Tandem calls a recording what its e-book is called. Correct the e-book instead.");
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
        if recording(work) {
            self.forget_recording(&self.import(work).await?).await?;
            return Ok(None);
        }
        send("Tandem", self.http.delete(format!("{}/api/v1/books/{}", self.url, id(work)?)).bearer_auth(&self.key)).await?;
        Ok(None)
    }
    async fn cover(&self, at: &[String], had: &str) -> Result<Found> {
        let Some(at) = at.first() else { return Ok(Found::None) };
        send_cover("Tandem", self.http.get(format!("{}{at}", self.url)).bearer_auth(&self.key), had).await
    }
    async fn undo(&self, done: &Value) -> Result<()> {
        self.patch(done["book"].as_str().context("no book")?, &done["details"]).await
    }

    async fn list(&self, media: &[Media], _: &[Media], _: &[PathBuf]) -> Result<Vec<Held>> {
        let books = self.books().await?;
        // Its list of books only says whether there is a recording. An older Tandem doesn't hand them out.
        let audio = media.contains(&Media::Audiobook) && !books.is_empty() && self.hands_out().await?;
        let of: Vec<(String, bool)> = books.iter().filter(|b| audio && ready(b)).filter_map(|b| Some((b["id"].as_str().filter(|i| plain_id(i))?.to_owned(), b["has_audiobook"] == true))).collect();
        let mut sounds: HashMap<String, Vec<(String, Sound)>> = futures_util::stream::iter(of).map(async |(id, recorded)| self.sounds(&id, recorded).await.map(|s| (id, s))).buffer_unordered(6).try_collect().await?;
        let mut out = vec![];
        for b in books.iter().filter(|b| ready(b)) {
            let meta = details(b);
            let id = b["id"].as_str().unwrap_or_default();
            if id.is_empty() || meta.title.is_empty() {
                continue;
            }
            // Its list says whether there is one, but not when it changes.
            let cover = Places { at: b["cover_url"].as_str().filter(|u| u.starts_with("/api/")).map(str::to_owned).into_iter().collect(), tag: String::new() };
            let mut add = |kind: Media, key: String, end: &str, meta: Meta, sound: Option<Sound>| {
                let work = Work { name: meta.title.clone(), files: vec![WorkFile { path: format!("{key}/{}.{end}", crate::layout::clean(&meta.title)), size: 0 }] };
                out.push(Held { shelved: Shelved { media: kind, key, work }, meta: Some(meta), shown: None, unseen: false, cover: cover.clone(), sound });
            };
            if media.contains(&Media::Book) {
                add(Media::Book, id.to_owned(), "epub", meta.clone(), None);
            }
            for (voice, sound) in sounds.remove(id).unwrap_or_default() {
                let narrator = sound.name.strip_prefix("Read by ").filter(|_| !sound.made).unwrap_or_default().to_owned();
                add(Media::Audiobook, format!("{id}/{voice}"), "m4b", Meta { narrator, ..meta.clone() }, Some(sound));
            }
        }
        Ok(out)
    }
    async fn fetch(&self, work: &Work, scratch: &Path) -> Result<PathBuf> {
        let id = id(work)?;
        let to = inside(scratch, &work.files[0].path)?;
        tokio::fs::create_dir_all(to.parent().context("no folder")?).await?;
        let (mut r, size) = if recording(work) {
            let (url, size) = self.export(id, voice(work)).await?;
            (send("Tandem", self.http.get(url).bearer_auth(&self.key).timeout(Duration::from_secs(6 * 3600))).await?, size)
        } else {
            let long = Duration::from_secs(1800);
            let r = self.http.get(format!("{}/api/v1/books/{id}/epub", self.url)).bearer_auth(&self.key).timeout(long).send().await;
            let r = match r {
                // Before 0.11 it only had them in its catalogue.
                Ok(r) if matches!(r.status().as_u16(), 404 | 405) && !self.hands_out().await? => {
                    ensure!(!self.username.is_empty() && !self.password.is_empty(), "This Tandem only hands out its books for a user name and password. Add them to the Tandem connection, or update Tandem to 0.11 or newer.");
                    send("Tandem", self.http.get(format!("{}/opds/books/{id}/download", self.url)).basic_auth(&self.username, Some(&self.password)).timeout(long)).await?
                }
                r => super::check("Tandem", r).await?,
            };
            (r, 0)
        };
        let mut file = tokio::fs::File::create(&to).await?;
        let mut got = 0;
        while let Some(c) = r.chunk().await.context("Tandem stopped in the middle of the book")? {
            got += c.len() as u64;
            tokio::io::AsyncWriteExt::write_all(&mut file, &c).await?;
        }
        ensure!(size == 0 || got == size, "Tandem stopped in the middle of the recording. Try again.");
        file.sync_all().await?;
        Ok(scratch.to_owned())
    }
    async fn remove(&self, work: &Work, files: &[String]) -> Result<()> {
        if recording(work) && !files.is_empty() {
            return self.forget_recording(&self.import(work).await?).await;
        }
        if !files.is_empty() {
            send("Tandem", self.http.delete(format!("{}/api/v1/books/{}", self.url, id(work)?)).bearer_auth(&self.key)).await?;
        }
        Ok(())
    }
}
