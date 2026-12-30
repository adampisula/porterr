//! What is in a download: which files matter, which books they make up, and what the files and
//! their names say about themselves.

use crate::layout::Vars;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Media {
    Audiobook,
    Book,
    Comic,
}

pub const ALL: &[Media] = &[Media::Audiobook, Media::Book, Media::Comic];

const AUDIO: &[&str] = &["m4b", "mp3", "m4a", "flac", "ogg", "oga", "opus", "aac", "wma", "mp4", "wav", "aiff", "aif", "mka", "mp2", "ape", "wv"];
const BOOK: &[&str] = &["epub", "azw3", "kepub", "mobi", "azw", "fb2", "pdf", "djvu", "docx", "rtf", "lit", "txt"];
const COMIC: &[&str] = &["cbz", "cbr", "cb7", "cbt", "epub", "pdf"];
/// Travel along with an audiobook.
const BESIDE_AUDIO: &[&str] = &["jpg", "jpeg", "png", "webp", "opf", "cue", "pdf", "epub"];

impl Media {
    pub fn word(self) -> &'static str {
        match self {
            Media::Audiobook => "audiobook",
            Media::Book => "book",
            Media::Comic => "comic",
        }
    }
    pub fn parse(s: &str) -> Option<Media> {
        ALL.iter().copied().find(|m| m.word() == s || format!("{}s", m.word()) == s)
    }
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Media::Audiobook => AUDIO,
            Media::Book => BOOK,
            Media::Comic => COMIC,
        }
    }
}

pub fn ext(path: &str) -> String {
    file_name(path).rsplit_once('.').map_or(String::new(), |(_, e)| e.to_ascii_lowercase())
}
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}
pub fn stem(path: &str) -> &str {
    let n = file_name(path);
    n.rsplit_once('.').filter(|(s, _)| !s.is_empty()).map_or(n, |(s, _)| s)
}
fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// The type that most of the bytes suggest, or nothing when no file is known.
pub fn guess_media(files: &[(String, u64)]) -> Option<Media> {
    let mut sizes = [0u64; 3];
    for (path, size) in files {
        let e = ext(path);
        let e = e.as_str();
        let slot = if AUDIO.contains(&e) { 0 } else if e.starts_with("cb") && COMIC.contains(&e) { 2 } else if BOOK.contains(&e) { 1 } else { continue };
        sizes[slot] += size.max(&1);
    }
    let best = (0..3).max_by_key(|i| sizes[*i])?;
    (sizes[best] > 0).then(|| ALL[best])
}

/// What is known about a book. Everything but the title may be missing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub title: String,
    pub authors: Vec<String>,
    pub series: String,
    pub number: String,
    pub year: String,
    pub narrator: String,
    pub language: String,
    pub isbn: String,
    pub asin: String,
    pub cover: String,
}

impl Meta {
    pub fn vars(&self) -> Vars {
        let mut v = Vars::new();
        let mut put = |k, s: &str| {
            if !s.trim().is_empty() {
                v.insert(k, s.trim().to_owned());
            }
        };
        put("title", &self.title);
        put("author", self.authors.first().map_or("", String::as_str));
        put("authors", &self.authors.join(", "));
        put("series", &self.series);
        // A number means nothing without its series.
        put("number", if self.series.trim().is_empty() { "" } else { &self.number });
        put("year", &self.year);
        put("narrator", &self.narrator);
        put("language", &self.language);
        put("isbn", &self.isbn);
        put("asin", &self.asin);
        v
    }
}

