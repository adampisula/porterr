//! The parts of an audiobook in the order they play, and everything that looks wrong about them.
//! Porterr shows this to a person before it sends a recording anywhere, so it says what it doubts
//! instead of guessing.

use crate::media::{self, Work, WorkFile, ext, file_name, plain, stem};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub path: String,
    pub size: u64,
    pub seconds: Option<u64>,
    /// Whether it is meant to be sent.
    pub on: bool,
    /// Why not, when it isn't.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    /// In playing order.
    pub parts: Vec<Part>,
    pub doubts: Vec<String>,
    /// Covers, playlists and notes, which stay behind.
    pub rest: usize,
}

const PACKED: &[&str] = &["rar", "zip", "7z", "tar", "gz", "tgz", "bz2", "xz"];
const LOCKED: &[&str] = &["aax", "aaxc", "aa", "m4p"];
/// Formats whose length Porterr can read, so failing at it means something.
const READABLE: &[&str] = &["mp3", "m4b", "m4a", "mp4", "flac", "ogg", "oga", "opus", "wav", "aiff", "aif", "ape", "wv", "aac"];

static OF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(\d+)\s*(?:of|/)\s*(\d+)").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
static SAMPLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|[^a-z])sample([^a-z]|$)").unwrap());
static DISC_NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:cd|dis[ck]|part|side)[\s_.-]*(\d+)").unwrap());
static DISC_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(cd|dis[ck]|part|pt|side|volume|vol)\b").unwrap());

fn numbers(s: &str) -> Vec<u64> {
    NUMBER.find_iter(s).map(|m| m.as_str().parse().unwrap_or(u64::MAX)).collect()
}

/// Sorts "Part 2" before "Part 10".
fn natural(name: &str) -> Vec<(u64, String)> {
    let name = name.rsplit_once('.').map_or(name, |(s, _)| s).to_lowercase();
    let (mut key, mut at) = (vec![], 0);
    for m in NUMBER.find_iter(&name) {
        key.push((0, name[at..m.start()].to_owned()));
        key.push((m.as_str().parse().unwrap_or(u64::MAX), String::new()));
        at = m.end();
    }
    if at < name.len() {
        key.push((0, name[at..].to_owned()));
    }
    key
}

/// The order Tandem plays files in: by the numbers in their names, else by their tags, else by name.
fn order<T>(files: &mut [T], name: impl Fn(&T) -> &str, place: impl Fn(&T) -> Option<(u32, u32)>) -> bool {
    let numbered: HashSet<Vec<u64>> = files.iter().map(|f| numbers(name(f).rsplit_once('.').map_or(name(f), |(s, _)| s))).filter(|n| !n.is_empty()).collect();
    let placed: HashSet<(u32, u32)> = files.iter().filter_map(&place).collect();
    let known = numbered.len() == files.len() || placed.len() == files.len();
    if numbered.len() < files.len() && placed.len() == files.len() {
        files.sort_by_key(|f| place(f));
    } else {
        files.sort_by_key(|f| natural(name(f)));
    }
    known || files.len() < 2
}

/// Numbers missing from a run, when these are one.
fn gaps(all: &BTreeSet<u64>) -> Vec<u64> {
    let (Some(first), Some(last)) = (all.first(), all.last()) else { return vec![] };
    // Years and chapter codes are numbers too, but not a run.
    if last - first >= 3 * all.len() as u64 {
        return vec![];
    }
    (*first..=*last).filter(|n| !all.contains(n)).collect()
}

fn list(n: &[u64]) -> String {
    let shown = n.iter().take(5).map(u64::to_string).collect::<Vec<_>>().join(", ");
    if n.len() > 5 { format!("{shown} and {} more", n.len() - 5) } else { shown }
}

/// The folder all these files share, ending in a slash.
pub fn common<'a>(mut paths: impl Iterator<Item = &'a str>) -> String {
    let dir = |p: &str| p.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
    let mut c = paths.next().map(dir).unwrap_or_default();
    for p in paths {
        while !p.starts_with(&c) {
            c = dir(c.trim_end_matches('/'));
        }
    }
    c
}

struct File {
    part: Part,
    album: String,
    place: Option<(u32, u32)>,
}

