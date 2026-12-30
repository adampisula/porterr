//! Decides which book something is. An answer is only taken without asking when two independent
//! sources agree on it: the file's tags, the torrent's name, or an online lookup.

use crate::media::{Media, Meta, plain};
use serde::{Deserialize, Serialize};

/// Above this an answer counts as agreed.
const SURE: f64 = 0.88;
/// Another book this close to the best one means Porterr has to ask.
const MARGIN: f64 = 0.08;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub meta: Meta,
    /// The lookup it came from, or "The file".
    pub source: String,
    pub score: f64,
    pub why: String,
}

fn alike(a: &str, b: &str) -> f64 {
    let (a, b) = (plain(a), plain(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let sorted = |s: &str| {
        let mut w: Vec<_> = s.split(' ').collect();
        w.sort_unstable();
        w.join(" ")
    };
    strsim::normalized_levenshtein(&a, &b).max(strsim::normalized_levenshtein(&sorted(&a), &sorted(&b)))
}

/// Leading articles, subtitles and the series in front of a title are often left out, which costs little.
fn titles(a: &str, b: &str) -> f64 {
    // “Part 1” and “Part 2” look alike and are not.
    let digits = |s: &str| plain(s).split(' ').filter(|w| w.bytes().all(|c| c.is_ascii_digit())).map(str::to_owned).collect::<Vec<_>>();
    let bare = |s: &str| ["the ", "a ", "an "].iter().find_map(|x| plain(s).strip_prefix(x).map(str::to_owned)).unwrap_or_else(|| plain(s));
    let whole = alike(a, b).max(alike(&bare(a), &bare(b)) * 0.99);
    // Only when one of them has two parts: “Dune: X” and “Dune: Y” are different books.
    let part = |long: &str, short: &str| long.split_once(": ").map_or(0.0, |(head, tail)| (alike(&bare(head), &bare(short)) * 0.96).max(alike(&bare(tail), &bare(short)) * 0.94));
    let score = match (a.contains(": "), b.contains(": ")) {
        (true, false) => whole.max(part(a, b)),
        (false, true) => whole.max(part(b, a)),
        _ => whole,
    };
    if digits(a) == digits(b) || score > 0.93 && whole < score { score } else { score.min(0.6) }
}

fn authors(a: &[String], b: &[String]) -> f64 {
    let one = |x: &str, y: &str| {
        // "J. R. R. Tolkien" and "John Tolkien" share the last name and the first letter.
        let (p, q) = (plain(x), plain(y));
        let ends = |s: &str| Some((s.chars().next()?, s.rsplit(' ').next()?.to_owned()));
        let near = ends(&p).is_some() && ends(&p) == ends(&q) && p.contains(' ') && q.contains(' ');
        alike(x, y).max(if near { 0.92 } else { 0.0 })
    };
    a.iter().flat_map(|x| b.iter().map(move |y| one(x, y))).fold(0.0, f64::max).max(alike(&a.join(" "), &b.join(" ")))
}

/// How well `found` fits what the file or its name says.
fn fit(found: &Meta, said: &Meta, media: Media) -> (f64, f64) {
    let title = titles(&found.title, &said.title);
    let author = if said.authors.is_empty() || found.authors.is_empty() { None } else { Some(authors(&found.authors, &said.authors)) };
    let score = match (author, media) {
        (Some(a), Media::Comic) => title * 0.85 + a * 0.15,
        (Some(a), _) => title * 0.6 + a * 0.4,
        // A comic's folder only needs the series name, and comic files rarely name an author.
        (None, Media::Comic) => title * 0.95,
        (None, _) => title * 0.75,
    };
    // “Ready Player One” and “Ready Player Two” share an author and most letters.
    (if title < 0.9 { score.min(0.85) } else { score }, title)
}

/// Lookups add the series or the edition to a title, sometimes cut off: “House Atreides (Dune”.
fn tidy_title(m: &mut Meta, media: Media) {
    if media != Media::Comic && let Some((t, _)) = m.title.split_once(" (").filter(|(t, _)| !plain(t).is_empty()) {
        m.title = t.trim().to_owned();
    }
    m.title = m.title.split_whitespace().collect::<Vec<_>>().join(" ").replace(" : ", ": ");
}

/// Takes from the file what an agreeing lookup doesn't know, and the title as the file writes it.
fn enrich(m: &mut Meta, tags: &Meta) {
    if titles(&m.title, &tags.title) < 0.93 || !tags.authors.is_empty() && authors(&m.authors, &tags.authors) < 0.85 {
        return;
    }
    let shouting = tags.title.to_uppercase() == tags.title || tags.title.to_lowercase() == tags.title;
    if !shouting {
        m.title = tags.title.clone();
    }
    if m.series.is_empty() {
        (m.series, m.number) = (tags.series.clone(), tags.number.clone());
    }
    for (to, from) in [(&mut m.year, &tags.year), (&mut m.narrator, &tags.narrator), (&mut m.isbn, &tags.isbn)] {
        if to.is_empty() {
            *to = from.clone();
        }
    }
    // An edition is in the language of its file, whatever the lookup found.
    if !tags.language.is_empty() {
        m.language = tags.language.clone();
    }
}

fn best(found: &Meta, said: &[&Meta], media: Media) -> (f64, f64) {
    said.iter().map(|s| fit(found, s, media)).fold((0.0, 0.0), |a, b| if b.0 > a.0 { b } else { a })
}

fn why(score: f64, title: f64, media: Media) -> &'static str {
    match () {
        _ if score >= SURE && media == Media::Comic => "Same series name",
        _ if score >= SURE => "Same title and author",
        _ if title >= 0.95 => "Same title",
        _ if title >= 0.6 => "Similar title",
        _ => "Weak match",
    }
}

/// Puts the answers in order, best first, each book once.
pub fn rank(found: Vec<(String, Meta)>, tags: Option<&Meta>, names: &[Meta], media: Media) -> Vec<Candidate> {
    let said: Vec<&Meta> = tags.into_iter().chain(names).collect();
    let mut out: Vec<Candidate> = found
        .into_iter()
        .filter(|(_, m)| !plain(&m.title).is_empty())
        .map(|(source, mut meta)| {
            tidy_title(&mut meta, media);
            let (score, title) = best(&meta, &said, media);
            if let Some(t) = tags {
                enrich(&mut meta, t);
            }
            Candidate { why: why(score, title, media).into(), meta, source, score }
        })
        .collect();
    if let Some(t) = tags {
        let names: Vec<&Meta> = names.iter().collect();
        let (score, _) = best(t, &names, media);
        // Slightly behind an equal lookup, which knows the series and the cover.
        out.push(Candidate { meta: t.clone(), source: "The file".into(), score: score * 0.97, why: "Written in the file".into() });
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Candidate> = vec![];
    for c in out {
        match kept.iter_mut().find(|k| same(&k.meta, &c.meta)) {
            None => kept.push(c),
            // The same book from another lookup, which may know its series.
            Some(k) if k.meta.series.is_empty() => (k.meta.series, k.meta.number) = (c.meta.series, c.meta.number),
            Some(_) => {}
        }
    }
    kept.truncate(8);
    kept
}

/// Which of these a recording most likely belongs to, best first, with how well each fits.
pub fn closest(said: &Meta, all: &[Meta]) -> Vec<(usize, f64, &'static str)> {
    let mut out: Vec<_> = all.iter().enumerate().map(|(i, m)| {
        let (score, title) = fit(m, said, Media::Book);
        (i, score, why(score, title, Media::Book))
    }).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

/// The only book of that name among the answers, for something that doesn't say who wrote it.
pub fn only(c: &[Candidate]) -> Option<&Candidate> {
    let mut named = c.iter().filter(|c| c.source != "The file" && c.score >= 0.7 && !c.meta.authors.is_empty());
    let first = named.next()?;
    named.all(|c| authors(&c.meta.authors, &first.meta.authors) > 0.85).then_some(first)
}

/// Whether a lookup that found `found` agrees that there is such a book.
pub fn confirms(found: &[(String, Meta)], said: &Meta, media: Media) -> Option<(String, Meta)> {
    let mut good: Vec<_> = found.iter().map(|(s, m)| {
        let mut m = m.clone();
        tidy_title(&mut m, media);
        (fit(&m, said, media).0, s, m)
    }).filter(|f| f.0 >= SURE).collect();
    good.sort_by(|a, b| b.0.total_cmp(&a.0));
    let series = good.iter().find(|f| !f.2.series.is_empty()).map(|f| (f.2.series.clone(), f.2.number.clone()));
    let (_, source, mut m) = good.into_iter().next()?;
    if m.series.is_empty() && let Some(s) = series {
        (m.series, m.number) = s;
    }
    Some((source.clone(), m))
}

fn same(a: &Meta, b: &Meta) -> bool {
    titles(&a.title, &b.title) > 0.95 && (a.authors.is_empty() || b.authors.is_empty() || authors(&a.authors, &b.authors) > 0.85)
}

/// Whether two lists of authors have one in common, however the name is written.
pub fn share_author(a: &Meta, b: &Meta) -> bool {
    authors(&a.authors, &b.authors) >= 0.85
}

/// Whether two entries of a library may be one work, spelled in different ways. “Dune” and “Dune Messiah” are not.
pub fn twins(a: &Meta, b: &Meta) -> bool {
    let numbers = a.number.is_empty() || b.number.is_empty() || a.number == b.number || plain(&a.series) != plain(&b.series);
    // A typo in a word is fine, another word is another title: “The Clock and the Lamp”, “The Clock and the Bell”.
    let (p, q) = (plain(&a.title), plain(&b.title));
    let (p, q): (Vec<_>, Vec<_>) = (p.split(' ').collect(), q.split(' ').collect());
    let typos = p.len() == q.len() && p.iter().zip(&q).all(|(x, y)| strsim::normalized_levenshtein(x, y) >= 0.7);
    let score = titles(&a.title, &b.title);
    numbers && (score >= 0.93 || score >= 0.8 && typos) && (a.authors.is_empty() || b.authors.is_empty() || authors(&a.authors, &b.authors) >= 0.7)
}

/// The answer, when there is no doubt about it.
pub fn sure(c: &[Candidate]) -> Option<&Candidate> {
    let first = c.first().filter(|f| f.score >= SURE)?;
    c.get(1).is_none_or(|second| second.score < first.score - MARGIN).then_some(first)
}

/// The best answer when all that rival it carry the same title, along with those rivals. Which of
/// them it is only matters if the files would then go somewhere else.
pub fn namesakes(c: &[Candidate]) -> Option<(&Meta, Vec<Meta>)> {
    let first = c.first().filter(|f| f.score >= SURE)?;
    let rivals: Vec<_> = c[1..].iter().take_while(|r| r.score >= first.score - MARGIN).collect();
    let title = &first.meta.title;
    rivals.iter().all(|r| titles(&r.meta.title, title) > 0.95).then(|| (&first.meta, rivals.iter().map(|r| Meta { title: title.clone(), ..r.meta.clone() }).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::readings;
    fn m(title: &str, author: &str) -> Meta {
        Meta { title: title.into(), authors: Some(author.to_owned()).filter(|a| !a.is_empty()).into_iter().collect(), ..Meta::default() }
    }
    fn ask(name: &str, tags: Option<Meta>, found: &[Meta], media: Media) -> (Vec<Candidate>, Option<String>) {
        let c = rank(found.iter().map(|m| ("L".into(), m.clone())).collect(), tags.as_ref(), &readings(name), media);
        let s = sure(&c).map(|c| c.meta.title.clone());
        (c, s)
    }

    #[test]
    fn takes_agreement() {
        let found = [m("Project Hail Mary", "Andy Weir"), m("The Martian", "Andy Weir")];
        assert_eq!(ask("[M4B] Andy Weir - Project Hail Mary", None, &found, Media::Audiobook).1.unwrap(), "Project Hail Mary");
        assert_eq!(ask("Project Hail Mary - Andy Weir", None, &found, Media::Audiobook).1.unwrap(), "Project Hail Mary");
        // Tags and name agree, even when no lookup knows this translation.
        assert!(ask("Problem trzech cial - Cixin Liu", Some(m("Problem trzech ciał", "Cixin Liu")), &[m("The Three-Body Problem", "Cixin Liu")], Media::Book).1.is_some());
    }
    #[test]
    fn asks_when_unsure() {
        let dune = [m("Dune", "Frank Herbert"), m("Dune Messiah", "Frank Herbert"), m("Dune", "Brian Herbert")];
        let (c, s) = ask("dune", None, &dune, Media::Book);
        assert_eq!((s, c[0].meta.title.as_str(), c[0].why.as_str()), (None, "Dune", "Same title"));
        assert!(ask("Dune - Frank Herbert", None, &dune, Media::Book).1.is_some());
        assert!(only(&c).is_none(), "two people wrote a “Dune”");
        assert_eq!(only(&ask("dune", None, &dune[..2], Media::Book).0).unwrap().meta.title, "Dune");
        assert!(only(&ask("scan0001", None, &dune, Media::Book).0).is_none());
        assert!(ask("scan0001", None, &dune, Media::Book).1.is_none());
        assert!(ask("anything", None, &[], Media::Book).0.is_empty());
        // Wrong tags must not win on their own.
        assert!(ask("Emma - Jane Austen", Some(m("Converted by calibre", "Someone")), &[], Media::Book).1.is_none());
    }
    #[test]
    fn matches_comics_by_series() {
        let found = [m("Berserk", "Kentarou Miura"), m("Berserk of Gluttony", "Isshiki")];
        assert_eq!(ask("Berserk", None, &found, Media::Comic).1.unwrap(), "Berserk");
        assert!(ask("The Boys", None, &[m("Boys Over Flowers", "Kamio")], Media::Comic).1.is_none());
    }
    #[test]
    fn tells_a_series_apart() {
        let by = |t: &str| m(t, "Ernest Cline");
        assert!(ask("Ernest Cline - Ready Player One", None, &[by("Ready Player Two")], Media::Book).1.is_none());
        assert!(ask("Ernest Cline - Ready Player One", None, &[by("Ready Player Two"), by("Ready Player One")], Media::Book).1.is_some());
        assert!(ask("Ernest Cline - Tales Part 1", None, &[by("Tales Part 2")], Media::Book).1.is_none());
        assert!(ask("x", Some(by("Dune: House Harkonnen")), &[by("Dune: House Atreides")], Media::Book).1.is_none());
        assert_eq!(ask("House Atreides - Ernest Cline", None, &[by("Dune: House Atreides")], Media::Book).1.unwrap(), "Dune: House Atreides");
    }
    #[test]
    fn keeps_what_the_file_knows() {
        let tags = Meta { series: "Dune".into(), number: "4".into(), ..m("The Winds of Dune", "Brian Herbert") };
        let (c, s) = ask("The Winds of Dune - Brian Herbert", Some(tags), &[m("The winds of dune (Dune", "Brian Herbert")], Media::Book);
        assert_eq!((s.as_deref(), c[0].source.as_str(), c[0].meta.series.as_str(), c[0].meta.number.as_str()), (Some("The Winds of Dune"), "L", "Dune", "4"));
        assert_eq!(c.len(), 1);
    }
    #[test]
    fn knows_namesakes() {
        let rivals = |found: &[Meta]| namesakes(&ask("Berserk", None, found, Media::Comic).0).map(|(m, r)| (m.authors[0].clone(), r.len()));
        assert_eq!(rivals(&[m("Berserk", "Kentarou Miura"), m("Berserk!", "Graham Chester"), m("Berserker", "Fred Saberhagen")]), Some(("Kentarou Miura".into(), 1)));
        assert_eq!(rivals(&[m("Berserker", "Fred Saberhagen")]), None);
        // Books need the author too, so a title alone never gets this far.
        assert!(namesakes(&ask("dune", None, &[m("Dune", "Frank Herbert"), m("Dune", "Brian Herbert")], Media::Book).0).is_none());
    }
    #[test]
    fn tells_copies_from_sequels() {
        let m = |t: &str, a: &str| Meta { title: t.into(), authors: vec![a.into()], ..Meta::default() };
        assert!(twins(&m("Emma", "Jane Austen"), &m("Emma", "J. Austen")) && twins(&m("Murder on the Orient Expres", "Agatha Christie"), &m("Murder on the Orient Express", "Christie, Agatha")));
        assert!(!twins(&m("dune messiah [retail] v2", "Frank Herbert"), &m("Dune", "Frank Herbert")) && !twins(&m("The Clock and the Lamp", "Ada Marsh"), &m("The Clock and the Bell", "Ada Marsh")) && !twins(&m("Dune 1", "Frank Herbert"), &m("Dune 2", "Frank Herbert")) && !twins(&m("Emma", "Jane Austen"), &m("Emma", "Alexander McCall Smith")));
    }
    #[test]
    fn forgives_initials() {
        assert!(authors(&["J.R.R. Tolkien".into()], &["John Tolkien".into()]) > 0.9);
        assert!(authors(&["Frank Herbert".into()], &["Brian Herbert".into()]) < 0.85);
    }
}
