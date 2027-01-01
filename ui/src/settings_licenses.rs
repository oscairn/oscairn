// SPDX-License-Identifier: AGPL-3.0-or-later
//! Settings > About > Licenses (RFC 0035, "License compliance"): on a device image, every package on it with its
//! version, its license and the license's text, and the written offer of the source. The image's build makes the files
//! (os/scripts/device-licenses.py, from Buildroot's legal-info): `index.json` and `texts/`. Where there are none (a
//! computer, whose app has a Licenses folder), About has no such row.
//!
//! Two levels below About: the list (the offer first), and a text, read by the dial, the page keys or a finger as any list.

use crate::library::wrap;
use crate::settings_app::{choice, failed, head, said};
use crate::{InfoLine, SettingData};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

const FOLDER: &str = "/usr/share/oscairn/licenses";
/// The most of one file read: several times the largest, the notices of all the Rust crates.
const MOST: u64 = 8 << 20;
/// The characters of a line. The list is wider than the panel, which holds library::INFO_WIDTH; a line of capitals
/// shrinks to fit (seen whole at the FANTOM's 1280x720 at 1.55).
const WIDTH: usize = 42;
/// A line of the file longer than this was broken to fit a page: the next one goes on with it.
const FILLED: usize = 50;

#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    pub name: String,
    pub version: String,
    pub license: String,
    /// Each text's name in the package and its file in `texts/`.
    pub texts: Vec<(String, String)>,
}

#[derive(Debug, PartialEq)]
pub struct Index {
    pub offer: String,
    pub components: Vec<Component>,
}

fn read(path: &Path) -> Result<String, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut bytes = vec![];
    std::fs::File::open(path).and_then(|f| f.take(MOST + 1).read_to_end(&mut bytes)).map_err(|e| format!("{name}: {e}"))?;
    if bytes.len() as u64 > MOST {
        return Err(format!("{name} is too large"));
    }
    String::from_utf8(bytes).map_err(|_| format!("{name} is not text"))
}

/// The index in `dir`. One that is not whole is refused: a list with a package missing would look complete.
pub fn load(dir: &Path) -> Result<Index, String> {
    let doc: Value = serde_json::from_str(&read(&dir.join("index.json"))?).map_err(|e| format!("index.json: {e}"))?;
    let text = |v: &Value, key: &str| v[key].as_str().map(String::from).ok_or_else(|| format!("index.json: no {key}"));
    let list = |v: &Value, key: &str| v[key].as_array().cloned().ok_or_else(|| format!("index.json: no {key}"));
    let mut components = vec![];
    for c in list(&doc, "components")? {
        let mut texts = vec![];
        for t in list(&c, "texts")? {
            let file = text(&t, "text")?;
            if Path::new(&file).file_name() != Some(file.as_ref()) {
                return Err(format!("index.json: {file} is not a file's name"));
            }
            texts.push((text(&t, "name")?, file));
        }
        components.push(Component { name: text(&c, "name")?, version: text(&c, "version")?, license: text(&c, "license")?, texts });
    }
    Ok(Index { offer: text(&doc, "offer")?, components })
}

/// A text on lines of `WIDTH`: its paragraphs flow, a line that ended short of the page's edge ends here too.
pub fn lines(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut paragraph = String::new();
    let flush = |paragraph: &mut String, out: &mut Vec<String>| {
        // A word longer than a line (an address, a ruled line) is broken: nothing of a license is cut off.
        let words: Vec<String> = paragraph.split_whitespace().flat_map(|w| w.chars().collect::<Vec<_>>().chunks(WIDTH).map(|c| c.iter().collect()).collect::<Vec<String>>()).collect();
        out.extend(wrap(&words.join(" "), WIDTH));
        paragraph.clear();
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            flush(&mut paragraph, &mut out);
            if out.last().is_some_and(|l| !l.is_empty()) {
                out.push(String::new());
            }
            continue;
        }
        paragraph.push_str(line);
        paragraph.push(' ');
        if line.chars().count() <= FILLED {
            flush(&mut paragraph, &mut out);
        }
    }
    flush(&mut paragraph, &mut out);
    if out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

/// What is read, and the row of the list it was opened from.
struct Reading {
    row: usize,
    lines: Vec<String>,
}

pub struct Licenses {
    dir: PathBuf,
    offered: bool,
    index: Option<Index>,
    reading: Option<Reading>,
    error: String,
}

impl Default for Licenses {
    fn default() -> Licenses {
        Licenses::at(FOLDER.into())
    }
}

impl Licenses {
    pub fn at(dir: PathBuf) -> Licenses {
        Licenses { dir, offered: false, index: None, reading: None, error: String::new() }
    }

    /// About is shown: whether this Oscairn came with the files; the levels closed.
    pub fn look(&mut self) {
        *self = Licenses::at(std::mem::take(&mut self.dir));
        self.offered = self.dir.join("index.json").is_file();
    }

    pub fn offered(&self) -> bool {
        self.offered
    }

