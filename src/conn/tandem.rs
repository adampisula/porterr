use super::{Delivery, Input, Kind, Library, Open, Type, field, send};
use crate::deliver::inside;
use crate::media::{self, Media, Meta, Work, WorkFile};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use std::sync::Arc;
use std::time::Duration;

pub static TYPE: Type = Type {
    kind: Kind::Library,
    id: "tandem",
    name: "Tandem",
    label: "TAN",
    about: "Uploads e-books to be read aloud.",
    media: &[Media::Book],
    fields: &[field("url", "Address", Input::Url).hint("Such as https://tandem.example.com").needed(), field("key", "Token", Input::Secret).hint("It must belong to an admin").needed()],
    open: |s, http| Ok(Open::Library(Arc::new(Tandem { http: http.clone(), url: s.url("url")?, key: s.get("key").into() }))),
};

/// What Tandem reads, best first.
const FORMATS: &[&str] = &["epub", "azw3", "mobi", "azw", "fb2", "docx", "rtf", "lit", "pdf", "txt"];
const LIMIT: u64 = 200 << 20;

struct Tandem {
    http: reqwest::Client,
    url: String,
    key: String,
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
}