/// One book, audiobook or comic series inside a download.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Work {
    pub name: String,
    /// Relative to the download folder.
    pub files: Vec<WorkFile>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkFile {
    pub path: String,
    pub size: u64,
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("valid pattern")
}
macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re($re));
    };
}
pattern!(DISC, r"(?i)^(?:(?:cd|dis[ck]|part|side)[\s_.-]*\d+(?:\s*(?:of|/)\s*\d+)?|(?:cd|dis[ck])[\s_.-]*\d+(?:\s*of\s*\d+)?\s*[-–_:(\[].*)$");
pattern!(DISC_AT_END, r"(?i)^(.*\w.*?)[\s_.,-]*[\s_.,(\[-](?:cd|dis[ck])[\s_.-]*\d+(?:\s*of\s*\d+)?[)\]]?$");
pattern!(DIGITS, r"\d+");
pattern!(BRACKETS, r"\[[^\]]*\]|\{[^}]*\}");
pattern!(PARENS, r"\(([^)]*)\)");
pattern!(YEAR, r"^(1[5-9]\d\d|20\d\d)$");
pattern!(NOISE, r"(?i)\b(unabridged|abridged|audiobook|audio book|retail|m4b|mp3|epub|mobi|azw3|pdf|cbz|cbr|\d{2,3} ?kbps|\d{2,3}k|digital|scan)\b|\b\d\d\.\d\d\.\d\d\b");
pattern!(VOLUME, r"(?i)(?:^|[\s,._-])(?:volume|vol|tome?|v)\.?\s*(\d+(?:\.\d+)?)\b");
pattern!(CHAPTER, r"(?i)(?:^|[\s,._-])(?:chapter|chap|ch|c|issue)\.?\s*(\d+(?:\.\d+)?)\b|#\s*(\d+(?:\.\d+)?)");
pattern!(TRAILING, r"\s(\d{1,4}(?:\.\d+)?)$");
pattern!(SERIES_NO, r"(?i)^(.*?)[\s,#]*(?:book|vol\.?|volume|#)?\s*(\d+(?:\.\d+)?)$");
pattern!(NUMBERED, r"(?i)^(.*?\w.*?)(?:[\s,:(\[-]+(book|volume|vol|part|no|nr)\.?\s*#?|[\s,:(\[]*(#)|[\s,(\[]+)\s*0*(\d{1,3}(?:\.\d+)?)[)\]]?$");
pattern!(PLACE, r"^(?:the )?(?:(?:book|volume|vol|novel) (?:\d+|one|two|three|four|five|six|seven|eight|nine|ten)|(?:first|second|third|fourth|fifth|sixth|seventh|eighth|ninth|tenth) (?:book|novel|volume)) (?:in|of) |\w.* book (?:\d+|one|two|three|four|five|six|seven|eight|nine|ten)$");
pattern!(LEADING, r"^\d{1,3}(?:\.\d+)?\s*[-._]\s+");
pattern!(BY, r"(?i)^(.+?)\s+by\s+(.+)$");

/// The folder of an audiobook: the one that holds its discs, or “Dune” for “Dune CD1” and “Dune CD2”.
fn home(path: &str) -> String {
    let mut d = folder(path);
    while DISC.is_match(file_name(d)) {
        d = folder(d);
    }
    match DISC_AT_END.captures(file_name(d)) {
        Some(c) if folder(d).is_empty() => c[1].to_owned(),
        Some(c) => format!("{}/{}", folder(d), &c[1]),
        None => d.to_owned(),
    }
}

/// A taste of the real thing, as many downloads have: “Sample/x.mp3”, “x-sample.mp3”.
pub fn is_sample(path: &str) -> bool {
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|[\s._(\[-])samples?[)\]]?$").unwrap());
    let word = |s: &str| matches!(s.to_lowercase().as_str(), "sample" | "samples");
    path.split('/').rev().skip(1).any(word) || END.is_match(stem(path))
}

/// Sorts the files of a download into the books they make up.
pub fn works(torrent: &str, files: &[(String, u64)], media: Media) -> Vec<Work> {
    let mut known: Vec<&(String, u64)> = files.iter().filter(|(p, _)| media.extensions().contains(&ext(p).as_str()) && !stem(p).starts_with("._")).collect();
    if known.iter().any(|f| !is_sample(&f.0)) {
        known.retain(|f| !is_sample(&f.0));
    }
    let mut groups: BTreeMap<String, Work> = BTreeMap::new();
    let mut add = |key: String, name: &str, f: &(String, u64)| {
        groups.entry(key).or_insert_with(|| Work { name: name.to_owned(), files: vec![] }).files.push(WorkFile { path: f.0.clone(), size: f.1 });
    };
    match media {
        Media::Audiobook => {
            // One folder is one audiobook, with its discs. Several m4b files with different names are several.
            for f in &known {
                let dir = home(&f.0);
                let single = |p: &str| matches!(ext(p).as_str(), "m4b" | "m4a");
                let shape = |p: &str| DIGITS.replace_all(stem(p), "").into_owned();
                let apart = known.iter().filter(|g| home(&g.0) == dir).any(|g| shape(&g.0) != shape(&f.0)) && known.iter().filter(|g| home(&g.0) == dir).all(|g| single(&g.0));
                if apart {
                    add(f.0.clone(), stem(&f.0), f);
                } else {
                    let name = if dir.is_empty() { stem(&f.0) } else { file_name(&dir) };
                    add(dir.clone(), name, f);
                }
            }
        }
        // The same book in several formats is one book.
        Media::Book => known.iter().for_each(|f| add(plain(stem(&f.0)), stem(&f.0), f)),
        Media::Comic => {
            for f in &known {
                let series = comic(stem(&f.0)).title;
                let name = if plain(&series).is_empty() { torrent.to_owned() } else { series };
                add(plain(&name), &name, f);
            }
        }
    }
    let mut out: Vec<Work> = groups.into_values().collect();
    if media == Media::Audiobook {
        let beside = files.iter().filter(|(p, _)| BESIDE_AUDIO.contains(&ext(p).as_str()));
        for f in beside {
            let d = folder(&f.0);
            // Only when the folder holds a single audiobook, or it is unclear whose cover it is.
            let near = |x: &str| {
                let at = home(x);
                // Above discs that carry the title themselves, there is no folder for the audiobook alone.
                at == d || at == home(&f.0) || folder(&at) == d && !folder(x).starts_with(&format!("{at}/")) && folder(x) != at
            };
            let mut owners: Vec<&mut Work> = out.iter_mut().filter(|w| near(&w.files[0].path)).collect();
            if let [w] = owners.as_mut_slice() {
                w.files.push(WorkFile { path: f.0.clone(), size: f.1 });
            }
        }
    }
    out
}