    pub fn opened(&self) -> bool {
        self.index.is_some()
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    /// A press: About's row opens the list, a row of the list its text. Whether a level opened.
    pub fn press(&mut self, at: usize) -> bool {
        if self.reading.is_some() {
            return false; // a line of a text
        }
        self.error.clear();
        let read = match &self.index {
            None => load(&self.dir).map(|i| {
                self.index = Some(i);
            }),
            Some(index) => self.text_of(index, at).map(|text| self.reading = Some(Reading { row: at, lines: lines(&text) })),
        };
        read.map_err(|e| self.error = e).is_ok()
    }

    /// The text of the list's row: the offer, or every text of a package after its name.
    fn text_of(&self, index: &Index, at: usize) -> Result<String, String> {
        let Some(row) = at.checked_sub(1) else { return Ok(index.offer.clone()) };
        let c = index.components.get(row).ok_or("no such package")?;
        if c.texts.is_empty() {
            return Ok(format!("{} came with no license text. Its license: {}", c.name, c.license));
        }
        let texts: Result<Vec<String>, String> = c.texts.iter().map(|(name, file)| Ok(format!("[{name}]\n\n{}", read(&self.dir.join("texts").join(file))?))).collect();
        Ok(texts?.join("\n\n"))
    }

    /// Closes a level: none when none was open, else the row to go back to in the list (none: About's own row).
    pub fn back(&mut self) -> Option<Option<usize>> {
        self.error.clear();
        match self.reading.take() {
            Some(r) => Some(Some(r.row)),
            None => self.index.take().map(|_| None),
        }
    }

    pub fn text(&self) -> Option<&[String]> {
        self.reading.as_ref().map(|r| r.lines.as_slice())
    }

    pub fn noun(&self) -> Option<&'static str> {
        self.index.as_ref().map(|_| if self.reading.is_some() { "Lines" } else { "Licenses" })
    }

    pub fn path(&self) -> Vec<String> {
        let Some(index) = &self.index else { return vec![] };
        let mut path = vec!["Licenses".to_string()];
        path.extend(self.reading.as_ref().map(|r| r.row.checked_sub(1).and_then(|i| index.components.get(i)).map_or("Source code".into(), |c| c.name.clone())));
        path
    }

    pub fn rows(&self) -> Option<Vec<SettingData>> {
        let index = self.index.as_ref()?;
        let mut rows = vec![choice("Source code", "Written offer")];
        rows.extend(index.components.iter().map(|c| choice(format!("{} {}", c.name, c.version), &c.license)));
        Some(rows)
    }

    pub fn info(&self, at: Option<usize>) -> Option<Vec<InfoLine>> {
        let index = self.index.as_ref()?;
        let mut lines = vec![];
        if !self.error.is_empty() {
            lines.push(head("Not opened"));
            lines.extend(failed(&self.error));
        }
        match self.reading.as_ref().map(|r| r.row).or(at) {
            None => {
                lines.push(head("Licenses"));
                lines.extend(said(&format!("The {} programs and libraries this device's software is made of. Press one to read its license.", index.components.len())));
            }
            Some(0) => {
                lines.push(head("Source code"));
                lines.extend(said("How to get the source code of everything here."));
            }
            Some(row) => {
                if let Some(c) = index.components.get(row - 1) {
                    lines.push(head(&c.name));
                    lines.extend(said(&format!("Version {}", c.version)));
                    lines.push(head("License"));
                    lines.extend(said(&c.license));
                }
            }
        }
        Some(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, index: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oscairn-ui-licenses-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("texts")).unwrap();
        std::fs::write(dir.join("index.json"), index).unwrap();
        dir
    }

