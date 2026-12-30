//! What Porterr finds out about the libraries by itself, without a language model: names that look
//! like files, details that a lookup knows, copies, recordings without an e-book, and gaps.

use crate::api::App;
use crate::conn::{Kind, Query};
use crate::db::{Conn, ShelfRow};
use crate::matcher;
use crate::media::{self, Media, Meta};
use crate::shelf::group;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};

/// What a lookup knows about a title: its name, and the details there.
pub type Known = Option<(String, Meta)>;

/// Whether a title looks like the name of a file: “dune_messiah [retail]”.
pub fn rough(m: &Meta) -> bool {
    static JUNK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\d{1,3}\s*[-.]\s+\D|_|\.\w|[\[\]{}]|\b(retail|epub|mobi|azw3|pdf|mp3|m4b|v\d|\d+\s?kbps|\d+k|unabridged)\b").unwrap());
    let t = &m.title;
    let small = t.chars().any(char::is_lowercase) && *t == t.to_lowercase();
    // “Dan Simmons - Hyperion”
    let author = m.authors.iter().map(|a| media::plain(a)).any(|a| !a.is_empty() && t.split(" - ").count() > 1 && t.split(" - ").any(|p| media::plain(p) == a));
    JUNK.is_match(t) || small || author
}

fn words(authors: &[String]) -> Vec<String> {
    let mut w: Vec<_> = media::plain(&authors.join(" ")).split(' ').map(str::to_owned).collect();
    w.sort();
    w
}
/// “Herbert, Frank” as “Frank Herbert”. Some apps make two people of it.
fn straight(authors: &[String]) -> Vec<String> {
    match authors {
        [one] => one.split_once(", ").map_or(vec![one.clone()], |(last, first)| vec![format!("{first} {last}")]),
        [last, first] if !last.contains(' ') && !first.contains(' ') => vec![format!("{first} {last}")],
        all => all.to_vec(),
    }
}

/// Asks the lookups whether there is such a title. Those for audiobooks know the series of a book as well.
pub async fn confirm(app: &App, said: &Meta, media: Media) -> Known {
    let ask = async |media: Media| app.search(&Query { title: said.title.clone(), author: if media == Media::Comic { String::new() } else { said.authors.first().cloned().unwrap_or_default() }, media }).await;
    let mut known = matcher::confirms(&ask(media).await, said, media);
    if media == Media::Book && known.as_ref().is_none_or(|k| k.1.series.is_empty()) && let Some((source, m)) = matcher::confirms(&ask(Media::Audiobook).await, said, Media::Audiobook) {
        match &mut known {
            Some((_, k)) => (k.series, k.number) = (m.series, m.number),
            // The year and the voice are those of the recording.
            None => known = Some((source, Meta { year: String::new(), narrator: String::new(), asin: String::new(), ..m })),
        }
    }
    known
}

/// What a lookup knows about something in a library. Asked once for each name while Porterr runs.
pub async fn known(app: &App, r: &ShelfRow) -> Known {
    // Comics are series, and what the lookups call them is a matter of taste.
    if r.media == Media::Comic {
        return None;
    }
    let cur = r.current();
    let authors = straight(&cur.authors);
    let mut said = vec![];
    if r.shown.is_some() && r.state != "unsure" {
        said.push(r.meta.clone());
    }
    said.push(Meta { title: cur.title.clone(), authors: authors.clone(), ..Meta::default() });
    said.extend(media::readings(&cur.title).into_iter().map(|m| if m.authors.is_empty() { Meta { authors: authors.clone(), ..m } } else { m }));
    // A title alone fits too many books.
    said.retain(|m| !m.authors.is_empty() && !media::plain(&m.title).is_empty());
    let mut asked = BTreeSet::new();
    for m in said {
        let key = group(r.media, &m);
        if asked.len() == 3 || !asked.insert(key.clone()) {
            continue;
        }
        let before = app.assist.known.lock().unwrap().get(&key).cloned();
        let k = match before {
            Some(k) => k,
            None => {
                let k = confirm(app, &m, r.media).await;
                app.assist.known.lock().unwrap().insert(key, k.clone());
                k
            }
        };
        if k.is_some() {
            return k;
        }
    }
    // Neither the file nor its name says who wrote it, but only one book is called that.
    let only = matcher::only(&r.candidates).filter(|_| cur.authors.is_empty() && r.state == "unsure" && r.media != Media::Comic)?;
    Some((only.source.clone(), only.meta.clone()))
}