/// One thing a library holds. The key stays the same when files are added to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Shelved {
    pub media: Media,
    pub key: String,
    pub work: Work,
}

/// Sorts the files of a whole library, which holds many downloads and maybe several types. `media` are
/// the types to look for, and `ours` those it is meant for, which decide about files that could be either.
pub fn shelve(files: &[(String, u64)], media: &[Media], ours: &[Media]) -> Vec<Shelved> {
    let known = |list: &[&str], p: &str| list.contains(&ext(p).as_str()) && !stem(p).starts_with("._");
    let mut out = vec![];
    let mut used = std::collections::HashSet::new();
    if media.contains(&Media::Audiobook) {
        let mut homes: BTreeMap<String, Vec<(String, u64)>> = BTreeMap::new();
        for f in files {
            let home = home(&f.0);
            // Files right in the library's own folder have nothing to do with each other.
            homes.entry(if home.is_empty() { f.0.clone() } else { home }).or_default().push(f.clone());
        }
        // In a library for books, an e-book beside a recording is a book.
        if !ours.contains(&Media::Audiobook) {
            homes.values_mut().for_each(|g| g.retain(|f| !BOOK.contains(&ext(&f.0).as_str())));
        }
        for (home, group) in homes.iter().filter(|(_, g)| g.iter().any(|f| known(AUDIO, &f.0))) {
            let found = works(file_name(home), group, Media::Audiobook);
            let alone = found.len() == 1;
            for work in found {
                used.extend(work.files.iter().map(|f| f.path.clone()));
                let key = if alone { home.clone() } else { work.files[0].path.clone() };
                out.push(Shelved { media: Media::Audiobook, key, work });
            }
        }
    }
    // Notes beside a recording are no book.
    let heard: std::collections::HashSet<String> = used.iter().map(|f: &String| folder(f).to_owned()).filter(|d| !d.is_empty()).collect();
    let (books, comics) = (media.contains(&Media::Book), ours.contains(&Media::Comic) && !ours.contains(&Media::Book));
    let mut groups: BTreeMap<(Media, String), Work> = BTreeMap::new();
    for f in files.iter().filter(|f| !used.contains(&f.0) && !(ext(&f.0) == "txt" && heard.contains(folder(&f.0)))) {
        let archive = ext(&f.0).starts_with("cb");
        let (m, key, name) = if media.contains(&Media::Comic) && known(COMIC, &f.0) && (archive || comics || !books) {
            // “Berserk/v01.cbz” only says its series in the folder.
            let parts = std::iter::once(stem(&f.0)).chain(folder(&f.0).rsplit('/'));
            let name = parts.map(|p| comic(p).title).find(|t| !plain(t).is_empty()).unwrap_or_else(|| stem(&f.0).to_owned());
            (Media::Comic, plain(&name), name)
        } else if books && known(BOOK, &f.0) {
            (Media::Book, format!("{}/{}", folder(&f.0), plain(stem(&f.0))), stem(&f.0).to_owned())
        } else {
            continue;
        };
        groups.entry((m, key)).or_insert_with(|| Work { name, files: vec![] }).files.push(WorkFile { path: f.0.clone(), size: f.1 });
    }
    out.extend(groups.into_iter().map(|((media, key), work)| Shelved { media, key, work }));
    out
}

/// How a name can be read when the folders around it may say more, as in “Author/Series/2 - Title”.
pub fn shelf_readings(work: &Work, media: Media) -> Vec<Meta> {
    if media == Media::Comic {
        return vec![Meta { title: work.name.clone(), ..Meta::default() }];
    }
    let bare = LEADING.replace(&work.name, "").into_owned();
    let mut out = readings(if plain(&bare).is_empty() { &work.name } else { &bare });
    // “Title - Subtitle (Author)”
    if let Some(a) = PARENS.captures(&bare).map(|c| c[1].trim().to_owned()).filter(|a| !YEAR.is_match(a) && a.contains(' ')) {
        out.push(Meta { title: tidy(&strip(&bare).0), authors: vec![a], ..Meta::default() });
    }
    let title = out[0].title.clone();
    let mut dir = folder(&work.files[0].path);
    while !dir.is_empty() {
        let name = file_name(dir);
        if !DISC.is_match(name) && name != work.name {
            let (s, _) = strip(name);
            out.extend(s.split(" - ").map(tidy).filter(|a| !plain(a).is_empty()).map(|a| Meta { title: title.clone(), authors: vec![a], ..Meta::default() }));
        }
        dir = folder(dir);
    }
    out
}

