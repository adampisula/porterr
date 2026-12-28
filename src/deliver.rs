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
            path = join(&join(parent(&path), &layout::clean(disc)), media::file_name(&path));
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
fn parent(p: &str) -> &str {
    p.rsplit_once('/').map_or("", |(d, _)| d)
}
fn join(a: &str, b: &str) -> String {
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
    for (from, to) in plan {
        let (src, dst) = (inside(root, from)?, inside(library, to)?);
        let size = std::fs::metadata(&src).with_context(|| format!("Can’t read {}", src.display()))?.len();
        match std::fs::metadata(&dst) {
            Ok(m) if m.is_file() && m.len() == size => progress(size),
            Ok(m) if m.is_file() && replace => todo.push((src, dst)),
            Ok(m) if m.is_file() => bail!(Conflict(dst.display().to_string())),
            Ok(_) => bail!("There is a folder at {}, where a file should go.", dst.display()),
            Err(_) => todo.push((src, dst)),
        }
    }
    for (src, dst) in todo {
        let dir = dst.parent().context("no folder")?;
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
        assert_eq!(std::fs::read(dl.join("a.epub")).unwrap(), b"hello");
    }
}