/// How the libraries spell their series, so that every book of one says the same: “The Remembrance of
/// Earth’s Past” from a lookup is the “Remembrance of Earth’s Past” that is there.
pub struct Spelling(BTreeMap<String, String>);
impl Spelling {
    fn key(name: &str) -> String {
        let p = media::plain(name);
        p.strip_prefix("the ").map(str::to_owned).unwrap_or(p)
    }
    pub fn of(rows: &[ShelfRow]) -> Self {
        let mut count: BTreeMap<String, usize> = BTreeMap::new();
        for r in rows.iter().filter(|r| r.media != Media::Comic) {
            let name = &r.current().series;
            for n in media::numbered(name).map(|n| n.0).into_iter().chain([name.clone()]).filter(|n| !n.is_empty()) {
                *count.entry(n).or_default() += 1;
            }
        }
        let mut all: Vec<(String, usize)> = count.into_iter().collect();
        // The most common one comes last and wins, and the shorter of two.
        all.sort_by_key(|(name, n)| (*n, std::cmp::Reverse(name.chars().count())));
        Self(all.into_iter().map(|(name, _)| (Self::key(&name), name)).collect())
    }
    /// Only for a name that is new to a title. What it has already is a matter of taste.
    pub fn apply(&self, new: &mut Meta, old: &Meta) {
        if new.series != old.series && let Some(name) = self.0.get(&Self::key(&new.series)) {
            new.series = name.clone();
        }
    }
}

/// A title without the author at its end or start, if it has one there.
fn without(title: &str, authors: &[String]) -> Option<String> {
    let is = |s: &str| {
        let s = media::plain(s);
        !s.is_empty() && (s == media::plain(&authors.join(" ")) || authors.iter().any(|a| s == media::plain(a)))
    };
    let (end, by, start) = (title.rsplit_once(" - "), title.rsplit_once(" by "), title.split_once(" - "));
    let t = end.filter(|x| is(x.1)).or(by.filter(|x| is(x.1))).map(|x| x.0).or(start.filter(|x| is(x.0)).map(|x| x.1))?.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// The details as they should be, and why, when a lookup leaves no doubt.
pub fn correction(r: &ShelfRow, known: &Meta) -> Option<(Meta, String)> {
    let cur = r.current();
    let mut m = cur.clone();
    let mut why = vec![];
    if rough(cur) && !rough(known) && media::plain(&cur.title) != media::plain(&known.title) || cur.title.contains('_') && !known.title.contains('_') {
        m.title = known.title.clone();
        why.push("The title looks like a file name.".to_owned());
    }
    if cur.authors.is_empty() && !known.authors.is_empty() {
        m.authors = known.authors.clone();
        why.push("The author is missing.".into());
        // It was only missing because the title had it: “Death's End - Cixin Liu”.
        if let Some(t) = without(&m.title, &known.authors) {
            m.title = t;
            why = vec!["The author is part of the title.".into()];
        }
    } else if media::plain(&cur.authors.join(" ")) != media::plain(&known.authors.join(" ")) && words(&cur.authors) == words(&known.authors) {
        m.authors = known.authors.clone();
        why.push("The author is written last name first.".into());
    } else if known.authors.len() == 1 && cur.authors.iter().any(|a| a.contains(" - ") && a.split(" - ").any(|p| media::plain(p) == media::plain(&known.authors[0]))) {
        m.authors = known.authors.clone();
        why.push("The author is the name of a folder.".into());
    }
    // A number has its own place, next to the name.
    if let Some((name, n, plainly)) = media::numbered(&cur.series) && (plainly || n == cur.number || n == known.number || media::plain(&name) == media::plain(&known.series)) {
        m.series = name;
        if cur.number.is_empty() {
            m.number = n;
        }
        why.push("The number doesn’t belong in the name of the series.".into());
    }
    // “0.5” and “3.1” are short stories, or somebody’s idea of an order.
    let number = known.number.parse::<u32>().is_ok_and(|n| n > 0);
    if number && (cur.series.is_empty() || cur.number.is_empty() && media::plain(&cur.series) == media::plain(&known.series)) {
        if cur.series.is_empty() {
            m.series = known.series.clone();
        }
        m.number = known.number.clone();
        why.push(format!("It is number {} in its series.", m.number));
    }
    (!why.is_empty()).then(|| (m, why.join(" ")))
}

/// Copies of one title in one folder: those that can go, the one that stays, and why.
pub fn copies(rows: &[ShelfRow], folders: &BTreeSet<i64>) -> Vec<(Vec<i64>, i64, String)> {
    let mut same: BTreeMap<(i64, String), Vec<&ShelfRow>> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.media != Media::Comic && folders.contains(&r.library_id) && r.state != "unsure" && !r.meta.authors.is_empty()) {
        same.entry((r.library_id, group(r.media, &r.meta))).or_default().push(r);
    }
    let kinds = |r: &ShelfRow| r.files.iter().map(|f| media::ext(&f.path)).filter(|e| r.media.extensions().contains(&e.as_str())).collect::<BTreeSet<_>>();
    let differ = |a: &str, b: &str| !a.is_empty() && !b.is_empty() && media::plain(a) != media::plain(b);
    same.into_values().filter_map(|mut all| {
        all.sort_by_key(|r| (std::cmp::Reverse(r.size), r.id));
        let stays = all.remove(0);
        // Another voice, language, format or volume is another thing to have.
        all.retain(|r| kinds(r) == kinds(stays) && !differ(&r.meta.number, &stays.meta.number) && !differ(&r.meta.narrator, &stays.meta.narrator) && !differ(&r.meta.language, &stays.meta.language));
        let why = if all.iter().any(|r| r.size < stays.size) { "It is there more than once. The largest copy stays, since a smaller one may be incomplete." } else { "It is there more than once, in the same size." };
        (!all.is_empty()).then(|| (all.iter().map(|r| r.id).collect(), stays.id, why.to_owned()))
    }).collect()
}