/// What to call it until something better is known.
pub fn guess(work: &Work, media: Media) -> Meta {
    if media != Media::Comic && work.name.contains(" -- ") {
        return readings(&work.name).remove(0);
    }
    let name = if media == Media::Comic { work.name.clone() } else { tidy(&strip(&LEADING.replace(&work.name, "")).0) };
    Meta { title: if plain(&name).is_empty() { work.name.clone() } else { name }, ..Meta::default() }
}

/// Which disc folders a file sits in, below the folder of its audiobook.
pub fn disc(path: &str) -> Option<&str> {
    let (all, mut d) = (folder(path), folder(path));
    while DISC.is_match(file_name(d)) {
        d = folder(d);
    }
    let above = if DISC_AT_END.is_match(file_name(d)) { folder(d) } else { d };
    Some(all[above.len()..].trim_start_matches('/')).filter(|d| !d.is_empty())
}
pub fn is_audio(path: &str) -> bool {
    AUDIO.contains(&ext(path).as_str())
}

/// Lower case letters and digits only, without accents, for comparing names.
pub fn plain(s: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    let s = s.replace(['ł', 'Ł'], "l").replace(['ø', 'Ø'], "o").replace('&', " and ");
    let s: String = s.nfkd().filter(|c| !is_combining_mark(*c) && !"'’`".contains(*c)).flat_map(char::to_lowercase).map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The name of a series and the number that was written into it, as in “Dune 2” or “Dune, Book 2”, and
/// whether a word or sign says that it is a number. “Area 51” looks the same, so the caller decides.
pub fn numbered(series: &str) -> Option<(String, String, bool)> {
    let c = NUMBERED.captures(series.trim())?;
    Some((c[1].trim_end_matches([' ', ',', ':', '-', '(', '[']).to_owned(), c[4].to_owned(), c.get(2).or(c.get(3)).is_some()))
}
/// Takes the number out of the name of a series when it is certain to be one, since it has its own place.
pub fn unnumber(m: &mut Meta) {
    if let Some((name, n, plainly)) = numbered(&m.series) && (plainly || n.parse::<f64>().ok() == m.number.parse::<f64>().ok()) {
        m.series = name;
        if m.number.is_empty() {
            m.number = n;
        }
    }
}

/// A title without what only some sources add to it, for telling whether two mean the same book:
/// “The Hobbit (Unabridged)” and “Hobbit”. In front of a colon and behind it.
pub fn bare(title: &str) -> (String, String) {
    let s = PARENS.replace_all(&BRACKETS.replace_all(title, " "), " ").into_owned();
    let s = if plain(&s).is_empty() { title.to_owned() } else { s };
    let (head, tail) = s.split_once(": ").unwrap_or((&s, ""));
    let head = plain(head);
    let head = ["the ", "a ", "an "].iter().find_map(|a| head.strip_prefix(a)).unwrap_or(&head).to_owned();
    let tail = plain(tail);
    (head, if matches!(tail.as_str(), "a novel" | "the novel" | "unabridged") { String::new() } else { tail })
}

/// Whether what follows a title only says where it is in its series: “Book One in the Dune Chronicles”.
pub fn says_place(tail: &str) -> bool {
    PLACE.is_match(tail)
}

fn tidy(s: &str) -> String {
    let s = NOISE.replace_all(s, " ");
    s.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches([' ', '-', ',', '.', '_']).to_owned()
}

/// Strips brackets and format words. Returns the rest and a year when one was in parentheses.
fn strip(name: &str) -> (String, String) {
    let mut s = name.replace('_', " ");
    if !s.contains(' ') {
        s = s.replace(['.', '-'], " ");
    }
    let s = BRACKETS.replace_all(&s, " ").into_owned();
    let year = PARENS.captures_iter(&s).map(|c| c[1].trim().to_owned()).find(|p| YEAR.is_match(p)).unwrap_or_default();
    (PARENS.replace_all(&s, " ").into_owned(), year)
}

/// The ways a name can be read. “A - B” may be author and title, or the other way round.
pub fn readings(name: &str) -> Vec<Meta> {
    let (s, mut year) = strip(name);
    // “Title -- Author, Author -- year -- publisher -- …”
    if let [title, author, _, ..] = s.split(" -- ").map(tidy).collect::<Vec<_>>().as_slice() {
        let authors = author.split(", ").map(|a| a.trim_matches([' ', ',']).to_owned()).filter(|a| !a.is_empty()).collect();
        return vec![Meta { title: title.clone(), authors, ..Meta::default() }];
    }
    let mut parts: Vec<String> = s.split(" - ").map(tidy).filter(|p| !p.is_empty()).collect();
    if parts.len() > 1 && YEAR.is_match(&parts[0]) {
        year = parts.remove(0);
    }
    let meta = |title: &str, author: &str, series: &str, number: &str| Meta { title: title.into(), authors: Some(author.to_owned()).filter(|a| !a.is_empty()).into_iter().collect(), series: series.into(), number: number.into(), year: year.clone(), ..Meta::default() };
    match parts.as_slice() {
        [] => vec![meta(&tidy(name), "", "", "")],
        [one] => {
            let mut out = vec![meta(one, "", "", "")];
            if let Some(c) = BY.captures(one) {
                out.insert(0, meta(&c[1], &c[2], "", ""));
            }
            out
        }
        [a, b] => vec![meta(b, a, "", ""), meta(a, b, "", "")],
        [a, middle @ .., z] => {
            let m = middle.join(" - ");
            let (series, number) = SERIES_NO.captures(&m).map_or((m.clone(), String::new()), |c| (tidy(&c[1]), c[2].to_owned()));
            vec![meta(z, a, &series, &number), meta(a, z, "", ""), meta(&m, a, "", "")]
        }
    }
}

pub struct Comic {
    pub title: String,
    pub volume: String,
    pub chapter: String,
}

/// Reads “Berserk v41 (2022) (Digital)” or “The Boys 012”.
pub fn comic(name: &str) -> Comic {
    let (s, _) = strip(name);
    let s = tidy(&s);
    let number = |c: Option<regex::Captures>| c.and_then(|c| c.iter().skip(1).flatten().next().map(|m| m.as_str().trim_start_matches('0').to_owned())).map(|n| if n.is_empty() || n.starts_with('.') { format!("0{n}") } else { n }).unwrap_or_default();
    let (v, c) = (VOLUME.captures(&s), CHAPTER.captures(&s));
    let mut end = [&v, &c].iter().filter_map(|m| m.as_ref().map(|m| m.get(0).unwrap().start())).min();
    let (volume, mut chapter) = (number(v), number(c));
    if end.is_none() && let Some(t) = TRAILING.captures(&s) {
        end = Some(t.get(0).unwrap().start());
        chapter = number(Some(t));
    }
    let title = tidy(&s[..end.unwrap_or(s.len())]);
    Comic { title, volume, chapter }
}

// ---- tags inside files ----

/// One file out of an archive, up to a limit.
pub fn from_zip(path: &Path, limit: u64, pick: impl Fn(&str) -> bool) -> Option<Vec<u8>> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let name = z.file_names().flatten().find(|n| pick(n))?.into_owned();
    let mut out = vec![];
    z.by_name(&name).ok()?.take(limit).read_to_end(&mut out).ok()?;
    Some(out)
}
pub fn zip_names(path: &Path) -> Option<Vec<String>> {
    let z = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    Some(z.file_names().flatten().map(|n| n.into_owned()).collect())
}
fn text_from_zip(path: &Path, pick: impl Fn(&str) -> bool) -> Option<String> {
    let out = from_zip(path, 4 << 20, pick)?;
    Some(String::from_utf8_lossy(&out).trim_start_matches('\u{feff}').to_owned())
}
/// For sorting names with numbers in them: “2” comes before “10”.
pub fn in_order(name: &str) -> String {
    DIGITS.replace_all(&name.to_lowercase(), |c: &regex::Captures| format!("{:0>12}", &c[0])).into_owned()
}

