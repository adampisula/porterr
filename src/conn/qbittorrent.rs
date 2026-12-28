use super::{Client, Field, Input, Kind, Open, Remote, Source, Type, check, field};
use crate::media::{ALL, Media};
use crate::torrent::Torrent;
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use reqwest::multipart::{Form, Part};
use reqwest::{RequestBuilder, StatusCode, header};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

pub static TYPE: Type = Type {
    kind: Kind::Client,
    id: "qbittorrent",
    name: "qBittorrent",
    label: "QBT",
    about: "Downloads the torrents.",
    media: ALL,
    fields: FIELDS,
    open: |s, http| {
        let pair = (s.get("remote_folder").trim_end_matches('/').to_owned(), s.get("local_folder").trim_end_matches('/').to_owned());
        ensure!(pair.0.is_empty() == pair.1.is_empty(), "Fill in both download folders, or neither.");
        Ok(Open::Client(Arc::new(Qbittorrent {
            http: http.clone(),
            url: s.url("url")?,
            username: s.get("username").into(),
            password: s.get("password").into(),
            key: s.get("key").into(),
            categories: ALL.iter().map(|m| (*m, s.get(category(*m)).to_owned())).collect(),
            mapping: Some(pair).filter(|p| !p.0.is_empty()),
            cookie: Mutex::new(None),
        })))
    },
};

const FIELDS: &[Field] = &[
    field("url", "Address", Input::Url).hint("The address of its web page, such as http://192.168.1.20:8080").needed(),
    field("username", "User name", Input::Text).hint("Leave empty if it needs no sign-in, or if you use an API key"),
    field("password", "Password", Input::Secret),
    field("key", "API key", Input::Secret).hint("Instead of a password, from qBittorrent 5.2 on"),
    field("audiobook_category", "Category for audiobooks", Input::Text).default("audiobooks").only(Media::Audiobook),
    field("book_category", "Category for books", Input::Text).default("books").only(Media::Book),
    field("comic_category", "Category for comics", Input::Text).default("comics").only(Media::Comic),
    field("remote_folder", "Download folder in qBittorrent", Input::Text).hint("Only when both see the same files under different paths, such as /downloads"),
    field("local_folder", "The same folder in Porterr", Input::Text).hint("Such as /media/downloads/torrents"),
];

fn category(m: Media) -> &'static str {
    match m {
        Media::Audiobook => "audiobook_category",
        Media::Book => "book_category",
        Media::Comic => "comic_category",
    }
}

struct Qbittorrent {
    http: reqwest::Client,
    url: String,
    username: String,
    password: String,
    key: String,
    categories: Vec<(Media, String)>,
    mapping: Option<(String, String)>,
    cookie: Mutex<Option<String>>,
}

#[derive(Deserialize)]
struct Info {
    hash: String,
    #[serde(default)]
    infohash_v1: String,
    #[serde(default)]
    infohash_v2: String,
    name: String,
    progress: f64,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    eta: i64,
    state: String,
    save_path: String,
}
#[derive(Deserialize)]
struct File {
    name: String,
    size: u64,
    #[serde(default = "one")]
    priority: i64,
}
fn one() -> i64 {
    1
}

impl Qbittorrent {
    async fn sign_in(&self) -> Result<Option<String>> {
        if !self.key.is_empty() || self.username.is_empty() {
            return Ok(None);
        }
        let r = self.http.post(format!("{}/api/v2/auth/login", self.url)).form(&[("username", &self.username), ("password", &self.password)]).send().await;
        if matches!(&r, Ok(r) if r.status() == StatusCode::UNAUTHORIZED) {
            // Its start page is open to everyone, unless it refuses the address itself.
            let start = self.http.get(&self.url).send().await;
            ensure!(!start.is_ok_and(|s| s.status() == StatusCode::UNAUTHORIZED), "qBittorrent refuses this address, whatever the password. The port in the address has to be the one set in qBittorrent under Web UI (WEBUI_PORT in Docker), or turn off “Enable Host header validation” there.");
        }
        if matches!(&r, Ok(r) if r.status() == StatusCode::FORBIDDEN) {
            bail!("qBittorrent has locked Porterr out for a while after too many wrong passwords.");
        }
        let r = check("qBittorrent", r).await?;
        let cookies: Vec<_> = r.headers().get_all(header::SET_COOKIE).iter().filter_map(|c| c.to_str().ok()?.split(';').next().map(str::to_owned)).collect();
        // Before 5.2 a wrong password also answers 200, with the text "Fails."
        ensure!(r.text().await.unwrap_or_default().trim() != "Fails.", "qBittorrent refused the sign-in. Check the user name and password.");
        Ok(Some(cookies.join("; ")).filter(|c| !c.is_empty()))
    }

