//! Covers of what the libraries hold, as the apps have them or out of the files themselves. Porterr
//! keeps a small copy of each, so that a page of them loads at once and no app is asked again for it.

use crate::media::{self, Media, Work};
use anyhow::{Result, ensure};
use image::{ImageReader, Limits};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use std::path::Path;

/// Larger ones are left alone.
const LIMIT: u64 = 40 << 20;
/// Twice the size it is shown at, and a bit.
const SIZE: (u32, u32) = (400, 600);
const PICTURES: &[&str] = &["jpg", "jpeg", "png", "webp", "gif"];

/// Where the cover of something may be, the likeliest place first. An address in the app starts with a
/// slash, all else is a file of the library.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Places {
    pub at: Vec<String>,
    /// Changes when the cover may have changed. Empty when only asking tells.
    pub tag: String,
}

/// What came of looking for a cover.
pub enum Found {
    Same,
    None,
    /// The picture, and the app's own mark for this version of it.
    New(Vec<u8>, String),
}

fn picture(path: &str) -> bool {
    PICTURES.contains(&media::ext(path).as_str())
}

/// Files of a work that may be its cover or have it inside.
pub fn places(root: &Path, work: &Work, media: Media) -> Places {
    let mut at: Vec<String> = vec![];
    let is = |ends: &[&str]| work.files.iter().map(|f| &f.path).filter(|f| ends.contains(&media::ext(f).as_str())).cloned().collect::<Vec<_>>();
    match media {
        Media::Audiobook => {
            at = is(PICTURES);
            at.sort_by_key(|f| !["cover", "folder", "front"].iter().any(|w| media::stem(f).to_lowercase().contains(w)));
            at.truncate(1);
            at.extend(work.files.iter().map(|f| &f.path).find(|f| media::is_audio(f)).cloned());
        }
        Media::Book => {
            at.extend(is(&["epub", "kepub"]).into_iter().next());
            // “Dune.jpg” beside “Dune.pdf”. A “cover.jpg” may belong to any book in the folder.
            if let Some(f) = work.files.first() {
                let name = &f.path[..f.path.len() - media::ext(&f.path).len()];
                at.extend(PICTURES.iter().map(|e| format!("{name}{e}")).find(|p| root.join(p).is_file()));
            }
        }
        // The first volume stands for the series.
        Media::Comic => {
            let number = |s: String| s.parse::<f64>().unwrap_or(0.0);
            let order = |f: &String| {
                let c = media::comic(media::stem(f));
                (number(c.volume), number(c.chapter))
            };
            at.extend(is(&["cbz", "epub"]).into_iter().min_by(|a, b| order(a).partial_cmp(&order(b)).unwrap_or(std::cmp::Ordering::Equal)));
        }
    }
    let mut mark = Sha256::new();
    for f in &at {
        let m = std::fs::metadata(root.join(f)).ok();
        let changed = m.as_ref().and_then(|m| m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis());
        mark.update(format!("{f}\n{}\n{changed}\n", m.map_or(0, |m| m.len())));
    }
    Places { tag: if at.is_empty() { String::new() } else { crate::hex(&mark.finalize()[..12]) }, at }
}

/// The cover that a file is or has inside.
pub fn from_file(path: &Path) -> Option<Vec<u8>> {
    let name = path.to_str()?;
    match media::ext(name).as_str() {
        _ if picture(name) => {
            let mut out = vec![];
            std::fs::File::open(path).ok()?.take(LIMIT).read_to_end(&mut out).ok()?;
            Some(out)
        }
        "epub" | "kepub" => from_epub(path),
        "cbz" => {
            let first = media::zip_names(path)?.into_iter().filter(|n| picture(n) && !n.starts_with("__MACOSX") && !media::file_name(n).starts_with('.')).min_by_key(|n| media::in_order(n))?;
            media::from_zip(path, LIMIT, |n| n == first)
        }
        _ => {
            use lofty::prelude::*;
            let file = lofty::read_from_path(path).ok()?;
            let all: Vec<_> = file.tags().iter().flat_map(|t| t.pictures()).collect();
            let front = all.iter().find(|p| p.pic_type() == lofty::picture::PictureType::CoverFront).or(all.first())?;
            Some(front.data().to_vec())
        }
    }
}

fn from_epub(path: &Path) -> Option<Vec<u8>> {
    let (at, text) = media::package(path)?;
    let doc = media::parse_xml(&text)?;
    let all = |tag: &'static str| doc.descendants().filter(move |n| n.is_element() && n.tag_name().name() == tag);
    let items: Vec<_> = all("item").filter(|i| i.attribute("media-type").is_some_and(|t| t.starts_with("image/"))).collect();
    let named = all("meta").find(|m| m.attribute("name") == Some("cover")).and_then(|m| m.attribute("content"));
    let has = |i: &roxmltree::Node, word: &str| [i.attribute("id"), i.attribute("href")].into_iter().flatten().any(|v| v.to_lowercase().contains(word));
    let item = items.iter().find(|i| i.attribute("properties").is_some_and(|p| p.split_whitespace().any(|p| p == "cover-image")))
        .or_else(|| items.iter().find(|i| named.is_some() && (i.attribute("id") == named || i.attribute("href") == named)))
        .or_else(|| items.iter().find(|i| has(i, "cover")))?;
    // Beside the description, unless it says otherwise.
    let mut parts: Vec<&str> = at.split('/').collect();
    parts.pop();
    let href = unescape(item.attribute("href")?);
    for p in href.split('/') {
        match p {
            "." | "" => {}
            ".." => _ = parts.pop(),
            p => parts.push(p),
        }
    }
    let name = parts.join("/");
    media::from_zip(path, LIMIT, |n| n == name)
}