pub fn parse_xml(s: &str) -> Option<roxmltree::Document<'_>> {
    roxmltree::Document::parse_with_options(s, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).ok()
}

fn year_of(s: &str) -> String {
    s.get(..4).filter(|y| YEAR.is_match(y)).unwrap_or_default().to_owned()
}

/// Where an e-book describes itself, and what it says there.
pub fn package(path: &Path) -> Option<(String, String)> {
    let container = text_from_zip(path, |n| n == "META-INF/container.xml")?;
    let opf = parse_xml(&container)?.descendants().find(|n| n.has_tag_name_local("rootfile"))?.attribute("full-path")?.to_owned();
    let text = text_from_zip(path, |n| n == opf)?;
    Some((opf, text))
}
pub fn epub(path: &Path) -> Option<Meta> {
    let (_, text) = package(path)?;
    let doc = parse_xml(&text)?;
    let all = |tag: &str| doc.descendants().filter(|n| n.has_tag_name_local(tag)).filter_map(|n| n.text()).map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty()).collect::<Vec<_>>();
    let named = |name: &str| doc.descendants().find(|n| n.attribute("name") == Some(name)).and_then(|n| n.attribute("content")).unwrap_or_default().to_owned();
    // Editors and translators are creators or contributors with another role.
    let authors = doc.descendants().filter(|n| n.has_tag_name_local("creator")).filter(|n| n.attributes().find(|a| a.name() == "role").is_none_or(|r| r.value() == "aut")).filter_map(|n| n.text()).flat_map(|t| t.split([';', '&'])).map(first_last).filter(|t| !t.is_empty()).collect();
    let number = named("calibre:series_index");
    Some(Meta {
        title: all("title").into_iter().next()?,
        authors,
        series: named("calibre:series"),
        number: number.strip_suffix(".0").unwrap_or(&number).to_owned(),
        year: all("date").first().map(|d| year_of(d)).unwrap_or_default(),
        language: all("language").into_iter().next().unwrap_or_default(),
        isbn: all("identifier").iter().map(|i| i.replace('-', "").to_lowercase().replace("urn:isbn:", "")).find(|i| i.len() == 13 && i.starts_with("97") && i.bytes().all(|c| c.is_ascii_digit())).unwrap_or_default(),
        ..Meta::default()
    })
}

