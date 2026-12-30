//! Plans where each file goes and copies it there. Downloads are only ever read.

use crate::layout;
use crate::media::{self, Media, Meta, Work};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Called with the bytes copied since the last call.
pub type Progress = Arc<dyn Fn(u64) + Send + Sync>;

/// A different file is already where this one should go.
#[derive(Debug)]
pub struct Conflict(pub String);
impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "A different file is already at {}", self.0)
    }
}
impl std::error::Error for Conflict {}

/// Pairs of source (in the download folder) and target (in the library folder).
pub type Plan = Vec<(String, String)>;

pub fn plan(work: &Work, meta: &Meta, media: Media, template: &str, formats: &[String]) -> Result<Plan> {
    let main = |p: &str| media.extensions().contains(&media::ext(p).as_str());
    let fits = |p: &str| formats.is_empty() || formats.contains(&media::ext(p));
    let mut out = Plan::new();
    for f in &work.files {
        let audio = media == Media::Audiobook;
        // A cover or a companion PDF goes along with an audiobook whatever the library's formats are.
        let beside = audio && !crate::media::guess_media(&[(f.path.clone(), 1)]).is_some_and(|m| m == Media::Audiobook);
        if !beside && (!main(&f.path) || !fits(&f.path)) {
            continue;
        }
        let mut vars = meta.vars();
        let name = media::file_name(&f.path);
        vars.insert("file", media::stem(name).to_owned());
        vars.insert("ext", media::ext(name));
        if media == Media::Comic {
            let c = media::comic(media::stem(name));
            vars.insert("series", meta.title.clone());
            for (k, v) in [("volume", c.volume), ("chapter", c.chapter)] {
                if !v.is_empty() {
                    vars.insert(k, v);
                }
            }
        }
        let mut path = layout::render(template, &vars)?;
        if beside {
            // Beside the audio files, under its own name.
            path = join(parent(&path), &original(name));
        }
        if audio && let Some(disc) = media::disc(&f.path) {
            path = join(&join(parent(&path), &disc.split('/').map(layout::clean).collect::<Vec<_>>().join("/")), media::file_name(&path));
        }
        out.push((f.path.clone(), path));
    }
    ensure!(!out.is_empty(), "None of the files are {}.", if formats.is_empty() { format!("{}s", media.word()) } else { formats.join(", ") });
    // A layout without numbers would put several files in one place. Those keep their own names.
    let mut count: HashMap<String, usize> = HashMap::new();
    out.iter().for_each(|(_, to)| *count.entry(to.to_lowercase()).or_default() += 1);
    for (from, to) in &mut out {
        if count[&to.to_lowercase()] > 1 {
            *to = join(parent(to), &original(media::file_name(from)));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (_, to) in &out {
        ensure!(seen.insert(to.to_lowercase()), "Two files would both become {to}. Use a layout with {{file}}, {{volume}} or {{chapter}}.");
    }
    Ok(out)
}

fn original(name: &str) -> String {
    let e = media::ext(name);
    if e.is_empty() { layout::clean(name) } else { format!("{}.{e}", layout::clean(media::stem(name))) }
}
pub fn parent(p: &str) -> &str {
    p.rsplit_once('/').map_or("", |(d, _)| d)
}
pub fn join(a: &str, b: &str) -> String {
    if a.is_empty() { b.to_owned() } else { format!("{a}/{b}") }
}

/// Torrents name their own files, so make sure a name can't point outside the download folder.
pub fn inside(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel = Path::new(rel);
    ensure!(rel.components().all(|c| matches!(c, Component::Normal(_))), "The torrent has a file with an unsafe name: {}", rel.display());
    Ok(root.join(rel))
}

/// Whether the folder is there and Porterr may write in it.
pub fn check_folder(folder: &Path) -> Result<()> {
    // Never create the library folder itself: when it is missing, a disk is usually not mounted.
    ensure!(folder.is_dir(), "The folder {} does not exist, or Porterr can’t see it.", folder.display());
    let probe = folder.join(format!(".porterr-{}", crate::random_token()));
    std::fs::write(&probe, b"").with_context(|| format!("Porterr may not write in {}", folder.display()))?;
    std::fs::remove_file(&probe)?;
    Ok(())
}

/// Copies everything or explains why not. Files that are already there are kept. Blocks.
pub fn copy(root: &Path, library: &Path, plan: &Plan, replace: bool, progress: &Progress) -> Result<Vec<String>> {
    ensure!(library.is_dir(), "The folder {} does not exist, or Porterr can’t see it.", library.display());
    let mut todo = vec![];
    let sources = plan.iter().map(|(from, _)| inside(root, from)).collect::<Result<Vec<_>>>()?;
    for (from, to) in plan {
        let (src, dst) = (inside(root, from)?, inside(library, to)?);
        let size = std::fs::metadata(&src).with_context(|| format!("Can’t read {}", src.display()))?.len();
        match std::fs::metadata(&dst) {
            Ok(m) if m.is_file() && m.len() == size && same_bytes(&src, &dst)? => progress(size),
            // Sorting a library into its own folder must not write over what it has yet to copy.
            Ok(m) if m.is_file() && sources.iter().any(|s| *s != src && same_file(s, &dst)) => bail!("{} is another file of the same work, so Porterr can’t write there. Rename it first.", dst.display()),
            Ok(m) if m.is_file() && replace => todo.push((src, dst)),
            Ok(m) if m.is_file() => bail!(Conflict(dst.display().to_string())),
            Ok(_) => bail!("There is a folder at {}, where a file should go.", dst.display()),
            Err(_) => todo.push((src, dst)),
        }
    }
    for (src, dst) in todo {
        let dir = dst.parent().context("no folder")?;
        let _mine = Claim::on(&dst)?;
        // Another work may have arrived there since the check above.
        ensure!(replace || !dst.exists(), Conflict(dst.display().to_string()));
        std::fs::create_dir_all(dir).with_context(|| format!("Can’t create {}", dir.display()))?;
        // Under a hidden name until it is complete, so no app picks up half a file.
        let part = dir.join(format!(".{}.porterr", dst.file_name().unwrap_or_default().to_string_lossy()));
        let done = copy_one(&src, &part, progress).and_then(|()| std::fs::rename(&part, &dst).map_err(Into::into));
        if let Err(e) = done {
            let _ = std::fs::remove_file(&part);
            return Err(e.context(format!("Can’t write {}", dst.display())));
        }
    }
    Ok(plan.iter().map(|(_, to)| library.join(to).display().to_string()).collect())
}

/// Keeps two works from writing the same file at once.
struct Claim(PathBuf);
static CLAIMED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(vec![]);
impl Claim {
    fn on(p: &Path) -> Result<Claim> {
        let mut all = CLAIMED.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(!all.iter().any(|x| x == p), Conflict(p.display().to_string()));
        all.push(p.to_owned());
        Ok(Claim(p.to_owned()))
    }
}
impl Drop for Claim {
    fn drop(&mut self) {
        CLAIMED.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| *x != self.0);
    }
}

/// Whether two paths are one file, also through links and mounts.
pub fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((std::fs::metadata(a), std::fs::metadata(b)), (Ok(a), Ok(b)) if (a.dev(), a.ino()) == (b.dev(), b.ino()))
}

