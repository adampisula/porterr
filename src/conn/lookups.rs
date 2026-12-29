use super::{Input, Kind, Lookup, Open, Query, Type, field, send};
use crate::media::{Media, Meta};
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::sync::Arc;

pub static OPEN_LIBRARY: Type = Type {
    kind: Kind::Lookup,
    id: "openlibrary",
    name: "Open Library",
    label: "OL",
    about: "Books and graphic novels. Free, no account.",
    media: &[Media::Book, Media::Comic, Media::Audiobook],
    fields: &[],
    open: |_, http| Ok(Open::Lookup(Arc::new(OpenLibrary(http.clone())))),
};
pub static AUDIBLE: Type = Type {
    kind: Kind::Lookup,
    id: "audible",
    name: "Audible",
    label: "AUD",
    about: "Audiobooks, with series and narrators. Free, no account.",
    media: &[Media::Audiobook],
    fields: &[field("region", "Shop", Input::Text).hint("The end of its address: com, co.uk, de, fr, it, es, ca, com.au, in or co.jp").default("com")],
    open: |s, http| {
        let region = s.get("region").trim_start_matches('.');
        anyhow::ensure!(["com", "co.uk", "de", "fr", "it", "es", "ca", "com.au", "in", "co.jp"].contains(&region), "Audible has no shop at audible.{region}.");
        Ok(Open::Lookup(Arc::new(Audible(http.clone(), region.to_owned()))))
    },
};
pub static ANILIST: Type = Type {
    kind: Kind::Lookup,
    id: "anilist",
    name: "AniList",
    label: "ANI",
    about: "Manga. Free, no account.",
    media: &[Media::Comic],
    fields: &[],
    open: |_, http| Ok(Open::Lookup(Arc::new(AniList(http.clone())))),
};
pub static COMIC_VINE: Type = Type {
    kind: Kind::Lookup,
    id: "comicvine",
    name: "Comic Vine",
    label: "CV",
    about: "Western comics. Needs a free API key.",
    media: &[Media::Comic],
    fields: &[field("key", "API key", Input::Secret).hint("From comicvine.gamespot.com/api").needed()],
    open: |s, http| Ok(Open::Lookup(Arc::new(ComicVine(http.clone(), s.get("key").to_owned())))),
};

struct OpenLibrary(reqwest::Client);
struct Audible(reqwest::Client, String);
struct AniList(reqwest::Client);
struct ComicVine(reqwest::Client, String);

fn text(v: &Value) -> String {
    v.as_str().map(str::to_owned).or(v.as_i64().map(|n| n.to_string())).unwrap_or_default()
}
fn names<'a>(v: &'a Value, key: &str) -> Vec<String> {
    v.as_array().into_iter().flatten().map(|a: &'a Value| text(&a[key])).filter(|s| !s.is_empty()).collect()
}
fn year(v: &Value) -> String {
    text(v).chars().take(4).collect()
}
async fn json_of(who: &str, r: reqwest::RequestBuilder) -> Result<Value> {
    send(who, r).await?.json().await.with_context(|| format!("{who} sent an answer Porterr can’t read"))
}

#[async_trait]
impl Lookup for OpenLibrary {
    async fn search(&self, q: &Query) -> Result<Vec<Meta>> {
        let mut query = vec![("fields", "title,author_name,first_publish_year,cover_i,series_name,series_position"), ("limit", "8"), ("title", q.title.as_str())];
        if !q.author.is_empty() {
            query.push(("author", &q.author));
        }
        let v = json_of("Open Library", self.0.get("https://openlibrary.org/search.json").query(&query)).await?;
        Ok(v["docs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| {
                // The first with a number. The others are often lists of prizes and editions.
                let (series, number) = d["series_name"].as_array().into_iter().flatten().zip(d["series_position"].as_array().into_iter().flatten()).map(|(s, n)| (text(s), text(n))).find(|(s, n)| !s.is_empty() && n.parse::<f64>().is_ok()).unwrap_or_default();
                (d, series, number)
            })
            .map(|(d, series, number)| Meta {
                title: text(&d["title"]),
                series,
                number,
                // Later names are often translators and editors.
                authors: d["author_name"].as_array().into_iter().flatten().map(text).take(2).collect(),
                year: text(&d["first_publish_year"]),
                cover: d["cover_i"].as_i64().map(|c| format!("https://covers.openlibrary.org/b/id/{c}-M.jpg")).unwrap_or_default(),
                ..Meta::default()
            })
            .collect())
    }
}

