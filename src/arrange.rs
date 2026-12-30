//! Where the files of a title should be in the folder of their library, and whether they are badly
//! placed now. Only names are looked at here. `deliver::shift` does the moving.

use crate::conn::Library;
use crate::db::ShelfRow;
use crate::deliver::{self, join, parent};
use crate::layout;
use crate::media::{self, Media, Work};
use crate::recording::common;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

/// Pairs of old and new place, both below the library's folder.
pub type Moves = Vec<(String, String)>;

/// How a title gets into `to`, a folder that may not be there yet, with its files named as they are. Without
/// a folder it follows the layout of the library. Covers and notes that only belong to it come along.
/// `others` are the files of all other titles in the library. Fails when it is in place already.
pub fn moves(library: &dyn Library, r: &ShelfRow, to: &str, others: &HashSet<&str>) -> Result<Moves> {
    let root = library.folder().context("This app keeps its files to itself.")?;
    let work = Work { name: r.name.clone(), files: r.files.clone() };
    let files: Vec<String> = r.files.iter().map(|f| f.path.clone()).collect();
    let top = common(files.iter().map(String::as_str));
    let mut out: Moves = vec![];
    if to.trim().is_empty() {
        for (from, dst) in library.takes(&work, &r.meta, r.media)? {
            let dst = dst.context("This app keeps its files to itself.")?;
            out.push((from, dst.strip_prefix(root)?.display().to_string()));
        }
        // A format that the library isn't sent goes along with the others.
        let first = out[0].1.clone();
        for f in files.iter().filter(|f| !out.iter().any(|(x, _)| x == *f)).collect::<Vec<_>>() {
            let name = if r.media == Media::Book { format!("{}.{}", media::stem(&first), media::ext(f)) } else { media::file_name(f).to_owned() };
            out.push((f.clone(), join(parent(&first), &name)));
        }
    } else {
        let mut parts: Vec<String> = to.trim_matches(['/', ' ']).split('/').map(layout::clean).collect();
        ensure!(parts.iter().all(|p| !p.is_empty()) && parts.len() <= 6, "“{to}” is not a folder Porterr can make.");
        // Where each title has a folder of its own, it gets one here too.
        let own = parts.last().is_some_and(|p| format!(" {} ", media::plain(p)).contains(&format!(" {} ", media::plain(&r.meta.title))));
        if apart(library, r.media) && !own {
            let number = if r.meta.series.is_empty() || r.meta.number.is_empty() { String::new() } else { format!("{} - ", r.meta.number) };
            parts.push(layout::clean(&format!("{number}{}", r.meta.title)));
        }
        out.extend(files.iter().map(|f| (f.clone(), join(&parts.join("/"), &f[top.len()..]))));
    }
    let target = common(out.iter().map(|(_, t)| t.as_str()));
    let book = out[0].1.clone();
    let with = deliver::company(root, &files, others);
    let mut ends: BTreeMap<String, usize> = BTreeMap::new();
    with.iter().for_each(|f| *ends.entry(media::ext(f)).or_default() += 1);
    for f in with {
        // Several books may share a folder, where a “cover.jpg” would be anyone's.
        let to = if r.media == Media::Book && to.trim().is_empty() {
            let name = if ends[&media::ext(&f)] == 1 { String::new() } else { format!(" - {}", media::stem(&f)) };
            join(parent(&book), &format!("{}{name}.{}", media::stem(&book), media::ext(&f)))
        } else {
            join(target.trim_end_matches('/'), f.strip_prefix(&top).unwrap_or(media::file_name(&f)))
        };
        out.push((f, to));
    }
    out.retain(|(a, b)| a != b);
    ensure!(!out.is_empty(), "It is in the right place already.");
    let leaves: HashSet<&str> = out.iter().map(|(a, _)| a.as_str()).collect();
    let mut seen = HashSet::new();
    for (a, b) in &out {
        ensure!(seen.insert(b.to_lowercase()), "Two files would both become {b}.");
        ensure!(!others.contains(b.as_str()) && !leaves.contains(b.as_str()), "Something else is at {b} already.");
        ensure!(a.to_lowercase() == b.to_lowercase() || !deliver::inside(root, b)?.exists(), "Something else is at {b} already.");
    }
    nested(library, r.media, &out, others)?;
    Ok(out)
}

/// Whether the layout gives each title a folder of its own.
fn apart(library: &dyn Library, media: Media) -> bool {
    library.layout(media).is_some_and(|l| parent(l).contains("{title"))
}