    #[test]
    fn an_index_is_read_whole_or_refused() {
        let good = r#"{"offer":"Ask.","components":[{"name":"zlib","version":"1.3","license":"Zlib","texts":[{"name":"LICENSE","text":"a.txt"}]}]}"#;
        let index = load(&folder("good", good)).unwrap();
        assert_eq!(index, Index { offer: "Ask.".into(), components: vec![Component { name: "zlib".into(), version: "1.3".into(), license: "Zlib".into(), texts: vec![("LICENSE".into(), "a.txt".into())] }] });
        for (what, from, to) in [
            ("no offer", r#""offer":"Ask.","#, ""),
            ("no components", "components", "parts"),
            ("no license", r#""license":"Zlib","#, ""),
            ("no texts", r#""texts":[{"name":"LICENSE","text":"a.txt"}]"#, r#""texts":null"#),
            ("a path up", "a.txt", "../a.txt"),
            ("a path from the root", "a.txt", "/etc/passwd"),
            ("a folder", "a.txt", ".."),
            ("cut short", "]}]}", ""),
        ] {
            let bad = good.replace(from, to);
            assert_ne!(bad, good);
            assert!(load(&folder("bad", &bad)).is_err(), "{what}");
        }
        assert!(load(Path::new("/nonexistent-oscairn")).is_err());
    }

    #[test]
    fn a_file_past_the_limit_or_not_text_is_refused() {
        let dir = folder("limit", "{}");
        std::fs::write(dir.join("big"), vec![b'a'; MOST as usize + 1]).unwrap();
        std::fs::write(dir.join("most"), vec![b'a'; MOST as usize]).unwrap();
        std::fs::write(dir.join("binary"), [0xff, 0xfe]).unwrap();
        assert_eq!(read(&dir.join("big")), Err("big is too large".into()));
        assert!(read(&dir.join("most")).is_ok());
        assert_eq!(read(&dir.join("binary")), Err("binary is not text".into()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_text_flows_and_loses_nothing() {
        let address = "https://example.org/".to_string() + &"a".repeat(80);
        let text = format!("MIT License\n\nCopyright (c) A\nCopyright (c) B\n\n\nPermission is hereby granted, free of charge, to any person\nobtaining a copy\n{address}\n");
        let out = lines(&text);
        assert_eq!(out[..5], ["MIT License", "", "Copyright (c) A", "Copyright (c) B", ""], "short lines stay, blank ones are one");
        assert_eq!(out[5..7], ["Permission is hereby granted, free of", "charge, to any person obtaining a copy"], "a filled line goes on with the next");
        assert!(out.iter().all(|l| l.chars().count() <= WIDTH), "{out:?}");
        let bare = |s: &str| s.split_whitespace().collect::<String>();
        assert_eq!(bare(&out.concat()), bare(&text), "every character is there");
        assert!(lines(" \n\n").is_empty());
    }

    #[test]
    fn licenses_screen_lists_written_offer_and_every_manifest_package() {
        let offer = include_str!("../../os/legal/written-offer.txt").replace("@VERSION@", "0.1.0");
        let index = serde_json::json!({
            "offer": offer,
            "components": [
                {"name": "busybox", "version": "1.38.0", "license": "GPL-2.0", "texts": [
                    {"name": "LICENSE", "text": "gpl.txt"},
                    {"name": "arch/LICENSE", "text": "bzip2.txt"},
                ]},
                {"name": "oscairn", "version": "local", "license": "AGPL-3.0-or-later", "texts": [
                    {"name": "LICENSE", "text": "agpl.txt"},
                ]},
                {"name": "xfont", "version": "1.0", "license": "Public Domain", "texts": []},
            ]
        });
        let dir = folder("screen", &index.to_string());
        std::fs::write(dir.join("texts/gpl.txt"), "GNU General Public License v2\n").unwrap();
        std::fs::write(dir.join("texts/bzip2.txt"), "bzip2 license text\n").unwrap();
        std::fs::write(dir.join("texts/agpl.txt"), "GNU Affero General Public License v3\n").unwrap();

        let mut screen = Licenses::at(dir.clone());
        screen.look();
        assert!(screen.offered());
        assert!(!screen.opened());
        assert!(screen.rows().is_none());

        // Open Licenses list from About.
        assert!(screen.press(0));
        assert!(screen.opened());
        assert_eq!(screen.noun(), Some("Licenses"));
        assert_eq!(screen.path(), vec!["Licenses"]);
        let rows = screen.rows().unwrap();
        let names: Vec<String> = rows.iter().map(|r| r.label.to_string()).collect();
        let values: Vec<String> = rows.iter().map(|r| r.value.to_string()).collect();
        assert_eq!(names, vec!["Source code", "busybox 1.38.0", "oscairn local", "xfont 1.0"]);
        assert_eq!(values, vec!["Written offer ›", "GPL-2.0 ›", "AGPL-3.0-or-later ›", "Public Domain ›"]);

        // Row 0 opens the written offer text.
        assert!(screen.press(0));
        assert_eq!(screen.noun(), Some("Lines"));
        assert_eq!(screen.path(), vec!["Licenses", "Source code"]);
        let offer_rendered = screen.text().unwrap().join(" ");
        assert!(offer_rendered.contains("Oscairn 0.1.0"), "{offer_rendered}");
        assert!(offer_rendered.contains("three years"), "{offer_rendered}");
        assert_eq!(screen.back(), Some(Some(0)));

        // Package with multiple license files shows all of them.
        assert!(screen.press(1));
        assert_eq!(screen.path(), vec!["Licenses", "busybox"]);
        let busybox_rendered = screen.text().unwrap().join("\n");
        assert!(busybox_rendered.contains("[LICENSE]") && busybox_rendered.contains("GNU General Public License v2"));
        assert!(busybox_rendered.contains("[arch/LICENSE]") && busybox_rendered.contains("bzip2 license text"));
        assert_eq!(screen.back(), Some(Some(1)));

        // Package with no license file still opens with its license stated.
        assert!(screen.press(3));
        assert_eq!(screen.path(), vec!["Licenses", "xfont"]);
        let xfont_rendered = screen.text().unwrap().join(" ");
        assert!(xfont_rendered.contains("xfont") && xfont_rendered.contains("Public Domain"), "{xfont_rendered}");
        assert_eq!(screen.back(), Some(Some(3)));

        // Back from list closes Licenses and returns to About.
        assert_eq!(screen.back(), Some(None));
        assert!(!screen.opened());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn licenses_screen_hidden_without_index() {
        let dir = std::env::temp_dir().join(format!("oscairn-ui-licenses-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut screen = Licenses::at(dir);
        screen.look();
        assert!(!screen.offered());
        assert!(!screen.opened());
    }
}
