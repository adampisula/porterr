//! Folder layouts such as `{author}/[{series}/][{number} - ]{title}.{ext}`.
//!
//! `{a|b}` uses the first that is known, `{number:2}` pads to two digits, and a part in square
//! brackets is left out when something in it is unknown.

use anyhow::{Result, bail, ensure};
use std::collections::BTreeMap;

pub const NAMES: &[&str] = &["title", "author", "authors", "series", "number", "volume", "chapter", "year", "narrator", "language", "isbn", "asin", "file", "ext"];

pub type Vars = BTreeMap<&'static str, String>;

/// Makes text safe as one file or folder name on Linux, NAS shares and Windows.
pub fn clean(s: &str) -> String {
    let s = s.replace(": ", " - ").replace(['/', '\\', ':', '|'], "-");
    let s: String = s.chars().filter(|c| !c.is_control() && !"*?\"<>".contains(*c)).collect();
    let mut s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    while s.len() > 180 {
        s.pop();
    }
    s.trim_matches([' ', '.']).to_owned()
}

fn part(t: &mut std::iter::Peekable<std::str::Chars>, vars: &Vars, inside: bool) -> Result<(String, bool)> {
    let (mut out, mut known) = (String::new(), true);
    while let Some(c) = t.next() {
        match c {
            '[' => {
                ensure!(!inside, "Square brackets can’t be nested.");
                let (text, all) = part(t, vars, true)?;
                if all {
                    out += &text;
                }
            }
            ']' if inside => return Ok((out, known)),
            '{' => {
                let mut token = String::new();
                loop {
                    match t.next() {
                        Some('}') => break,
                        Some(c) => token.push(c),
                        None => bail!("A “{{” is never closed."),
                    }
                }
                let (names, pad) = match token.split_once(':') {
                    Some((n, p)) => (n, p.parse::<usize>().ok().filter(|p| *p < 9)),
                    None => (token.as_str(), Some(0)),
                };
                let Some(pad) = pad else { bail!("“{{{token}}}” needs a number after the colon.") };
                let mut value = None;
                for name in names.split('|') {
                    ensure!(NAMES.contains(&name), "“{{{name}}}” is not something Porterr knows. Use {}.", NAMES.join(", "));
                    value = value.or(vars.get(name).map(|v| clean(v)).filter(|v| !v.is_empty()));
                }
                match value {
                    Some(v) => {
                        let digits = v.chars().take_while(char::is_ascii_digit).count();
                        out += &"0".repeat(if digits > 0 { pad.saturating_sub(digits) } else { 0 });
                        out += &v;
                    }
                    None => known = false,
                }
            }
            ']' | '}' => bail!("There is a “{c}” without its opening bracket."),
            c => out.push(c),
        }
    }
    ensure!(!inside, "A “[” is never closed.");
    Ok((out, known))
}

/// A path relative to the library folder. It never climbs out of it.
pub fn render(template: &str, vars: &Vars) -> Result<String> {
    let (text, _) = part(&mut template.trim().chars().peekable(), vars, false)?;
    let parts: Vec<String> = text.split('/').map(clean).filter(|s| !s.is_empty()).collect();
    ensure!(!parts.is_empty(), "This layout gives an empty path.");
    Ok(parts.join("/"))
}

pub fn check(template: &str) -> Result<()> {
    ensure!(template.trim().ends_with(".{ext}"), "The layout has to end with “.{{ext}}”, so files keep their type.");
    let vars = NAMES.iter().map(|n| (*n, "x".to_owned())).collect();
    render(template, &vars).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn vars(v: &[(&'static str, &str)]) -> Vars {
        v.iter().map(|(k, v)| (*k, v.to_string())).collect()
    }

    #[test]
    fn fills_in() {
        let t = "{author}/[{series}/][{number:2} - ]{title}.{ext}";
        let full = vars(&[("author", "Frank Herbert"), ("series", "Dune"), ("number", "2"), ("title", "Dune Messiah"), ("ext", "epub")]);
        assert_eq!(render(t, &full).unwrap(), "Frank Herbert/Dune/02 - Dune Messiah.epub");
        let bare = vars(&[("title", "Solaris"), ("ext", "epub")]);
        assert_eq!(render(t, &bare).unwrap(), "Solaris.epub");
        assert_eq!(render("{series|title}/{title}.{ext}", &bare).unwrap(), "Solaris/Solaris.epub");
        assert_eq!(render("{number:2}.{ext}", &vars(&[("number", "1.5"), ("ext", "a")])).unwrap(), "01.5.a");
    }
    #[test]
    fn stays_inside() {
        let evil = vars(&[("author", "../../etc"), ("title", "a/b: c?"), ("ext", "epub")]);
        assert_eq!(render("{author}/{title}.{ext}", &evil).unwrap(), "-..-etc/a-b - c.epub");
        assert_eq!(render("/../{title}.{ext}", &evil).unwrap(), "a-b - c.epub");
        assert_eq!(clean(".."), "");
        assert!(clean(&"ż".repeat(400)).len() <= 180);
    }
    #[test]
    fn explains_mistakes() {
        for bad in ["{titel}.{ext}", "{title", "[{title}.{ext}", "{title}]", "{title}", "{number:x}.{ext}", "[[{title}]].{ext}"] {
            assert!(check(bad).is_err(), "{bad}");
        }
        check("{authors}/[{series}/][{number} - ]{title}/{file}.{ext}").unwrap();
    }
}