/// Looks at an audiobook in a download. `all` is every file of the download, `others` are the
/// other audiobooks that Porterr sees in it. Reads files, so it blocks.
pub fn read(root: &Path, work: &Work, all: &[WorkFile], others: &[&Work]) -> Recording {
    let mut doubts = vec![];
    let all = if all.is_empty() { &work.files } else { all };
    let mine: HashSet<&str> = work.files.iter().map(|f| f.path.as_str()).collect();
    let elsewhere = |p: &str| others.iter().find(|w| w.files.iter().any(|f| f.path == p));
    let mut files: Vec<File> = all
        .iter()
        .filter(|f| media::is_audio(&f.path) && !stem(&f.path).starts_with("._"))
        .map(|f| {
            let on = mine.contains(f.path.as_str());
            let path = crate::deliver::inside(root, &f.path).ok();
            let whole = path.as_ref().and_then(|p| std::fs::metadata(p).ok()).is_some_and(|m| f.size == 0 || m.len() == f.size);
            let sound = path.filter(|_| on && whole).and_then(|p| media::sound(&p));
            let note = if !on && media::is_sample(&f.path) { "Looks like a sample".into() } else if !on { elsewhere(&f.path).map_or("Not part of this audiobook, as Porterr reads it".into(), |w| format!("Belongs to “{}”", w.name)) } else { String::new() };
            if on && !whole {
                doubts.push(format!("{} is missing or not complete.", file_name(&f.path)));
            } else if on && sound.as_ref().is_none_or(|s| s.seconds == 0) && READABLE.contains(&ext(&f.path).as_str()) {
                doubts.push(format!("Porterr can’t read {}. It may be damaged.", file_name(&f.path)));
            }
            let (seconds, album, place) = sound.map_or((None, String::new(), None), |s| (Some(s.seconds).filter(|s| *s > 0), s.album, s.place));
            File { part: Part { path: f.path.clone(), size: f.size, seconds, on, note }, album, place }
        })
        .collect();
    if doubts.len() > 4 {
        let more = doubts.len() - 3;
        doubts.truncate(3);
        doubts.push(format!("The same goes for {more} more files."));
    }

    // Samples
    if files.iter().any(|f| f.part.on && !SAMPLE.is_match(file_name(&f.part.path))) {
        for f in files.iter_mut().filter(|f| f.part.on && SAMPLE.is_match(file_name(&f.part.path))) {
            (f.part.on, f.part.note) = (false, "Looks like a sample".into());
            doubts.push(format!("{} looks like a sample, so it is left out.", file_name(&f.part.path)));
        }
    }
    // The same recording twice
    let mut kinds: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    for f in files.iter().filter(|f| f.part.on) {
        let k = kinds.entry(ext(&f.part.path)).or_default();
        *k = (k.0 + 1, k.1 + f.part.seconds.unwrap_or(0));
    }
    if kinds.len() > 1 {
        let names = kinds.keys().map(|k| k.to_uppercase()).collect::<Vec<_>>().join(" and ");
        let (low, high) = (kinds.values().map(|k| k.1).min().unwrap_or(0), kinds.values().map(|k| k.1).max().unwrap_or(0));
        if low > 0 && low * 100 >= high * 95 {
            // M4B has chapters. Otherwise fewer files is less that can go wrong.
            let keep = if kinds.contains_key("m4b") { "m4b".to_owned() } else { kinds.iter().min_by_key(|(_, k)| k.0).unwrap().0.clone() };
            for f in files.iter_mut().filter(|f| f.part.on && ext(&f.part.path) != keep) {
                (f.part.on, f.part.note) = (false, format!("The same recording as the {}", keep.to_uppercase()));
            }
            doubts.push(format!("It holds the same recording as {names}. Only the {} is chosen.", keep.to_uppercase()));
        } else {
            doubts.push(format!("It mixes {names}. Check that nothing is in there twice."));
        }
    }
    let on: Vec<&File> = files.iter().filter(|f| f.part.on).collect();
    let total: u64 = on.iter().filter_map(|f| f.part.seconds).sum();
    if on.len() > 2 && let Some(whole) = on.iter().find(|f| f.part.seconds.is_some_and(|s| s > 600 && (s * 2).abs_diff(total) * 50 < total)) {
        doubts.push(format!("{} is as long as all the others together, so the recording may be in there twice.", file_name(&whole.part.path)));
    }
    let mut seen: BTreeMap<(u64, u64), &str> = BTreeMap::new();
    for f in &on {
        if let Some(s) = f.part.seconds && s > 60 && let Some(twin) = seen.insert((f.part.size, s), &f.part.path) {
            doubts.push(format!("{} and {} seem to be the same file.", file_name(twin), file_name(&f.part.path)));
        }
    }

    // Missing discs and parts
    let mut folders: BTreeMap<String, Vec<&File>> = BTreeMap::new();
    on.iter().for_each(|f| folders.entry(f.part.path.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_owned())).or_default().push(f));
    let discs: BTreeSet<u64> = folders.keys().filter(|d| !OF.is_match(d)).filter_map(|d| DISC_NO.captures(media::disc(&format!("{d}/x"))?)?[1].parse().ok()).collect();
    let mut missing = gaps(&discs);
    if discs.len() > 1 && discs.first().is_some_and(|f| *f > 1) {
        missing.splice(0..0, 1..*discs.first().unwrap());
    }
    if !missing.is_empty() {
        doubts.push(format!("Disc {} seems to be missing.", list(&missing)));
    } else if discs.len() == 1 && discs.first().is_some_and(|f| *f > 1) {
        doubts.push(format!("It only holds disc {}.", discs.first().unwrap()));
    }
    let mut said: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    for f in &on {
        // “Part 1 of 6”, in the file or in its folder.
        for c in [stem(&f.part.path), f.part.path.rsplit('/').nth(1).unwrap_or_default()].iter().filter_map(|s| OF.captures(s)) {
            if let (Ok(n), Ok(of)) = (c[1].parse(), c[2].parse::<u64>()) && of < 2000 {
                said.entry(of).or_default().insert(n);
            }
        }
    }
    for (of, have) in said.iter().filter(|(of, have)| **of > 1 && (have.len() as u64) < **of) {
        doubts.push(format!("The names speak of {of} parts, but there are only {}.", have.len()));
    }
    let mut ended = 0;
    let mut keys: Vec<&String> = folders.keys().collect();
    keys.sort_by_key(|k| natural(k));
    for k in keys {
        let all: Vec<Vec<u64>> = folders[k].iter().map(|f| numbers(stem(&f.part.path))).collect();
        let len = all.iter().map(Vec::len).min().unwrap_or(0);
        // The number that differs from file to file is the one that counts them.
        let run = (0..len).map(|i| all.iter().map(|n| n[i]).collect::<BTreeSet<_>>()).find(|r| r.len() == all.len() && all.len() > 1);
        let Some(run) = run else { continue };
        let place = if folders.len() > 1 { format!(" in {}", file_name(k)) } else { String::new() };
        let first = *run.first().unwrap();
        let missing = gaps(&run);
        if !missing.is_empty() {
            doubts.push(format!("Part {}{place} seems to be missing.", list(&missing)));
        }
        if first > 1 && first != ended + 1 && first < 1000 {
            doubts.push(format!("The numbers{place} start at {first}, so the beginning may be missing."));
        }
        ended = *run.last().unwrap();
    }
    let albums: BTreeSet<String> = on.iter().map(|f| plain(&DISC_WORD.replace_all(&f.album, " "))).map(|a| a.split(' ').filter(|w| w.parse::<u64>().is_err()).collect::<Vec<_>>().join(" ")).filter(|a| !a.is_empty()).collect();
    if albums.len() > 1 {
        doubts.push(format!("The files are tagged as {} different albums, so this may be more than one book.", albums.len()));
    }

    // What Porterr can't look into
    let found = |kinds: &[&str]| all.iter().filter(|f| kinds.contains(&ext(&f.path).as_str())).map(|f| file_name(&f.path).to_owned()).collect::<Vec<_>>();
    let some = |f: &[String]| if f.len() > 1 { format!("{} and {} more files are", f[0], f.len() - 1) } else { format!("{} is", f[0]) };
    let (packed, locked) = (found(PACKED), found(LOCKED));
    if !packed.is_empty() {
        doubts.push(format!("{} packed. Porterr doesn’t look inside, so unpack it if it holds audio.", some(&packed)));
    }
    if !locked.is_empty() {
        doubts.push(format!("{} copy-protected and can’t be used.", some(&locked)));
    }
    if !others.is_empty() {
        doubts.push(format!("Porterr sees {} audiobooks in this download. If files of this one ended up with another, tick them below.", others.len() + 1));
    }
    let rest = all.iter().filter(|f| mine.contains(f.path.as_str()) && !media::is_audio(&f.path)).count();

    // Only what plays decides how the order is found, as it does in Tandem.
    let (mut on, off): (Vec<File>, Vec<File>) = files.into_iter().partition(|f| f.part.on);
    if !order(&mut on, |f| &f.part.path, |f| f.place) {
        doubts.push("Neither the names nor the tags number the files, so they are in order of the alphabet.".into());
    }
    let mut off: Vec<Part> = off.into_iter().map(|f| f.part).collect();
    off.sort_by_key(|p| natural(&p.path));
    Recording { parts: on.into_iter().map(|f| f.part).chain(off).collect(), doubts, rest }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Media, works};

    /// Silence of a certain length.
    fn wav(seconds: u32, extra: u32) -> Vec<u8> {
        let n = seconds * 100 + extra;
        let mut v = b"RIFF".to_vec();
        v.extend((36 + n).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        for x in [1u16, 1, 100, 0, 100, 0, 1, 8] {
            v.extend(x.to_le_bytes());
        }
        v.extend(b"data");
        v.extend(n.to_le_bytes());
        v.extend(vec![128; n as usize]);
        v
    }
    fn go(files: &[(&str, u32)]) -> (Vec<String>, Vec<String>) {
        let d = tempfile::tempdir().unwrap();
        let all: Vec<WorkFile> = files.iter().enumerate().map(|(i, (p, s))| {
            let to = d.path().join(p);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            let bytes = if *s > 0 { wav(*s, i as u32) } else { b"?".to_vec() };
            std::fs::write(&to, &bytes).unwrap();
            WorkFile { path: p.to_string(), size: bytes.len() as u64 }
        }).collect();
        let found = works("t", &all.iter().map(|f| (f.path.clone(), f.size)).collect::<Vec<_>>(), Media::Audiobook);
        let r = read(d.path(), &found[0], &all, &found.iter().skip(1).collect::<Vec<_>>());
        (r.parts.iter().filter(|p| p.on).map(|p| p.path.clone()).collect(), r.doubts)
    }

    #[test]
    fn plays_in_order() {
        assert_eq!(go(&[("d/10.wav", 5), ("d/2.wav", 5), ("d/1.wav", 5), ("d/3.wav", 5), ("d/4.wav", 5), ("d/5.wav", 5), ("d/6.wav", 5), ("d/7.wav", 5), ("d/8.wav", 5), ("d/9.wav", 5)]).0[..3], ["d/1.wav", "d/2.wav", "d/3.wav"]);
        let (p, doubts) = go(&[("d/CD2/01.wav", 5), ("d/CD1/02.wav", 5), ("d/CD1/01.wav", 5), ("d/cover.jpg", 0)]);
        assert_eq!((p, doubts), (vec!["d/CD1/01.wav".into(), "d/CD1/02.wav".into(), "d/CD2/01.wav".into()], vec![]));
        // Numbers that go on from disc to disc are fine, and so is a single file.
        assert_eq!(go(&[("d/CD1/01.wav", 5), ("d/CD1/02.wav", 5), ("d/CD2/03.wav", 5), ("d/CD2/04.wav", 5)]).1, Vec::<String>::new());
        assert_eq!(go(&[("Dune (1965).wav", 5)]).1, Vec::<String>::new());
        assert_eq!(go(&[("d/01 - Book 3.wav", 5), ("d/02 - Book 3.wav", 5)]).1, Vec::<String>::new());
    }
    #[test]
    fn says_what_is_odd() {
        let odd = |files: &[(&str, u32)], what: &str| {
            let d = go(files).1;
            assert!(d.iter().any(|d| d.contains(what)), "{what}: {d:?}");
        };
        odd(&[("d/01.wav", 5), ("d/02.wav", 5), ("d/04.wav", 5)], "Part 3 seems to be missing");
        odd(&[("d/03.wav", 5), ("d/04.wav", 5)], "start at 3");
        odd(&[("d/CD1/1.wav", 5), ("d/CD3/1.wav", 5)], "Disc 2 seems");
        odd(&[("d/CD2/1.wav", 5), ("d/CD3/1.wav", 5)], "Disc 1 seems");
        odd(&[("d/Part 1 of 3.wav", 5), ("d/Part 2 of 3.wav", 5)], "3 parts, but there are only 2");
        odd(&[("d/a.wav", 5), ("d/b.wav", 5)], "alphabet");
        odd(&[("d/1.wav", 5), ("d/2.mp3", 0)], "can’t read 2.mp3");
        odd(&[("d/1.wav", 5), ("d/x.rar", 0)], "packed");
        odd(&[("d/1.wav", 5), ("d/x.aax", 0)], "copy-protected");
        odd(&[("d/Dune/1.wav", 5), ("d/Emma/1.wav", 5)], "2 audiobooks");
        odd(&[("d/1.wav", 400), ("d/2.wav", 400), ("d/whole 3.wav", 800)], "twice");
        let (p, d) = go(&[("d/1.wav", 5), ("d/2.wav", 5), ("d/Sample/x.wav", 1)]);
        assert!(p.len() == 2 && d.is_empty(), "{d:?}");
        let (p, d) = go(&[("d/1.wav", 5), ("d/2.wav", 5), ("d/sample of 3.wav", 1)]);
        assert!(p.len() == 2 && d.iter().any(|d| d.contains("sample")), "{d:?}");
    }
    #[test]
    fn finds_the_shared_folder() {
        assert_eq!(common(["a/b/CD1/1", "a/b/CD2/1"].into_iter()), "a/b/");
        assert_eq!(common(["a/bc/1", "a/bd/1"].into_iter()), "a/");
        assert_eq!(common(["a/1", "b/1"].into_iter()), "");
        assert_eq!(common(["1"].into_iter()), "");
    }
}