    /// Signs in when needed, and once more when the session has ended.
    async fn call(&self, make: impl Fn() -> Result<RequestBuilder>) -> Result<reqwest::Response> {
        for fresh in [false, true] {
            let cookie = {
                let mut c = self.cookie.lock().await;
                if fresh || c.is_none() {
                    *c = self.sign_in().await?;
                }
                c.clone()
            };
            let mut r = make()?;
            if let Some(c) = cookie {
                r = r.header(header::COOKIE, c);
            }
            if !self.key.is_empty() {
                r = r.bearer_auth(&self.key);
            }
            let answer = r.send().await;
            let ended = matches!(&answer, Ok(a) if a.status() == StatusCode::FORBIDDEN);
            if ended && !fresh && self.key.is_empty() && !self.username.is_empty() {
                continue;
            }
            return check("qBittorrent", answer).await;
        }
        bail!("qBittorrent refused the sign-in.")
    }
    fn get(&self, path: &str) -> RequestBuilder {
        self.http.get(format!("{}/api/v2/{path}", self.url))
    }
    fn local(&self, path: &str) -> PathBuf {
        if let Some((remote, local)) = &self.mapping && let Ok(rest) = Path::new(path).strip_prefix(remote) {
            return Path::new(local).join(rest);
        }
        path.into()
    }
}

#[async_trait]
impl Client for Qbittorrent {
    async fn test(&self) -> Result<String> {
        let version = self.call(|| Ok(self.get("app/version"))).await?.text().await?;
        ensure!(version.starts_with('v') && version.len() < 40, "Something answered at this address, but it isn’t qBittorrent.");
        if let Some((_, local)) = &self.mapping {
            ensure!(Path::new(local).is_dir(), "qBittorrent works, but Porterr can’t see the folder {local}.");
        }
        Ok(format!("Connected to qBittorrent {}", version.trim_start_matches('v')))
    }

    async fn add(&self, source: Source, torrent: &Torrent, media: Media) -> Result<()> {
        // It may already be there, for example when it was added by hand. Then follow that one.
        let known = self.list().await?.iter().any(|r| r.hashes.iter().any(|h| torrent.hashes().contains(h)));
        if known {
            return Ok(());
        }
        let category = self.categories.iter().find(|(m, _)| *m == media).map(|(_, c)| c.clone()).unwrap_or_default();
        let r = self
            .call(|| {
                let form = Form::new().text("category", category.clone()).text("autoTMM", "true");
                let form = match &source {
                    Source::Magnet(m) => form.text("urls", m.clone()),
                    Source::File { name, bytes } => form.part("torrents", Part::bytes(bytes.clone()).file_name(name.clone()).mime_str("application/x-bittorrent")?),
                };
                Ok(self.http.post(format!("{}/api/v2/torrents/add", self.url)).multipart(form))
            })
            .await?;
        let said = r.text().await.unwrap_or_default();
        ensure!(said.trim() != "Fails.", "qBittorrent refused this torrent.");
        Ok(())
    }

    async fn list(&self) -> Result<Vec<Remote>> {
        let all: Vec<Info> = self.call(|| Ok(self.get("torrents/info"))).await?.json().await.context("qBittorrent sent an answer Porterr can’t read")?;
        Ok(all
            .into_iter()
            .map(|t| {
                let busy = t.state.starts_with("checking") || matches!(t.state.as_str(), "moving" | "metaDL" | "forcedMetaDL" | "allocating" | "unknown");
                Remote {
                    done: t.progress >= 1.0 && t.size > 0 && !busy && t.state != "missingFiles",
                    error: match t.state.as_str() {
                        "error" => Some("qBittorrent reports an error with this torrent.".into()),
                        "missingFiles" => Some("The downloaded files are missing.".into()),
                        _ => None,
                    },
                    hashes: [t.hash, t.infohash_v1, t.infohash_v2].into_iter().filter(|h| !h.is_empty()).map(|h| h.to_lowercase()).collect(),
                    name: t.name,
                    progress: t.progress,
                    size: t.size.max(0) as u64,
                    // 8640000 stands for "never".
                    eta: Some(t.eta).filter(|e| *e > 0 && *e < 8_640_000),
                    root: self.local(&t.save_path),
                }
            })
            .collect())
    }

    async fn files(&self, hash: &str) -> Result<Vec<(String, u64)>> {
        let all: Vec<File> = self.call(|| Ok(self.get("torrents/files").query(&[("hash", hash)]))).await?.json().await.context("qBittorrent sent an answer Porterr can’t read")?;
        Ok(all.into_iter().filter(|f| f.priority > 0).map(|f| (f.name, f.size)).collect())
    }
}