pub fn same_bytes(a: &Path, b: &Path) -> Result<bool> {
    let open = |p: &Path| std::fs::File::open(p).with_context(|| format!("Can’t read {}", p.display()));
    let (mut a, mut b) = (open(a)?, open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(b.read(&mut y)? == 0);
        }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// Every file below a folder, by relative path. Hidden files, NAS thumbnails and `skip` are left out.
pub fn walk(root: &Path, skip: &[PathBuf]) -> Result<Vec<(String, u64)>> {
    ensure!(root.is_dir(), "The folder {} does not exist, or Porterr can’t see it.", root.display());
    let mut out = vec![];
    let mut todo = vec![root.to_owned()];
    while let Some(dir) = todo.pop() {
        let list = match std::fs::read_dir(&dir) {
            Ok(l) => l,
            Err(e) if dir == root => return Err(anyhow::Error::from(e).context(format!("Porterr may not read {}", dir.display()))),
            Err(e) => {
                tracing::warn!("{} is left out: {e}", dir.display());
                continue;
            }
        };
        for e in list {
            let e = e?;
            let name = e.file_name();
            if name.to_string_lossy().starts_with(['.', '@', '#']) {
                continue;
            }
            let path = e.path();
            // Links to folders are not followed, since they can go round in circles.
            if e.file_type()?.is_dir() {
                if !skip.contains(&path) {
                    todo.push(path);
                }
            } else if let (Ok(m), Some(rel)) = (std::fs::metadata(&path), path.strip_prefix(root).ok().and_then(Path::to_str)) && m.is_file() {
                out.push((rel.to_owned(), m.len()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Deletes these files, then the folders that are empty because of it.
pub fn clear(root: &Path, files: &[String]) -> Result<()> {
    for f in files {
        let path = inside(root, f)?;
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(anyhow::Error::from(e).context(format!("Porterr may not delete {}", path.display()))),
            _ => {}
        }
    }
    drop_empty(root, files);
    Ok(())
}

/// Moves files to other names and folders below `root`, all of them or none, and drops the folders that
/// are empty because of it. Nothing is ever overwritten.
pub fn shift(root: &Path, moves: &[(String, String)]) -> Result<()> {
    let hidden = |p: &str| p.split('/').any(|c| c.starts_with('.'));
    let (mut plan, mut claims, mut seen) = (vec![], vec![], std::collections::HashSet::new());
    for (from, to) in moves {
        let (src, dst) = (inside(root, from)?, inside(root, to)?);
        ensure!(!hidden(to), "{to} would be hidden.");
        ensure!(media::ext(from) == media::ext(to), "{from} would become another type of file.");
        ensure!(src.is_file(), "{} is no longer there.", src.display());
        ensure!(seen.insert(to.to_lowercase()), "Two files would both become {to}.");
        // Some disks see no difference between “dune” and “Dune”.
        ensure!(std::fs::symlink_metadata(&dst).is_err() || from.to_lowercase() == to.to_lowercase() && same_file(&src, &dst), "Something else is at {} already.", dst.display());
        claims.push(Claim::on(&dst)?);
        plan.push((src, dst));
    }
    let names = |to: bool| moves.iter().map(|(a, b)| if to { b.clone() } else { a.clone() }).collect::<Vec<_>>();
    // Audiobookshelf knows a folder again when it is the same one, and with it how far someone listened.
    if let Some((from, to)) = whole(root, moves) {
        let (src, dst) = (inside(root, &from)?, inside(root, &to)?);
        std::fs::create_dir_all(dst.parent().context("no folder")?).with_context(|| format!("Porterr may not make folders in {}", root.display()))?;
        if std::fs::rename(&src, &dst).is_ok() {
            drop_empty(root, &[from]);
            return Ok(());
        }
    }
    let mut made = 0;
    let done = plan.iter().try_for_each(|(src, dst)| {
        std::fs::create_dir_all(dst.parent().context("no folder")?).with_context(|| format!("Porterr may not make folders in {}", root.display()))?;
        std::fs::rename(src, dst).with_context(|| format!("Porterr may not move {}", src.display()))?;
        made += 1;
        Ok(())
    });
    if done.is_err() {
        for (src, dst) in plan[..made].iter().rev() {
            if let Err(e) = std::fs::rename(dst, src) {
                tracing::error!("{} could not go back to {}: {e}", dst.display(), src.display());
            }
        }
        drop_empty(root, &names(true));
    } else {
        drop_empty(root, &names(false));
    }
    done
}
/// The old and new name of a folder, when these moves are nothing but giving it another one.
fn whole(root: &Path, moves: &[(String, String)]) -> Option<(String, String)> {
    let top = |i: usize| crate::recording::common(moves.iter().map(|m| if i == 0 { m.0.as_str() } else { m.1.as_str() }));
    let (from, to) = (top(0), top(1));
    let same = !from.is_empty() && !to.is_empty() && !to.starts_with(&from) && !from.starts_with(&to) && moves.iter().all(|(a, b)| a[from.len()..] == b[to.len()..]);
    let (from, to) = (from.trim_end_matches('/'), to.trim_end_matches('/'));
    let free = same && std::fs::symlink_metadata(root.join(to)).is_err() && !std::fs::symlink_metadata(root.join(from)).ok()?.is_symlink();
    let all = free && walk(&root.join(from), &[]).ok()?.iter().all(|(f, _)| moves.iter().any(|m| m.0 == join(from, f)));
    all.then(|| (from.to_owned(), to.to_owned()))
}
/// Drops the folders these files were in, if nothing is left there.
fn drop_empty(root: &Path, files: &[String]) {
    for f in files {
        let Ok(mut dir) = inside(root, f) else { continue };
        // Fails, and stops, at the first folder that still holds something.
        while dir.pop() && dir != root && std::fs::remove_dir(&dir).is_ok() {}
    }
}

/// Covers and notes that only belong to these files: what else is in their folders, when nothing there is
/// part of something else, and files of the same name beside them. `others` are files of other titles.
pub fn company(root: &Path, files: &[String], others: &std::collections::HashSet<&str>) -> Vec<String> {
    let mine = |f: &str| files.iter().any(|x| x == f);
    let top = crate::recording::common(files.iter().map(String::as_str));
    let mut dirs: Vec<&str> = files.iter().map(|f| parent(f)).chain([top.trim_end_matches('/')]).collect();
    dirs.sort_unstable();
    dirs.dedup();
    let mut out = std::collections::BTreeSet::new();
    for d in dirs {
        let below = |f: &&str| d.is_empty() || f.strip_prefix(d).is_some_and(|r| r.starts_with('/'));
        if !d.is_empty() && !others.iter().any(|f| below(f)) {
            let left = walk(&root.join(d), &[]).unwrap_or_default();
            out.extend(left.into_iter().map(|(f, _)| join(d, &f)).filter(|f| !mine(f)));
            continue;
        }
        for f in std::fs::read_dir(root.join(d)).into_iter().flatten().flatten().filter(|f| f.file_type().is_ok_and(|t| t.is_file())) {
            let f = join(d, &f.file_name().to_string_lossy());
            let same = files.iter().any(|x| parent(x) == d && media::stem(x) == media::stem(&f));
            if same && !mine(&f) && !others.contains(f.as_str()) {
                out.insert(f);
            }
        }
    }
    out.into_iter().collect()
}

/// Covers and notes in folders that lost their last book when these files were deleted.
pub fn leftovers(root: &Path, files: &[String]) -> Vec<String> {
    let mut dirs: Vec<&str> = files.iter().map(|f| parent(f)).filter(|d| !d.is_empty()).collect();
    dirs.sort_unstable();
    dirs.dedup();
    let mut out = vec![];
    for d in dirs {
        let Ok(left) = walk(&root.join(d), &[]) else { continue };
        if media::guess_media(&left).is_none() {
            out.extend(left.into_iter().map(|(f, _)| join(d, &f)));
        }
    }
    out
}

fn copy_one(src: &Path, part: &Path, progress: &Progress) -> Result<()> {
    let mut from = std::fs::File::open(src)?;
    let size = from.metadata()?.len();
    let mut to = std::fs::File::create(part)?;
    let mut buf = vec![0; 1 << 20];
    let mut copied = 0;
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            break;
        }
        to.write_all(&buf[..n])?;
        copied += n as u64;
        progress(n as u64);
    }
    to.sync_all()?;
    ensure!(copied == size, "The download changed while it was being copied.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::works;
    fn quiet() -> Progress {
        Arc::new(|_| {})
    }
    fn go(files: &[&str], media: Media, meta: Meta, template: &str, formats: &[&str]) -> Vec<String> {
        let files: Vec<_> = files.iter().map(|f| (f.to_string(), 1)).collect();
        let w = works("t", &files, media).remove(0);
        plan(&w, &meta, media, template, &formats.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap().into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn plans() {
        let meta = Meta { title: "Dune".into(), authors: vec!["Frank Herbert".into()], ..Meta::default() };
        let abs = "{authors}/[{series}/][{number} - ]{title}/{file}.{ext}";
        assert_eq!(go(&["d/CD1/01.mp3", "d/CD2/01.mp3", "d/cover.jpg"], Media::Audiobook, meta.clone(), abs, &[]), ["Frank Herbert/Dune/CD1/01.mp3", "Frank Herbert/Dune/CD2/01.mp3", "Frank Herbert/Dune/cover.jpg"]);
        assert_eq!(go(&["d/1.mp3", "d/2.mp3"], Media::Audiobook, meta.clone(), "{title}/{title}.{ext}", &[]), ["Dune/1.mp3", "Dune/2.mp3"]);
        assert_eq!(go(&["d/dune.epub", "d/dune.mobi"], Media::Book, meta, "{series|title}/{title}.{ext}", &["epub"]), ["Dune/Dune.epub"]);
        let comic = Meta { title: "Berserk".into(), ..Meta::default() };
        let t = "{series}/{series}[ Vol.{volume:2}][ Ch.{chapter:3}].{ext}";
        assert_eq!(go(&["b/Berserk v01.cbz", "b/Berserk v41.cbz"], Media::Comic, comic, t, &[]), ["Berserk/Berserk Vol.01.cbz", "Berserk/Berserk Vol.41.cbz"]);
    }
    #[test]
    fn walks_and_clears() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        for f in ["a/b/1.epub", "a/b/2.epub", "a/keep.txt", "c/3.epub", ".x/4.epub", "@eaDir/5.epub", "other/6.epub"] {
            std::fs::create_dir_all(r.join(f).parent().unwrap()).unwrap();
            std::fs::write(r.join(f), f).unwrap();
        }
        let names: Vec<_> = walk(r, &[r.join("other")]).unwrap().into_iter().map(|f| f.0).collect();
        assert_eq!(names, ["a/b/1.epub", "a/b/2.epub", "a/keep.txt", "c/3.epub"]);
        clear(r, &["a/b/1.epub".into(), "a/b/2.epub".into(), "c/3.epub".into()]).unwrap();
        assert_eq!(leftovers(r, &["a/b/1.epub".into(), "c/3.epub".into(), "other/x.epub".into()]), Vec::<String>::new());
        std::fs::create_dir(r.join("c")).unwrap();
        std::fs::write(r.join("c/metadata.opf"), "x").unwrap();
        assert_eq!(leftovers(r, &["c/3.epub".into(), "other/x.epub".into()]), ["c/metadata.opf"]);
        std::fs::remove_dir_all(r.join("c")).unwrap();
        assert!(!r.join("a/b").exists() && r.join("a/keep.txt").exists() && !r.join("c").exists() && r.exists());
        assert!(clear(r, &["../x".into()]).is_err() && walk(&r.join("nope"), &[]).is_err());
    }
    #[test]
    fn never_overwrites_its_own_sources() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("1.cbz"), "one").unwrap();
        std::fs::write(d.path().join("2.cbz"), "two").unwrap();
        let chain = vec![("1.cbz".to_owned(), "2.cbz".to_owned()), ("2.cbz".to_owned(), "3.cbz".to_owned())];
        assert!(copy(d.path(), d.path(), &chain, true, &quiet()).is_err());
        assert_eq!(std::fs::read(d.path().join("2.cbz")).unwrap(), b"two");
        assert!(same_file(&d.path().join("1.cbz"), &d.path().join("./1.cbz")));
    }
    #[test]
    fn copies_and_protects() {
        let d = tempfile::tempdir().unwrap();
        let (dl, lib) = (d.path().join("dl"), d.path().join("lib"));
        std::fs::create_dir_all(&dl).unwrap();
        std::fs::write(dl.join("a.epub"), "hello").unwrap();
        let p = vec![("a.epub".to_owned(), "Dune/Dune.epub".to_owned())];
        assert!(copy(&dl, &lib, &p, false, &quiet()).is_err(), "a missing library is not created");
        std::fs::create_dir_all(&lib).unwrap();
        copy(&dl, &lib, &p, false, &quiet()).unwrap();
        copy(&dl, &lib, &p, false, &quiet()).unwrap();
        assert_eq!(std::fs::read(lib.join("Dune/Dune.epub")).unwrap(), b"hello");
        assert_eq!(std::fs::read_dir(lib.join("Dune")).unwrap().count(), 1, "nothing left over");
        std::fs::write(lib.join("Dune/Dune.epub"), "another").unwrap();
        assert!(copy(&dl, &lib, &p, false, &quiet()).unwrap_err().is::<Conflict>());
        assert_eq!(std::fs::read(lib.join("Dune/Dune.epub")).unwrap(), b"another");
        copy(&dl, &lib, &p, true, &quiet()).unwrap();
        assert_eq!(std::fs::read(lib.join("Dune/Dune.epub")).unwrap(), b"hello");
        assert!(copy(&dl, &lib, &vec![("../x".into(), "y".into())], false, &quiet()).is_err());
        std::fs::write(lib.join("Dune/Dune.epub"), "jello").unwrap();
        assert!(copy(&dl, &lib, &p, false, &quiet()).unwrap_err().is::<Conflict>(), "the same size is not the same file");
        assert_eq!(std::fs::read(dl.join("a.epub")).unwrap(), b"hello");
    }
}