/// “Herbert, Frank” becomes “Frank Herbert”.
fn first_last(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match s.split(',').map(str::trim).collect::<Vec<_>>().as_slice() {
        [last, first] if !first.is_empty() && !last.contains(' ') => format!("{first} {last}"),
        _ => s,
    }
}

trait LocalName {
    fn has_tag_name_local(&self, name: &str) -> bool;
}
impl LocalName for roxmltree::Node<'_, '_> {
    fn has_tag_name_local(&self, name: &str) -> bool {
        self.is_element() && self.tag_name().name() == name
    }
}

fn comic_info(path: &Path) -> Option<Meta> {
    let text = text_from_zip(path, |n| n.eq_ignore_ascii_case("ComicInfo.xml"))?;
    let doc = parse_xml(&text)?;
    let get = |tag: &str| doc.descendants().find(|n| n.has_tag_name_local(tag)).and_then(|n| n.text()).unwrap_or_default().trim().to_owned();
    let title = Some(get("Series")).filter(|s| !s.is_empty()).or(Some(get("Title")).filter(|s| !s.is_empty()))?;
    Some(Meta { title, authors: get("Writer").split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect(), year: year_of(&get("Year")), language: get("LanguageISO"), ..Meta::default() })
}

/// How long an audio file is, its album, and its place by disc and track.
pub struct Sound {
    pub seconds: u64,
    pub album: String,
    pub place: Option<(u32, u32)>,
}
pub fn sound(path: &Path) -> Option<Sound> {
    use lofty::prelude::*;
    let file = lofty::read_from_path(path).ok()?;
    let tag = file.primary_tag().or(file.first_tag());
    Some(Sound { seconds: file.properties().duration().as_secs(), album: tag.and_then(|t| t.album()).map(|a| a.trim().to_owned()).unwrap_or_default(), place: tag.and_then(|t| Some((t.disk().unwrap_or(0), t.track()?))) })
}

fn audio(path: &Path) -> Option<Meta> {
    use lofty::prelude::*;
    let file = lofty::read_from_path(path).ok()?;
    let tag = file.primary_tag().or(file.first_tag())?;
    let get = |k: ItemKey| tag.get_string(k).unwrap_or_default().trim().to_owned();
    // Chapters are tracks, so the book is the album.
    let title = Some(get(ItemKey::AlbumTitle)).filter(|s| !s.is_empty()).or(Some(get(ItemKey::TrackTitle)).filter(|s| !s.is_empty()))?;
    let author = Some(get(ItemKey::AlbumArtist)).filter(|s| !s.is_empty()).unwrap_or_else(|| get(ItemKey::TrackArtist));
    Some(Meta {
        title: tidy(&strip(&title).0),
        authors: author.split([';', '/', '&']).flat_map(|a| a.split(", ")).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect(),
        narrator: get(ItemKey::Composer),
        year: year_of(&get(ItemKey::RecordingDate)),
        ..Meta::default()
    })
}

