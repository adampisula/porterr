//! Writes title, authors and series into an e-book. Kavita, Stump and most readers show what the
//! file says about itself, whatever it is called.

use crate::media::{self, Meta, parse_xml, plain};
use anyhow::{Context, Result, ensure};
use roxmltree::Node;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::Path;

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Changes the package document. Everything it doesn't know stays as it is, letter by letter.
fn edit(opf: &str, new: &Meta, old: &Meta) -> Result<String> {
    let doc = parse_xml(opf).context("Its description can’t be read")?;
    let all: Vec<Node> = doc.descendants().filter(Node::is_element).collect();
    let is = |n: &Node, name: &str| n.tag_name().name() == name;
    let holder = all.iter().find(|n| is(n, "metadata")).context("It has no description")?;
    let title = all.iter().find(|n| is(n, "title")).context("It has no title to change")?;
    let start = &opf[title.range()];
    let name = start[1..].split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("dc:title");
    let prefix = name.strip_suffix("title").unwrap_or("dc:");
    let mut cuts: Vec<(Range<usize>, String)> = vec![];
    if new.title != old.title {
        let text = escape(&new.title);
        match (title.first_child(), title.last_child()) {
            (Some(a), Some(b)) => cuts.push((a.range().start..b.range().end, text)),
            _ => cuts.push((title.range(), format!("<{name}>{text}</{name}>"))),
        }
    }
    let mut add = String::new();
    let mut gone = vec![];
    // As the file writes them: Porterr itself reads “Herbert, Frank” the right way around, the apps don't.
    let creators: Vec<_> = all.iter().filter(|n| is(n, "creator") && n.attributes().find(|a| a.name() == "role").is_none_or(|r| r.value() == "aut")).collect();
    let written: Vec<_> = creators.iter().map(|n| n.text().unwrap_or_default().trim()).collect();
    if !new.authors.is_empty() && new.authors != written {
        for n in creators {
            gone.extend(n.attribute("id"));
            cuts.push((n.range(), String::new()));
        }
        new.authors.iter().for_each(|a| add += &format!("<{prefix}creator>{}</{prefix}creator>", escape(a)));
    }
    if !new.series.is_empty() && (&new.series, &new.number) != (&old.series, &old.number) {
        for n in all.iter().filter(|n| is(n, "meta")) {
            if n.attribute("property") == Some("belongs-to-collection") {
                gone.extend(n.attribute("id"));
            }
            if n.attribute("property") == Some("belongs-to-collection") || matches!(n.attribute("name"), Some("calibre:series" | "calibre:series_index")) {
                cuts.push((n.range(), String::new()));
            }
        }
        // Without its own namespace a plain <meta> has to carry the one of the document.
        let meta = opf[holder.range()][1..].split(|c: char| c.is_whitespace() || c == '>').next().and_then(|n| n.strip_suffix("metadata")).unwrap_or_default();
        add += &format!("<{meta}meta name=\"calibre:series\" content=\"{}\"/>", escape(&new.series));
        if !new.number.is_empty() {
            add += &format!("<{meta}meta name=\"calibre:series_index\" content=\"{}\"/>", escape(&new.number));
        }
    }
    // Notes about something that is no longer there
    for n in all.iter().filter(|n| is(n, "meta") && n.attribute("refines").is_some_and(|r| gone.contains(&r.trim_start_matches('#')))) {
        if !cuts.iter().any(|(r, _)| *r == n.range()) {
            cuts.push((n.range(), String::new()));
        }
    }
    let end = title.range().end;
    if !add.is_empty() {
        cuts.push((end..end, add));
    }
    cuts.sort_by_key(|(r, _)| std::cmp::Reverse((r.start, r.end)));
    let mut out = opf.to_owned();
    cuts.into_iter().for_each(|(r, s)| out.replace_range(r, &s));
    Ok(out)
}