#[async_trait]
impl Lookup for Audible {
    async fn search(&self, q: &Query) -> Result<Vec<Meta>> {
        let mut query = vec![("num_results", "8"), ("products_sort_by", "Relevance"), ("response_groups", "contributors,product_desc,product_attrs,series,media"), ("title", q.title.as_str())];
        if !q.author.is_empty() {
            query.push(("author", &q.author));
        }
        let v = json_of("Audible", self.0.get(format!("https://api.audible.{}/1.0/catalog/products", self.1)).query(&query)).await?;
        Ok(v["products"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                // Its own series rather than a larger or a smaller one: “Dune”, not “The Dune Sequence”.
                let series = p["series"].as_array().into_iter().flatten().min_by_key(|s| (text(&s["sequence"]).is_empty(), text(&s["title"]).chars().count())).unwrap_or(&Value::Null);
                // Positions such as "1-3" or "2, Dramatized" keep their first number.
                let number: String = text(&series["sequence"]).chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == '.').collect();
                Meta {
                    title: text(&p["title"]).replace(" (Unabridged)", ""),
                    authors: names(&p["authors"], "name").into_iter().filter(|a| !a.contains(" - ")).collect(),
                    series: text(&series["title"]),
                    number: number.trim_end_matches('.').to_owned(),
                    year: year(&p["release_date"]),
                    narrator: names(&p["narrators"], "name").join(", "),
                    language: text(&p["language"]),
                    asin: text(&p["asin"]),
                    cover: text(&p["product_images"]["500"]),
                    ..Meta::default()
                }
            })
            .collect())
    }
}

#[async_trait]
impl Lookup for AniList {
    async fn search(&self, q: &Query) -> Result<Vec<Meta>> {
        let query = "query($s: String) { Page(perPage: 8) { media(search: $s, type: MANGA) { format title { romaji english } startDate { year } coverImage { large } staff(perPage: 6) { edges { role node { name { full } } } } } } }";
        let v = json_of("AniList", self.0.post("https://graphql.anilist.co").json(&json!({ "query": query, "variables": { "s": q.title } }))).await?;
        Ok(v["data"]["Page"]["media"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["format"] != "NOVEL")
            .map(|m| Meta {
                title: Some(text(&m["title"]["english"])).filter(|t| !t.is_empty()).unwrap_or_else(|| text(&m["title"]["romaji"])),
                authors: m["staff"]["edges"].as_array().into_iter().flatten().filter(|e| text(&e["role"]).starts_with("Story") || text(&e["role"]).starts_with("Original")).map(|e| text(&e["node"]["name"]["full"])).take(2).collect(),
                year: text(&m["startDate"]["year"]),
                cover: text(&m["coverImage"]["large"]),
                ..Meta::default()
            })
            .collect())
    }
    async fn test(&self) -> Result<String> {
        self.search(&Query { title: "Berserk".into(), author: String::new(), media: Media::Comic }).await?;
        Ok("Connected".into())
    }
}

#[async_trait]
impl Lookup for ComicVine {
    async fn search(&self, q: &Query) -> Result<Vec<Meta>> {
        let v = json_of("Comic Vine", self.0.get("https://comicvine.gamespot.com/api/search/").query(&[("api_key", self.1.as_str()), ("format", "json"), ("resources", "volume"), ("limit", "8"), ("field_list", "name,start_year,image,publisher"), ("query", &q.title)])).await?;
        anyhow::ensure!(v["status_code"] == 1, "Comic Vine answered: {}", text(&v["error"]));
        Ok(v["results"].as_array().into_iter().flatten().map(|r| Meta { title: text(&r["name"]), year: year(&r["start_year"]), cover: text(&r["image"]["small_url"]), ..Meta::default() }).collect())
    }
}
