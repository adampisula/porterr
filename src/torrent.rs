//! Reads just enough of .torrent files and magnet links to know their hashes, names and files.

use anyhow::{Context, Result, bail, ensure};
use sha1::{Digest, Sha1};
use sha2::Sha256;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Torrent {
    /// Hex, lower case. A torrent has a v1 hash, a v2 hash, or both.
    pub v1: Option<String>,
    pub v2: Option<String>,
    pub name: String,
    /// Paths relative to the download folder, with sizes. Empty for magnet links.
    pub files: Vec<(String, u64)>,
}

impl Torrent {
    /// qBittorrent names v2 torrents by the first 40 digits of their hash.
    pub fn hashes(&self) -> Vec<String> {
        self.v1.iter().cloned().chain(self.v2.iter().flat_map(|h| [h.clone(), h[..40].to_owned()])).collect()
    }
}

enum Val<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<Val<'a>>),
    /// Keys, values, and the raw bytes of each value.
    Dict(Vec<(&'a [u8], Val<'a>, &'a [u8])>),
}

impl<'a> Val<'a> {
    fn get(&self, key: &str) -> Option<&Val<'a>> {
        match self {
            Val::Dict(d) => d.iter().find(|(k, ..)| *k == key.as_bytes()).map(|(_, v, _)| v),
            _ => None,
        }
    }
    fn text(&self) -> Option<String> {
        if let Val::Bytes(b) = self { Some(String::from_utf8_lossy(b).into_owned()) } else { None }
    }
    fn size(&self) -> Option<u64> {
        if let Val::Int(n) = self { u64::try_from(*n).ok() } else { None }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn until(&mut self, end: u8) -> Result<&'a str> {
        let rest = &self.b[self.at..];
        let n = rest.iter().take(24).position(|c| *c == end).context("damaged")?;
        self.at += n + 1;
        Ok(std::str::from_utf8(&rest[..n])?)
    }
    fn bytes(&mut self) -> Result<&'a [u8]> {
        let n: usize = self.until(b':')?.parse()?;
        let end = self.at.checked_add(n).filter(|e| *e <= self.b.len()).context("cut off")?;
        let out = &self.b[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn val(&mut self, depth: u8) -> Result<Val<'a>> {
        ensure!(depth < 64, "nested too deeply");
        match *self.b.get(self.at).context("cut off")? {
            b'i' => {
                self.at += 1;
                Ok(Val::Int(self.until(b'e')?.parse()?))
            }
            b'l' => {
                self.at += 1;
                let mut out = vec![];
                while *self.b.get(self.at).context("cut off")? != b'e' {
                    out.push(self.val(depth + 1)?);
                }
                self.at += 1;
                Ok(Val::List(out))
            }
            b'd' => {
                self.at += 1;
                let mut out = vec![];
                while *self.b.get(self.at).context("cut off")? != b'e' {
                    let key = self.bytes()?;
                    let from = self.at;
                    let v = self.val(depth + 1)?;
                    out.push((key, v, &self.b[from..self.at]));
                }
                self.at += 1;
                Ok(Val::Dict(out))
            }
            b'0'..=b'9' => Ok(Val::Bytes(self.bytes()?)),
            _ => bail!("damaged"),
        }
    }
}

fn tree(v: &Val, path: &str, out: &mut Vec<(String, u64)>) {
    let Val::Dict(d) = v else { return };
    for (k, v, _) in d {
        if k.is_empty() {
            out.push((path.to_owned(), v.get("length").and_then(Val::size).unwrap_or(0)));
        } else {
            tree(v, &format!("{path}/{}", String::from_utf8_lossy(k)), out);
        }
    }
}

pub fn read(b: &[u8]) -> Result<Torrent> {
    parse(b).context("This is not a torrent file, or it is damaged")
}