/// Audiobookshelf takes everything below a folder with a title in it for a part of that title. So where each
/// title has a folder of its own, none may end up inside another's, or around it, or in the same.
pub fn nested(library: &dyn Library, media: Media, moves: &Moves, others: &HashSet<&str>) -> Result<()> {
    if !apart(library, media) {
        return Ok(());
    }
    let kind = |f: &str| media::guess_media(&[(f.to_owned(), 1)]);
    let known = |f: &str| kind(f).is_some();
    let below = |f: &str, d: &str| !d.is_empty() && f.strip_prefix(d).is_some_and(|r| r.starts_with('/'));
    for (_, to) in moves.iter().filter(|(_, to)| known(to)) {
        let dir = parent(to);
        if let Some(o) = others.iter().find(|o| known(o) && (below(dir, parent(o)) || below(o, dir) && (parent(o) != dir || kind(o) == kind(to)))) {
            anyhow::bail!("Its new folder would share a place with {o}, and the app would take the two for one title.");
        }
    }
    Ok(())
}

/// Why its place is a bad one, or nothing when a person can find their way there. A folder that has
/// nothing to do with the title, such as “University”, is someone's own order and stays.
pub fn untidy(r: &ShelfRow, moves: &Moves) -> Option<String> {
    static AROUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,4}(\.\d+)?\s*[-.]\s+|\s*\(\d+\)$").unwrap());
    let main = r.files.iter().find(|f| r.media.extensions().contains(&media::ext(&f.path).as_str()))?;
    let (_, to) = moves.iter().find(|(a, _)| *a == main.path)?;
    let dir = parent(&main.path);
    let discs = media::disc(&main.path).unwrap_or_default();
    let dir = dir.strip_suffix(discs).unwrap_or(dir).trim_end_matches('/');
    if dir.is_empty() {
        return (!parent(to).is_empty()).then(|| "It lies loose in the library, without a folder of its own.".to_owned());
    }
    let m = &r.meta;
    let bare = m.title.split(": ").next().unwrap_or(&m.title);
    // A comic is its series.
    let mut names: Vec<String> = m.authors.iter().cloned().chain([m.authors.join(", "), m.series.clone(), m.title.clone(), bare.to_owned()]).map(|n| media::plain(&n)).filter(|n| !n.is_empty()).collect();
    names.dedup();
    let bad = dir.split('/').find(|c| {
        let c = media::plain(&AROUND.replace_all(c, ""));
        let about = names.iter().any(|n| format!(" {c} ").contains(&format!(" {n} ")));
        about && !names.contains(&c)
    })?;
    Some(format!("The folder “{bad}” is named like a download, so apps may take its name for the author or the title."))
}