/// Volumes that are missing between others: the titles around them, and what to say.
pub fn gaps(rows: &[ShelfRow]) -> Vec<(Vec<i64>, String)> {
    let mut series: BTreeMap<(String, String), (String, BTreeMap<u32, i64>)> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.media != Media::Comic && r.state != "unsure") {
        let m = if r.meta.series.is_empty() { r.current() } else { &r.meta };
        if let (false, Ok(n), Some(a)) = (m.series.is_empty(), m.number.parse::<u32>(), m.authors.first()) {
            let s = series.entry((media::plain(&m.series), media::plain(a))).or_insert_with(|| (m.series.clone(), BTreeMap::new()));
            s.1.entry(n).or_insert(r.id);
        }
    }
    let list = |n: &[u32]| match n {
        [one] => one.to_string(),
        [all @ .., last] => format!("{} and {last}", all.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")),
        [] => String::new(),
    };
    series.into_values().filter_map(|(name, have)| {
        let last = *have.keys().last()?;
        let missing: Vec<u32> = (1..last).filter(|n| !have.contains_key(n)).collect();
        // Someone who has the first and the twentieth isn't collecting them.
        (have.len() > 1 && !missing.is_empty() && missing.len() <= have.len()).then(|| (have.values().copied().collect(), format!("You have {} of {name}, but not {}.", list(&have.keys().copied().collect::<Vec<_>>()), list(&missing))))
    }).collect()
}