fn parse(b: &[u8]) -> Result<Torrent> {
    let root = Reader { b, at: 0 }.val(0)?;
    let Val::Dict(top) = &root else { bail!("no dictionary") };
    let (_, info, raw) = top.iter().find(|(k, ..)| *k == b"info").context("no info")?;
    let name = info.get("name.utf-8").or(info.get("name")).and_then(Val::text).context("no name")?;
    let v2 = matches!(info.get("meta version"), Some(Val::Int(2)));
    let v1 = info.get("pieces").is_some();
    ensure!(v1 || v2, "no pieces");
    let mut files = vec![];
    if let Some(Val::List(list)) = info.get("files") {
        for f in list {
            let Some(Val::List(parts)) = f.get("path.utf-8").or(f.get("path")) else { continue };
            let padding = f.get("attr").and_then(Val::text).is_some_and(|a| a.contains('p'));
            if !padding {
                let path: Vec<_> = parts.iter().filter_map(Val::text).collect();
                files.push((format!("{name}/{}", path.join("/")), f.get("length").and_then(Val::size).unwrap_or(0)));
            }
        }
    } else if let Some(n) = info.get("length").and_then(Val::size) {
        files.push((name.clone(), n));
    } else if let Some(t) = info.get("file tree") {
        tree(t, "", &mut files);
        let single = files.len() == 1 && files[0].0 == format!("/{name}");
        for f in &mut files {
            f.0 = if single { name.clone() } else { format!("{name}{}", f.0) };
        }
    }
    Ok(Torrent { v1: v1.then(|| crate::hex(&Sha1::digest(raw))), v2: v2.then(|| crate::hex(&Sha256::digest(raw))), name, files })
}

fn base32(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (vec![], 0u32, 0);
    for c in s.bytes() {
        let v = match c.to_ascii_uppercase() {
            c @ b'A'..=b'Z' => c - b'A',
            c @ b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        acc = (acc << 5) | v as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub fn magnet(link: &str) -> Result<Torrent> {
    let link = link.trim();
    ensure!(link.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("magnet:?")), "This isn’t a magnet link. It should start with “magnet:?”.");
    let url = reqwest::Url::parse(link).context("This magnet link can’t be read")?;
    let mut t = Torrent::default();
    let hex = |s: &str, n| (s.len() == n && s.bytes().all(|c| c.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase());
    for (k, v) in url.query_pairs() {
        if k == "dn" {
            t.name = v.into_owned();
        } else if k == "xt" || k.starts_with("xt.") {
            if let Some(h) = v.strip_prefix("urn:btih:") {
                t.v1 = hex(h, 40).or_else(|| base32(h).filter(|b| b.len() == 20).map(|b| crate::hex(&b)));
            } else if let Some(h) = v.strip_prefix("urn:btmh:1220") {
                t.v2 = hex(h, 64);
            }
        }
    }
    ensure!(t.v1.is_some() || t.v2.is_some(), "This magnet link has no torrent hash in it.");
    if t.name.is_empty() {
        t.name = t.hashes()[0].clone();
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_torrent() {
        let info = "d5:filesld6:lengthi5e4:pathl3:CD16:01.mp3eed4:attr1:p6:lengthi3e4:pathl4:.pad1:3eee4:name4:Dune12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae";
        let t = read(format!("d8:announce3:foo4:info{info}e").as_bytes()).unwrap();
        assert_eq!(t.files, [("Dune/CD1/01.mp3".to_owned(), 5)]);
        assert_eq!(t.v1.unwrap(), crate::hex(&Sha1::digest(info)));
        assert_eq!(t.v2, None);
    }
    #[test]
    fn refuses_damage() {
        for bad in ["", "d", "hello", "d4:infod4:name4:Dunee", "99999999999999999999:a", "d4:info99999999:aee", "i5e"] {
            assert!(read(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(read("l".repeat(100_000).as_bytes()).is_err());
    }
    #[test]
    fn reads_magnets() {
        let t = magnet("magnet:?xt=urn:btih:C12FE1C06BBA254A9DC9F519B335AA7C1367A88A&dn=Dune+%5BEPUB%5D").unwrap();
        assert_eq!((t.v1.as_deref(), t.name.as_str()), (Some("c12fe1c06bba254a9dc9f519b335aa7c1367a88a"), "Dune [EPUB]"));
        let b32 = magnet("magnet:?xt=urn:btih:YEX6DQDLXISUVHOJ6UM3GNNKPQJWPKEK").unwrap();
        assert_eq!(b32.v1, t.v1);
        assert!(magnet("http://example.com").is_err());
        assert!(magnet("magnet:?dn=Dune").is_err());
    }
}