/// The files of every other title in the same library.
pub fn others<'a>(rows: &'a [ShelfRow], r: &ShelfRow) -> HashSet<&'a str> {
    rows.iter().filter(|x| x.library_id == r.library_id && x.id != r.id).flat_map(|x| x.files.iter().map(|f| f.path.as_str())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::{Open, Settings, type_of};
    use crate::media::{Meta, WorkFile};
    use std::path::Path;
    use std::sync::Arc;

    fn library(app: &str, root: &Path) -> Arc<dyn Library> {
        let t = type_of(app).unwrap();
        let s = Settings::accept(t, serde_json::json!({ "folder": root }).as_object().unwrap(), None).unwrap();
        let Ok(Open::Library(l)) = (t.open)(&s, &reqwest::Client::new()) else { panic!() };
        l
    }
    fn row(root: &Path, id: i64, media: Media, files: &[&str], title: &str, author: &str, series: &str, number: &str) -> ShelfRow {
        for f in files {
            std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
            std::fs::write(root.join(f), f).unwrap();
        }
        let meta = Meta { title: title.into(), authors: Some(author.to_owned()).filter(|a| !a.is_empty()).into_iter().collect(), series: series.into(), number: number.into(), ..Meta::default() };
        ShelfRow { id, library_id: 1, media, name: title.into(), files: files.iter().map(|f| WorkFile { path: f.to_string(), size: 1 }).collect(), size: 1, meta, candidates: vec![], state: "sure".into(), shown: None, unseen: false, art: String::new(), art_at: Default::default(), art_tag: String::new(), sound: None }
    }
    fn to(m: &Moves) -> Vec<&str> {
        m.iter().map(|x| x.1.as_str()).collect()
    }

    #[test]
    fn finds_bad_places() {
        let d = tempfile::tempdir().unwrap();
        let l = library("audiobookshelf", d.path());
        use Media::Audiobook as A;
        let rows = [
            row(d.path(), 1, A, &["A Little Life.m4b"], "A Little Life", "Hanya Yanagihara", "", ""),
            row(d.path(), 2, A, &["1968 - Do Androids Dream of Electric Sheep (Carpenter) 64k {193mb}/a.mp3", "1968 - Do Androids Dream of Electric Sheep (Carpenter) 64k {193mb}/b.mp3"], "Do Androids Dream of Electric Sheep", "Philip K. Dick", "", ""),
            row(d.path(), 3, A, &["Dan Simmons - The Hyperion Cantos/01 - Hyperion/CD 1/1.mp3", "Dan Simmons - The Hyperion Cantos/01 - Hyperion/CD 2/1.mp3"], "Hyperion", "Dan Simmons", "Hyperion Cantos", "1"),
            row(d.path(), 4, A, &["Dan Simmons - The Hyperion Cantos/02 - Fall/1.mp3"], "The Fall of Hyperion", "Dan Simmons", "Hyperion Cantos", "2"),
            row(d.path(), 5, A, &["Frank Herbert/Dune/2 - Dune Messiah/x.m4b"], "Dune Messiah", "Frank Herbert", "Dune", "2"),
            row(d.path(), 6, A, &["Cixin Liu/The Dark Forest (2008)/x.m4b"], "The Dark Forest", "Cixin Liu", "", ""),
            row(d.path(), 7, A, &["Lectures/Dune Messiah.m4b"], "Dune Messiah", "Frank Herbert", "", ""),
        ];
        let note = "1968 - Do Androids Dream of Electric Sheep (Carpenter) 64k {193mb}/info.txt";
        std::fs::write(d.path().join(note), "n").unwrap();
        std::fs::write(d.path().join("A Little Life.jpg"), "c").unwrap();
        let go = |n: usize| moves(&*l, &rows[n], "", &others(&rows, &rows[n]));
        let m = go(0).unwrap();
        assert_eq!(to(&m), ["Hanya Yanagihara/A Little Life/A Little Life.m4b", "Hanya Yanagihara/A Little Life/A Little Life.jpg"]);
        assert!(untidy(&rows[0], &m).unwrap().contains("loose"));
        let m = go(1).unwrap();
        assert_eq!(to(&m), ["a.mp3", "b.mp3", "info.txt"].map(|f| format!("Philip K. Dick/Do Androids Dream of Electric Sheep/{f}")));
        assert!(untidy(&rows[1], &m).unwrap().contains("1968"));
        let m = go(2).unwrap();
        assert_eq!(to(&m), ["Dan Simmons/Hyperion Cantos/1 - Hyperion/CD 1/1.mp3", "Dan Simmons/Hyperion Cantos/1 - Hyperion/CD 2/1.mp3"]);
        assert!(untidy(&rows[2], &m).is_some());
        assert_eq!(go(4).unwrap_err().to_string(), "It is in the right place already.");
        assert!(untidy(&rows[5], &go(5).unwrap()).is_none(), "another order, but a clear one");
        assert!(untidy(&rows[6], &go(6).unwrap()).is_none(), "someone's own folder");
        // Not into the folder of another title, nor around one
        let loose = |id, file: &str, title: &str, series: &str, n: &str| row(d.path(), id, A, &[file], title, "Frank Herbert", series, n);
        let (dune, second) = (loose(8, "Frank Herbert/Dune/Dune.mp3", "Dune", "", ""), loose(9, "Dune Two [x].mp3", "Dune Two", "Dune", "2"));
        let both = [dune, second];
        assert!(moves(&*l, &both[1], "", &others(&both, &both[1])).unwrap_err().to_string().contains("for one title"));
        let both = [loose(8, "Dune [x].mp3", "Dune", "", ""), loose(9, "Frank Herbert/Dune/2 - Two/a.mp3", "Two", "Dune", "2")];
        assert!(moves(&*l, &both[0], "", &others(&both, &both[0])).unwrap_err().to_string().contains("for one title"));
        // Into a folder of someone's choice, with the discs
        let m = moves(&*l, &rows[2], "Space: Opera/Hyperion", &others(&rows, &rows[2])).unwrap();
        assert_eq!(to(&m), ["Space - Opera/Hyperion/CD 1/1.mp3", "Space - Opera/Hyperion/CD 2/1.mp3"]);
        assert_eq!(to(&moves(&*l, &rows[2], "Space Opera/Dan Simmons", &others(&rows, &rows[2])).unwrap())[0], "Space Opera/Dan Simmons/1 - Hyperion/CD 1/1.mp3", "each title has its own");
        assert!(moves(&*l, &rows[0], "Lectures/A Little Life", &HashSet::from(["Lectures/A Little Life/other.mp3"])).is_err() && moves(&*l, &rows[0], "Lectures/A Little Life", &HashSet::from(["Lectures/A Little Life/book.epub"])).is_ok());
        assert!(moves(&*l, &rows[0], "../x", &HashSet::new()).is_err() && moves(&*l, &rows[0], "a//b", &HashSet::new()).is_err());
        // There and back, as the same folder
        let m = go(1).unwrap();
        let ino = |p: &str| std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(d.path().join(p)).unwrap());
        let was = ino(parent(note));
        deliver::shift(d.path(), &m).unwrap();
        assert_eq!(ino("Philip K. Dick/Do Androids Dream of Electric Sheep"), was);
        assert!(d.path().join("Philip K. Dick/Do Androids Dream of Electric Sheep/info.txt").is_file() && !d.path().join(parent(note)).exists());
        deliver::shift(d.path(), &m.into_iter().map(|(a, b)| (b, a)).collect::<Vec<_>>()).unwrap();
        assert!(d.path().join(note).is_file() && !d.path().join("Philip K. Dick").exists());
    }
    #[test]
    fn keeps_covers_apart() {
        let d = tempfile::tempdir().unwrap();
        let l = library("kavita", d.path());
        let rows = [
            row(d.path(), 1, Media::Book, &["dune retail/dune.epub", "dune retail/dune.mobi"], "Dune", "Frank Herbert", "Dune", "1"),
            row(d.path(), 2, Media::Book, &["Mix/a.epub"], "Emma", "Jane Austen", "", ""),
            row(d.path(), 3, Media::Book, &["Mix/b.epub"], "Persuasion", "Jane Austen", "", ""),
            row(d.path(), 4, Media::Comic, &["Maus/Maus v01.cbz"], "Maus", "", "", ""),
            row(d.path(), 5, Media::Comic, &["The Boys v01.cbr"], "The Boys", "", "", ""),
        ];
        for f in ["dune retail/cover.jpg", "dune retail/metadata.opf", "Mix/cover.jpg"] {
            std::fs::write(d.path().join(f), f).unwrap();
        }
        let go = |n: usize| moves(&*l, &rows[n], "", &others(&rows, &rows[n]));
        let m = go(0).unwrap();
        assert_eq!(to(&m), ["epub", "mobi", "jpg", "opf"].map(|e| format!("Dune/01 - Dune.{e}")));
        assert!(untidy(&rows[0], &m).is_some());
        assert_eq!(to(&go(1).unwrap()), ["Emma/Emma.epub"], "whose cover it is can't be told");
        assert!(untidy(&rows[3], &go(3).unwrap()).is_none());
        let m = go(4).unwrap();
        assert_eq!((to(&m), untidy(&rows[4], &m).is_some()), (vec!["The Boys/The Boys Vol.01.cbr"], true));
        // Nothing is written over
        std::fs::create_dir_all(d.path().join("Emma")).unwrap();
        std::fs::write(d.path().join("Emma/Emma.epub"), "other").unwrap();
        assert!(go(1).unwrap_err().to_string().contains("Something else"));
        assert!(deliver::shift(d.path(), &[("Maus/Maus v01.cbz".into(), "M/a.cbz".into()), ("Mix/a.epub".into(), "Emma/Emma.epub".into())]).is_err() && d.path().join("Maus/Maus v01.cbz").is_file());
        for bad in [("Mix/a.epub", "Mix/a.pdf"), ("Mix/a.epub", ".x/a.epub"), ("Mix/a.epub", "../a.epub"), ("Mix/none.epub", "Mix/c.epub")] {
            assert!(deliver::shift(d.path(), &[(bad.0.into(), bad.1.into())]).is_err(), "{bad:?}");
        }
        // A step that fails in the middle takes the others back
        std::fs::write(d.path().join("Wall"), "").unwrap();
        assert!(deliver::shift(d.path(), &[("Mix/a.epub".into(), "New/a.epub".into()), ("Mix/b.epub".into(), "Wall/b.epub".into())]).is_err());
        assert!(d.path().join("Mix/a.epub").is_file() && d.path().join("Mix/b.epub").is_file() && !d.path().join("New").exists());
    }
}