/// Recordings that would be of use in another library: the title, where it should go, and why.
pub async fn recordings(app: &Arc<App>, rows: &[ShelfRow], libraries: &[Conn]) -> Vec<(i64, i64, String)> {
    let mut out = vec![];
    let takers: Vec<&Conn> = libraries.iter().filter(|l| l.kind == Kind::Library && l.media.contains(&Media::Audiobook)).collect();
    let asks: HashMap<i64, bool> = takers.iter().filter_map(|l| Some((l.id, app.library(l.id).ok()?.asks(Media::Audiobook)))).collect();
    let audio: Vec<&ShelfRow> = rows.iter().filter(|r| r.media == Media::Audiobook && r.state != "unsure").collect();
    for to in takers {
        if asks.get(&to.id) == Some(&true) {
            // An e-book there that has no recording yet
            let Ok(library) = app.library(to.id) else { continue };
            let Ok(homes) = library.homes().await else { continue };
            let metas: Vec<Meta> = homes.iter().map(|h| h.meta.clone()).collect();
            let mut given = BTreeSet::new();
            // The app may still be at work on one that it got.
            let sent = |id: i64| app.db.lock().query_row("SELECT EXISTS (SELECT 1 FROM deliveries d JOIN items i ON i.id = d.item_id WHERE i.shelf_id = ?1 AND d.library_id = ?2 AND d.state = 'done')", [id, to.id], |r| r.get::<_, bool>(0)).unwrap_or(false);
            for r in audio.iter().filter(|r| r.library_id != to.id && !sent(r.id)) {
                if let Some((i, score, _)) = matcher::closest(&r.meta, &metas).first().copied() && score >= 0.88 && matcher::twins(&r.meta, &metas[i]) && !homes[i].taken && given.insert(i) {
                    out.push((r.id, to.id, format!("{} has the e-book “{}” without a recording. With this one you can listen to it there too.", to.name, metas[i].title)));
                }
            }
        } else {
            let mut given = BTreeSet::new();
            for r in audio.iter().filter(|r| asks.get(&r.library_id) == Some(&true) && !r.sound.as_ref().is_some_and(|s| s.made)) {
                if !audio.iter().any(|x| x.library_id == to.id && matcher::twins(&x.meta, &r.meta)) && given.insert(group(r.media, &r.meta)) {
                    let from = libraries.iter().find(|l| l.id == r.library_id).map_or("Another library", |l| &l.name);
                    out.push((r.id, to.id, format!("{from} has this recording, and {} doesn’t.", to.name)));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::WorkFile;

    fn m(title: &str, author: &str, series: &str, number: &str) -> Meta {
        Meta { title: title.into(), authors: Some(author.to_owned()).filter(|a| !a.is_empty()).into_iter().collect(), series: series.into(), number: number.into(), ..Meta::default() }
    }
    fn row(id: i64, meta: Meta, size: u64, path: &str) -> ShelfRow {
        ShelfRow { id, library_id: 1, media: Media::Book, name: String::new(), files: vec![WorkFile { path: path.into(), size }], size, meta, candidates: vec![], state: "sure".into(), shown: None, unseen: false, art: String::new(), art_at: Default::default(), art_tag: String::new(), sound: None }
    }

    #[test]
    fn takes_the_author_out_of_a_title() {
        let by = |a: &[&str]| a.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(without("Death's End - Cixin Liu", &by(&["Cixin Liu"])).unwrap(), "Death's End");
        assert_eq!(without("Databases Illuminated by Catherine M. Ricardo, Susan D. Urban", &by(&["Catherine M. Ricardo", "Susan D. Urban"])).unwrap(), "Databases Illuminated");
        assert_eq!(without("Dan Simmons - Hyperion", &by(&["Dan Simmons"])).unwrap(), "Hyperion");
        assert!(without("Stand by Me", &by(&["Bo Reed"])).is_none() && without("Dune - Messiah", &by(&["Frank Herbert"])).is_none());
    }
    #[test]
    fn knows_file_names() {
        for t in ["dune_messiah", "Dune [retail]", "Hyperion.epub", "dune messiah", "01 - Hyperion", "Dan Simmons - Hyperion", "Dune_ Book One in the Dune Chronicles [B0HQ4V4BGY]"] {
            assert!(rough(&m(t, "Dan Simmons", "", "")), "{t}");
        }
        for t in ["Dune", "1984", "Dune: Book One", "ダンス", "Mr. Mercedes", "Problem trzech ciał", "11/22/63", "Catch-22", "Alien - Covenant", "2001 - A Space Odyssey", "3 Body Problem"] {
            assert!(!rough(&m(t, "Dan Simmons", "", "")), "{t}");
        }
    }
    #[test]
    fn corrects_what_a_lookup_knows() {
        let known = m("Dune Messiah", "Frank Herbert", "Dune", "2");
        let fix = |r: Meta| correction(&row(1, r, 1, "x.epub"), &known).map(|(m, why)| (m.title, m.authors.join("|"), m.series, m.number, why));
        let (t, a, s, n, why) = fix(Meta { authors: vec!["Herbert".into(), "Frank".into()], ..m("dune_messiah [retail]", "", "", "") }).unwrap();
        assert_eq!((t.as_str(), a.as_str(), s.as_str(), n.as_str()), ("Dune Messiah", "Frank Herbert", "Dune", "2"));
        assert_eq!(why, "The title looks like a file name. The author is written last name first. It is number 2 in its series.");
        assert_eq!(fix(known.clone()), None);
        for (s, n) in [("Dune 2", "2"), ("Dune 2", ""), ("Dune, Book 2", "")] {
            let (_, _, series, number, why) = fix(m("Dune Messiah", "Frank Herbert", s, n)).unwrap();
            assert_eq!((series.as_str(), number.as_str(), why.as_str()), ("Dune", "2", "The number doesn’t belong in the name of the series."));
        }
        assert_eq!(fix(m("Dune Messiah", "Frank Herbert", "The Dune Chronicles", "2")), None, "a matter of taste");
        assert_eq!(fix(m("Dune Messiah: A Novel", "Frank Herbert", "Dune", "")).unwrap().0, "Dune Messiah: A Novel");
        assert_eq!(fix(m("02 - Dune Messiah", "Frank Herbert - The Dune Chronicles", "Dune", "2")).unwrap().4, "The title looks like a file name. The author is the name of a folder.");
        // What the app shows counts, not what Porterr calls it.
        let r = ShelfRow { shown: Some(m("Dune Messiah", "", "", "")), ..row(1, known.clone(), 1, "x") };
        assert_eq!(correction(&r, &known).unwrap().1, "The author is missing. It is number 2 in its series.");
    }
    #[test]
    fn spells_a_series_like_the_library() {
        let rows = [row(1, m("The Dark Forest", "Cixin Liu", "Remembrance of Earth’s Past 2", ""), 1, "a"), row(2, m("Leviathan Wakes", "J. Corey", "The Expanse", "1"), 1, "b")];
        let s = Spelling::of(&rows);
        let said = |name: &str| { let mut new = m("X", "Y", name, "1"); s.apply(&mut new, &m("X", "Y", "", "")); new.series };
        assert_eq!((said("The Remembrance of Earth's Past"), said("Expanse"), said("The Culture")), ("Remembrance of Earth’s Past".into(), "The Expanse".into(), "The Culture".into()));
    }
    #[test]
    fn finds_copies_and_gaps() {
        let folders = BTreeSet::from([1]);
        let emma = m("Emma", "Jane Austen", "", "");
        let rows = [row(1, emma.clone(), 5, "a.epub"), row(2, emma.clone(), 9, "b.epub"), row(3, emma.clone(), 99, "c.pdf"), row(4, m("Dune", "Frank Herbert", "", ""), 1, "d.epub"), ShelfRow { library_id: 2, ..row(5, emma.clone(), 9, "e.epub") }];
        assert_eq!(copies(&rows, &folders), vec![], "the largest is a PDF, which is something else");
        let c = copies(&rows[..2], &folders);
        assert_eq!((c.len(), c[0].0.as_slice(), c[0].1), (1, [1].as_slice(), 2));
        assert!(copies(&rows[..2], &BTreeSet::new()).is_empty());
        let h = |id, n: &str| row(id, m(n, "Dan Simmons", "Hyperion Cantos", n), 1, "x");
        assert_eq!(gaps(&[h(1, "1"), h(2, "2"), h(4, "4")]), vec![(vec![1, 2, 4], "You have 1, 2 and 4 of Hyperion Cantos, but not 3.".to_owned())]);
        assert!(gaps(&[h(1, "1"), h(2, "2")]).is_empty() && gaps(&[h(1, "1"), h(9, "9")]).is_empty() && gaps(&[h(4, "4")]).is_empty());
    }
}