/// What the first readable file of a work says about it.
pub fn tags(root: &Path, work: &Work) -> Option<Meta> {
    work.files.iter().take(12).find_map(|f| {
        let path = root.join(&f.path);
        let e = ext(&f.path);
        let meta = match e.as_str() {
            "epub" | "kepub" => epub(&path),
            "cbz" => comic_info(&path),
            e if AUDIO.contains(&e) => audio(&path),
            _ => None,
        };
        meta.filter(|m| !plain(&m.title).is_empty() && !["unknown", "untitled"].contains(&plain(&m.title).as_str()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn files(v: &[&str]) -> Vec<(String, u64)> {
        v.iter().map(|p| (p.to_string(), 10)).collect()
    }
    fn first(name: &str) -> (String, String) {
        let m = readings(name).remove(0);
        (m.title, m.authors.first().cloned().unwrap_or_default())
    }

    #[test]
    fn reads_names() {
        assert_eq!(first("[M4B] Andy Weir - Project Hail Mary"), ("Project Hail Mary".into(), "Andy Weir".into()));
        assert_eq!(first("The Subtle Art of Not Giving a Fck by Mark Manson (Unabridged)"), ("The Subtle Art of Not Giving a Fck".into(), "Mark Manson".into()));
        assert_eq!(first("Ready Player One (265)"), ("Ready Player One".into(), "".into()));
        assert_eq!(first("Engineering Software Products_ An Introduction -- Ian Sommerville -- 1, 2019 -- Pearson"), ("Engineering Software Products An Introduction".into(), "Ian Sommerville".into()));
        assert_eq!(first("practical-electronics").0, "practical electronics");
        assert_eq!(first("dune"), ("dune".into(), "".into()));
        let m = readings("1968 - Do Androids Dream of Electric Sheep (Carpenter) 64k 06.46.01 {193mb}").remove(0);
        assert_eq!((m.title.as_str(), m.year.as_str()), ("Do Androids Dream of Electric Sheep", "1968"));
        let m = readings("Dan Simmons - Hyperion Cantos 01 - Hyperion").remove(0);
        assert_eq!((m.title.as_str(), m.series.as_str(), m.number.as_str()), ("Hyperion", "Hyperion Cantos", "01"));
        assert!(readings("A Little Life - Hanya Yanagihara").iter().any(|m| m.title == "A Little Life" && m.authors == ["Hanya Yanagihara"]));
    }
    #[test]
    fn reads_comic_names() {
        let c = |s| { let c = comic(s); (c.title, c.volume, c.chapter) };
        assert_eq!(c("Berserk v41 (2022) (Digital) (danke-Empire)"), ("Berserk".into(), "41".into(), "".into()));
        assert_eq!(c("Berserk Vol. 03"), ("Berserk".into(), "3".into(), "".into()));
        assert_eq!(c("The Boys 012 (2007)"), ("The Boys".into(), "".into(), "12".into()));
        assert_eq!(c("Vinland Saga v02 c010.5"), ("Vinland Saga".into(), "2".into(), "10.5".into()));
        assert_eq!(c("Watchmen"), ("Watchmen".into(), "".into(), "".into()));
        assert_eq!(c("Saga_#001"), ("Saga".into(), "".into(), "1".into()));
    }
    #[test]
    fn leaves_samples_out() {
        let files = |l: &[&str]| l.iter().map(|p| (p.to_string(), 1)).collect::<Vec<_>>();
        let w = works("x", &files(&["Dune/CD1/01.mp3", "Dune/Sample/01.mp3", "Dune/dune-sample.mp3"]), Media::Audiobook);
        assert_eq!(w.iter().map(|w| w.files.len()).collect::<Vec<_>>(), [1]);
        assert_eq!(works("x", &files(&["Sample/a.mp3"]), Media::Audiobook).len(), 1, "better than nothing");
        assert_eq!(works("x", &files(&["Sample Size.epub", "Dune.epub"]), Media::Book).len(), 2);
    }
    #[test]
    fn groups_files() {
        let names = |t, f: &[&str], m| works(t, &files(f), m).into_iter().map(|w| (w.name, w.files.len())).collect::<Vec<_>>();
        assert_eq!(names("x", &["x/CD1/01.mp3", "x/CD2/01.mp3", "x/cover.jpg", "x/info.nfo"], Media::Audiobook), [("x".into(), 3)]);
        assert_eq!(names("h", &["h/01 - Hyperion/a1.mp3", "h/01 - Hyperion/a2.mp3", "h/02 - Fall/b1.mp3"], Media::Audiobook), [("01 - Hyperion".into(), 2), ("02 - Fall".into(), 1)]);
        // Discs under many names, also within each other.
        assert_eq!(names("d", &["d/CD 01 - Arrakis/1.mp3", "d/CD 02 - Muad'Dib/1.mp3", "d/art/x.jpg"], Media::Audiobook), [("d".into(), 2)]);
        assert_eq!(names("d", &["d/Disc 1 of 2/1.mp3", "d/Disc 2 of 2/1.mp3"], Media::Audiobook), [("d".into(), 2)]);
        assert_eq!(names("d", &["d/Dune CD1/1.mp3", "d/Dune CD2/1.mp3", "d/cover.jpg"], Media::Audiobook), [("Dune".into(), 3)]);
        assert_eq!(names("d", &["d/Dune (Disc 1)/1.mp3", "d/Dune (Disc 2)/1.mp3", "d/Emma (Disc 1)/1.mp3", "d/cover.jpg"], Media::Audiobook), [("Dune".into(), 2), ("Emma".into(), 1)]);
        assert_eq!(names("d", &["d/Part 1/CD1/1.mp3", "d/Part 1/CD2/1.mp3", "d/Part 2/CD1/1.mp3"], Media::Audiobook), [("d".into(), 3)]);
        assert_eq!((disc("d/Part 1/CD2/1.mp3"), disc("d/Dune CD1/1.mp3"), disc("d/1.mp3"), disc("CD1/1.mp3")), (Some("Part 1/CD2"), Some("Dune CD1"), None, Some("CD1")));
        assert_eq!(names("d", &["d/Dune.m4b", "d/Dune Messiah.m4b"], Media::Audiobook).len(), 2);
        assert_eq!(names("d", &["d/Dune part 1.m4b", "d/Dune part 2.m4b"], Media::Audiobook), [("d".into(), 2)]);
        assert_eq!(names("d", &["d/Dune.epub", "d/Dune.mobi", "d/Emma.epub", "d/x.nfo"], Media::Book).len(), 2);
        assert_eq!(names("B", &["B/Berserk v01.cbz", "B/Berserk v02.cbz"], Media::Comic), [("Berserk".into(), 2)]);
    }
    #[test]
    fn shelves_a_library() {
        let f = files(&[
            "Dan Simmons - The Hyperion Cantos/01 - Hyperion/h1.mp3", "Dan Simmons - The Hyperion Cantos/01 - Hyperion/h2.mp3", "Dan Simmons - The Hyperion Cantos/02 - Fall/f1.mp3",
            "A Little Life.m4b", "Emma.mp3", "Ann/X/CD1/1.mp3", "Ann/X/CD2/1.mp3", "Ann/X/cover.jpg", "Ann/X/X.epub",
            "Berserk/BERSERK vol.01.cbz", "Berserk/v02.cbz", "Maus/Volume 1/ch1.cbz", "Dune/Dune (1)/Dune.epub", "Dune/Dune (1)/Dune.mobi", "Other/Dune.epub", "Uni/Maths.pdf",
        ]);
        let all: Vec<_> = shelve(&f, ALL, ALL).into_iter().map(|s| (s.media.word(), s.work.name, s.work.files.len())).collect();
        let has = |m: &'static str, n: &str, c| all.iter().filter(|x| **x == (m, n.to_owned(), c)).count();
        assert_eq!((has("audiobook", "01 - Hyperion", 2), has("audiobook", "02 - Fall", 1), has("audiobook", "A Little Life", 1), has("audiobook", "Emma", 1), has("audiobook", "X", 4)), (1, 1, 1, 1, 1), "{all:?}");
        assert_eq!((has("comic", "BERSERK", 2), has("comic", "Maus", 1), has("book", "Dune", 2), has("book", "Dune", 1), has("book", "Maths", 1)), (1, 1, 1, 1, 1), "{all:?}");
        assert_eq!(all.len(), 10, "{all:?}");
        // A comic library may hold PDFs, and a book library ignores comics.
        assert_eq!(shelve(&files(&["Maus/Maus.pdf"]), ALL, &[Media::Comic])[0].media, Media::Comic);
        assert_eq!(shelve(&files(&["Maus/Maus.cbz"]), &[Media::Book], &[Media::Book]), []);
        let hyperion = &shelve(&f, &[Media::Audiobook], ALL).into_iter().find(|s| s.work.name == "01 - Hyperion").unwrap().work;
        assert!(shelf_readings(hyperion, Media::Audiobook).iter().any(|m| m.title == "Hyperion" && m.authors == ["Dan Simmons"]));
        assert_eq!(guess(hyperion, Media::Audiobook).title, "Hyperion");
    }
    #[test]
    fn guesses_media() {
        assert_eq!(guess_media(&files(&["a/x.cbz", "a/y.jpg"])), Some(Media::Comic));
        assert_eq!(guess_media(&files(&["a/x.epub"])), Some(Media::Book));
        assert_eq!(guess_media(&[("a.mp3".into(), 900), ("a.pdf".into(), 5)]), Some(Media::Audiobook));
        assert_eq!(guess_media(&files(&["a.mkv"])), None);
    }
    #[test]
    fn keeps_numbers_out_of_series() {
        let bare = |s: &str, n: &str| { let mut m = Meta { series: s.into(), number: n.into(), ..Meta::default() }; unnumber(&mut m); (m.series, m.number) };
        for s in ["Dune 2", "Dune, Book 2", "Dune #2", "Dune (Book 2)", "Dune - Vol. 02", "Dune"] {
            assert_eq!(bare(s, "2"), ("Dune".into(), "2".into()), "{s}");
        }
        assert_eq!(bare("Remembrance of Earth’s Past #1", ""), ("Remembrance of Earth’s Past".into(), "1".into()));
        for (s, n) in [("Area 51", "3"), ("Area 51", ""), ("Catch-22", ""), ("Warhammer 40,000", "2"), ("Fahrenheit 451", "1"), ("1984", "1")] {
            assert_eq!(bare(s, n), (s.into(), n.into()));
        }
    }
    #[test]
    fn compares_names() {
        assert_eq!(plain("Stanisław Lem: Solaris & Él"), "stanislaw lem solaris and el");
        assert_eq!(first_last("Herbert, Frank"), "Frank Herbert");
    }
}