/// “My%20Cover.jpg”
fn unescape(s: &str) -> String {
    let mut out = vec![];
    let mut b = s.as_bytes();
    while let [c, rest @ ..] = b {
        b = rest;
        match rest {
            [h, l, after @ ..] if *c == b'%' && h.is_ascii_hexdigit() && l.is_ascii_hexdigit() => {
                out.push((char::from(*h).to_digit(16).unwrap_or(0) * 16 + char::from(*l).to_digit(16).unwrap_or(0)) as u8);
                b = after;
            }
            _ => out.push(*c),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A small JPEG of any picture. This also means that nothing else can pass for one.
pub fn small(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut r = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(20_000), Some(20_000), Some(512 << 20));
    r.limits(limits);
    let mut i = r.decode()?;
    ensure!(i.width() > 1 && i.height() > 1, "It is empty");
    if i.width() > SIZE.0 || i.height() > SIZE.1 {
        i = i.thumbnail(SIZE.0, SIZE.1);
    }
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 84).encode_image(&i.to_rgb8())?;
    Ok(out)
}

/// The name it is kept under.
pub fn name(small: &[u8]) -> String {
    crate::hex(&Sha256::digest(small)[..12])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::WorkFile;
    use std::io::Write;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![];
        image::RgbaImage::from_pixel(w, h, image::Rgba([200, 60, 20, 255])).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }
    fn zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (n, b) in files {
            z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap();
    }
    fn size(b: &[u8]) -> (u32, u32) {
        let i = image::load_from_memory(b).unwrap();
        (i.width(), i.height())
    }

    #[test]
    fn makes_small_ones() {
        assert_eq!(size(&small(&png(1600, 2400)).unwrap()), (400, 600));
        assert_eq!(size(&small(&png(90, 120)).unwrap()), (90, 120));
        assert!(small(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err() && small(b"").is_err());
    }
    #[test]
    fn finds_covers_in_files() {
        let d = tempfile::tempdir().unwrap();
        let p = |n: &str| d.path().join(n);
        let container: &[u8] = br#"<container><rootfiles><rootfile full-path="OPS/x/book.opf"/></rootfiles></container>"#;
        let book = |n: &str, opf: &str, at: &str| zip(&p(n), &[("META-INF/container.xml", container), ("OPS/x/book.opf", opf.as_bytes()), (at, &png(20, 30))]);
        book("three.epub", r#"<package><manifest><item id="a" href="a.png" media-type="image/png"/><item id="b" href="../My%20Art.png" media-type="image/png" properties="cover-image"/></manifest></package>"#, "OPS/My Art.png");
        book("two.epub", r#"<package><metadata><meta name="cover" content="pic"/></metadata><manifest><item id="pic" href="img/1.png" media-type="image/png"/></manifest></package>"#, "OPS/x/img/1.png");
        book("none.epub", r#"<package><manifest><item id="cover" href="cover.xhtml" media-type="application/xhtml+xml"/></manifest></package>"#, "OPS/x/y.png");
        assert_eq!(size(&from_file(&p("three.epub")).unwrap()), (20, 30));
        assert_eq!(size(&from_file(&p("two.epub")).unwrap()), (20, 30));
        assert!(from_file(&p("none.epub")).is_none());
        zip(&p("c.cbz"), &[("10.png", &png(5, 5)), ("__MACOSX/1.png", b"x"), ("2.png", &png(7, 9)), ("ComicInfo.xml", b"<x/>")]);
        assert_eq!(size(&from_file(&p("c.cbz")).unwrap()), (7, 9));
        assert!(from_file(&p("missing.m4b")).is_none());
    }
    #[test]
    fn knows_where_to_look() {
        let d = tempfile::tempdir().unwrap();
        let go = |files: &[&str], m| places(d.path(), &Work { name: "x".into(), files: files.iter().map(|f| WorkFile { path: f.to_string(), size: 1 }).collect() }, m);
        assert_eq!(go(&["d/01.mp3", "d/02.mp3", "d/back.jpg", "d/cover.jpg"], Media::Audiobook).at, ["d/cover.jpg", "d/01.mp3"]);
        assert_eq!(go(&["s/Vol.10.cbz", "s/Vol.2.cbz"], Media::Comic).at, ["s/Vol.2.cbz"]);
        std::fs::write(d.path().join("Dune.jpg"), "a").unwrap();
        let before = go(&["Dune.pdf"], Media::Book);
        assert_eq!(before.at, ["Dune.jpg"]);
        std::fs::write(d.path().join("Dune.jpg"), "other").unwrap();
        assert_ne!(go(&["Dune.pdf"], Media::Book).tag, before.tag);
        assert_eq!(go(&["Emma.pdf"], Media::Book), Places::default());
    }
}
