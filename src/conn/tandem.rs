use super::{Delivery, Held, Input, Kind, Library, Open, Type, field, send};
use crate::deliver::inside;
use crate::media::{self, Media, Meta, Shelved, Work, WorkFile};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub static TYPE: Type = Type {
    kind: Kind::Library,
    id: "tandem",
    name: "Tandem",
    label: "TAN",
    about: "Uploads e-books to be read aloud.",
    media: &[Media::Book],
    fields: &[field("url", "Address", Input::Url).hint("Such as https://tandem.example.com").needed(), field("key", "Token", Input::Secret).hint("It must belong to an admin").needed(), field("username", "User name", Input::Text).hint("Only to copy books out of Tandem, which asks for a password there"), field("password", "Password", Input::Secret)],
    open: |s, http| Ok(Open::Library(Arc::new(Tandem { http: http.clone(), url: s.url("url")?, key: s.get("key").into(), username: s.get("username").into(), password: s.get("password").into() }))),
};

/// What Tandem reads, best first.
const FORMATS: &[&str] = &["epub", "azw3", "mobi", "azw", "fb2", "docx", "rtf", "lit", "pdf", "txt"];
const LIMIT: u64 = 200 << 20;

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

fn pick(work: &Work) -> Result<&WorkFile> {
    let f = FORMATS.iter().find_map(|e| work.files.iter().find(|f| media::ext(&f.path) == *e)).context("Tandem can’t read any of these files.")?;
    ensure!(f.size <= LIMIT, "This file is larger than the 200 MB that Tandem takes.");
    Ok(f)
}

#[async_trait]
impl Library for Tandem {
    async fn test(&self) -> Result<String> {
        send("Tandem", self.http.get(format!("{}/api/v1/books", self.url)).bearer_auth(&self.key)).await?.json::<serde_json::Value>().await.context("Something answered at this address, but it isn’t Tandem")?;
        Ok("Connected".into())
    }
    fn preview(&self, work: &Work, _: &Meta, _: Media) -> Result<Vec<String>> {
        Ok(vec![format!("Upload of {}", media::file_name(&pick(work)?.path))])
    }
    fn takes(&self, work: &Work, _: &Meta, _: Media) -> Result<Vec<(String, Option<PathBuf>)>> {
        Ok(vec![(pick(work)?.path.clone(), None)])
    }
    fn size(&self, work: &Work, _: &Meta, _: Media) -> Result<u64> {
        Ok(pick(work)?.size)
    }
    async fn deliver(&self, d: Delivery<'_>) -> Result<Vec<String>> {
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

    async fn list(&self, _: &[Media], _: &[PathBuf]) -> Result<Vec<Held>> {
        let v: Value = send("Tandem", self.http.get(format!("{}/api/v1/books", self.url)).bearer_auth(&self.key)).await?.json().await.context("Something answered at this address, but it isn’t Tandem")?;
        let books = v["books"].as_array().into_iter().flatten().filter(|b| b["status"].as_str().is_none_or(|s| s == "ready"));
        Ok(books.filter_map(|b| {
            let text = |k: &str| b[k].as_str().unwrap_or_default().trim().to_owned();
            let number = |k: &str| b[k].as_f64().map(|n| n.to_string()).unwrap_or_default();
            let (id, title) = (text("id"), text("title"));
            let meta = Meta { title: title.clone(), authors: text("author").split([',', ';', '&']).map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect(), series: text("series"), number: number("series_index"), year: number("year"), language: text("language"), ..Meta::default() };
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