/// Writes a changed copy of an e-book and checks it. Returns whether there was anything to change.
pub fn write(from: &Path, to: &Path, meta: &Meta) -> Result<bool> {
    let old = media::epub(from).context("Porterr can’t read this EPUB")?;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(from)?)?;
    let text = |zip: &mut zip::ZipArchive<std::fs::File>, name: &str| -> Result<String> {
        let mut s = String::new();
        zip.by_name(name)?.take(8 << 20).read_to_string(&mut s).context("Its description isn’t plain text")?;
        Ok(s)
    };
    let container = text(&mut zip, "META-INF/container.xml")?;
    let opf = parse_xml(container.trim_start_matches('\u{feff}')).and_then(|d| d.descendants().find(|n| n.tag_name().name() == "rootfile").and_then(|n| n.attribute("full-path")).map(str::to_owned)).context("It doesn’t say where its description is")?;
    let before = text(&mut zip, &opf)?;
    let after = edit(before.trim_start_matches('\u{feff}'), meta, &old)?;
    if after == before.trim_start_matches('\u{feff}') {
        return Ok(false);
    }
    let mut out = zip::ZipWriter::new(std::fs::File::create(to)?);
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i)?;
        if f.name()? == opf {
            out.start_file(&*opf, zip::write::SimpleFileOptions::default())?;
            out.write_all(after.as_bytes())?;
        } else {
            out.raw_copy_file(f)?;
        }
    }
    out.finish()?.sync_all()?;
    // It has to open again, say what it was told to say, and hold everything it held.
    let now = media::epub(to).context("The changed copy can’t be read")?;
    ensure!(plain(&now.title) == plain(&meta.title), "The changed copy has another title");
    ensure!(meta.series.is_empty() || now.series == meta.series, "The changed copy has another series");
    ensure!(meta.authors.is_empty() || now.authors.len() >= meta.authors.len(), "The changed copy has other authors");
    let copy = zip::ZipArchive::new(std::fs::File::open(to)?)?;
    ensure!(copy.len() == zip.len(), "The changed copy is not complete");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(path: &Path, opf: &str) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        z.start_file("mimetype", stored).unwrap();
        z.write_all(b"application/epub+zip").unwrap();
        z.start_file("META-INF/container.xml", stored).unwrap();
        z.write_all(b"<container><rootfiles><rootfile full-path=\"OEBPS/p.opf\"/></rootfiles></container>").unwrap();
        z.start_file("OEBPS/p.opf", stored).unwrap();
        z.write_all(opf.as_bytes()).unwrap();
        z.start_file("OEBPS/1.xhtml", stored).unwrap();
        z.write_all(b"<p>Hello</p>").unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn writes_details() {
        let d = tempfile::tempdir().unwrap();
        let (a, b, c) = (d.path().join("a.epub"), d.path().join("b.epub"), d.path().join("c.epub"));
        book(&a, r##"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><metadata>
<dc:title id="t">dune_2 &amp; more</dc:title><dc:creator id="c1" opf:role="aut" opf:file-as="Herbert, F">HERBERT</dc:creator><dc:creator opf:role="trl">Ann Other</dc:creator><meta refines="#c1" property="file-as">x</meta>
<meta property="belongs-to-collection" id="s">Old</meta><meta refines="#s" property="group-position">9</meta><dc:language>en</dc:language><!-- keep --></metadata><manifest/></package>"##);
        let meta = Meta { title: "Dune Messiah <2>".into(), authors: vec!["Frank Herbert".into(), "B & C".into()], series: "Dune".into(), number: "2".into(), ..Meta::default() };
        assert!(write(&a, &b, &meta).unwrap());
        let now = media::epub(&b).unwrap();
        assert_eq!((now.title.as_str(), now.series.as_str(), now.number.as_str(), now.language.as_str()), ("Dune Messiah <2>", "Dune", "2", "en"));
        assert!(now.authors.contains(&"Frank Herbert".to_owned()));
        let mut z = zip::ZipArchive::new(std::fs::File::open(&b).unwrap()).unwrap();
        assert_eq!(z.by_index(0).unwrap().name().unwrap(), "mimetype");
        assert_eq!(z.by_index(0).unwrap().compression(), zip::CompressionMethod::Stored);
        let mut opf = String::new();
        z.by_name("OEBPS/p.opf").unwrap().read_to_string(&mut opf).unwrap();
        assert!(opf.contains("Ann Other") && opf.contains("<!-- keep -->") && opf.contains("id=\"t\"") && !opf.contains("Old") && !opf.contains("#s") && !opf.contains("#c1") && !opf.contains("HERBERT"), "{opf}");
        assert!(!write(&b, &c, &meta).unwrap(), "nothing left to change");
        // Porterr reads “Herbert, Frank” as “Frank Herbert”, but an app would show what is there.
        book(&a, "<package xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><metadata><dc:title>Dune</dc:title><dc:creator>Herbert, Frank</dc:creator></metadata></package>");
        assert!(write(&a, &c, &Meta { title: "Dune".into(), authors: vec!["Frank Herbert".into()], ..Meta::default() }).unwrap());
        std::fs::write(&a, "not a zip").unwrap();
        assert!(write(&a, &c, &Meta::default()).is_err());
    }
}
