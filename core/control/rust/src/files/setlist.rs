// SPDX-License-Identifier: AGPL-3.0-or-later
//! Setlists (docs/setlist-format.md): setlist.json, version 2, and the Setlist app's version 1
//! file. Ported from core/control/src/setlist.cpp function by function.

use super::info::{content_hash, info_json, read_info, valid_color, Info};
use super::item_types::ItemType;
use crate::json::{self, quote, Value};
use std::path::Path;

const MAX_DOCUMENT: usize = 1024 * 1024;
const MAX_PAGES: usize = 100;
const MAX_SLOTS: usize = 1000;
const MAX_NAME: usize = 256;
const MODES: [&str; 3] = ["list", "scroll", "grid"];

/// A slot: a Performance by ID, or a placeholder with a name only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Slot {
    pub id: String,
    pub name: String,
    pub color: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    pub name: String,
    /// None: an empty slot (null in the file).
    pub slots: Vec<Option<Slot>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setlist {
    pub info: Info,
    pub mode: String,
    pub columns: u32,
    pub rows: u32,
    pub pages: Vec<Page>,
}

impl Default for Setlist {
    fn default() -> Self {
        Setlist { info: Info::default(), mode: "list".to_owned(), columns: 4, rows: 3, pages: Vec::new() }
    }
}

fn bad(why: &str) -> String {
    format!("not a usable setlist: {why}")
}

fn parse(json: &[u8]) -> Result<Value, String> {
    if json.len() > MAX_DOCUMENT {
        return Err(bad("it is larger than 1 MiB"));
    }
    if json::preflight(json, 8).is_some() {
        return Err(bad("it is not valid JSON"));
    }
    match json::parse(json) {
        Some(d @ Value::Object(_)) => Ok(d),
        _ => Err(bad("it is not a JSON object")),
    }
}

fn text(v: Option<&Value>, what: &str) -> Result<String, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(bad(&format!("{what} is not text"))),
    }
}

fn side(v: Option<&Value>, what: &str) -> Result<u32, String> {
    let Some(Value::Number(n)) = v else { return Err(bad(&format!("{what} is not a number"))) };
    match n.as_bytes() {
        [d @ b'1'..=b'8'] => Ok(u32::from(d - b'0')),
        _ => Err(bad(&format!("{what} is not 1 to 8"))),
    }
}

/// An object with these members and no others, as every reader of Oscairn's documents refuses one it does not know.
fn only<'a>(v: Option<&'a Value>, what: &str, keys: &[&str]) -> Result<&'a Value, String> {
    let Some(o @ Value::Object(members)) = v else { return Err(bad(&format!("{what} is not an object"))) };
    if let Some((name, _)) = members.iter().find(|(name, _)| !keys.contains(&name.as_str())) {
        return Err(bad(&format!("{what} has a member it does not take: {name}")));
    }
    if let Some(key) = keys.iter().find(|k| o.member(k).is_none()) {
        return Err(bad(&format!("{what} has no {key}")));
    }
    Ok(o)
}

fn elements<'a>(v: Option<&'a Value>, what: &str) -> Result<&'a [Value], String> {
    match v {
        Some(Value::Array(items)) => Ok(items),
        _ => Err(bad(&format!("{what} is not a list"))),
    }
}

fn slot_json(s: &Option<Slot>) -> String {
    match s {
        None => "null".to_owned(),
        Some(s) => format!(r#"{{"id":{},"name":{},"color":{},"label":{}}}"#, quote(&s.id), quote(&s.name), quote(&s.color), quote(&s.label)),
    }
}

/// The document around its info block: what goes before it and after it.
fn around(s: &Setlist) -> (String, String) {
    let pages: Vec<String> =
        s.pages.iter().map(|p| format!(r#"{{"name":{},"slots":[{}]}}"#, quote(&p.name), p.slots.iter().map(slot_json).collect::<Vec<_>>().join(","))).collect();
    (
        r#"{"format":"oscairn.setlist","version":2,"info":"#.to_owned(),
        format!(r#","display":{{"mode":{},"columns":{},"rows":{}}},"pages":[{}]}}"#, quote(&s.mode), s.columns, s.rows, pages.join(",")),
    )
}

/// A setlist document, checked: version 2 and every rule of the format. `types` gives the version
/// its info block is read at (item_types::built_in has it).
pub fn read_setlist(json: &[u8], types: &[ItemType]) -> Result<Setlist, String> {
    let doc = parse(json)?;
    let d = only(Some(&doc), "the setlist", &["format", "version", "info", "display", "pages"])?;
    let info = read_info(json, "oscairn.setlist", false, types).map_err(|e| bad(&format!("its info: {e}")))?;
    let display = only(d.member("display"), "its display", &["mode", "columns", "rows"])?;
    let mode = text(display.member("mode"), "its display's mode")?;
    if !MODES.contains(&mode.as_str()) {
        return Err(bad("its display's mode is not list, scroll or grid"));
    }
    let columns = side(display.member("columns"), "its grid's columns")?;
    let rows = side(display.member("rows"), "its grid's rows")?;
    let mut s = Setlist { info, mode, columns, rows, pages: Vec::new() };
    let mut slots = 0usize;
    for p in elements(d.member("pages"), "its pages")? {
        let page = only(Some(p), "a page", &["name", "slots"])?;
        let mut out = Page { name: text(page.member("name"), "a page's name")?, slots: Vec::new() };
        if out.name.len() > MAX_NAME {
            return Err(bad("a page's name is longer than 256 bytes"));
        }
        for e in elements(page.member("slots"), "a page's slots")? {
            slots += 1;
            if slots > MAX_SLOTS {
                return Err(bad("it has more than 1000 slots"));
            }
            if *e == Value::Null {
                out.slots.push(None);
                continue;
            }
            let slot = only(Some(e), "a slot", &["id", "name", "color", "label"])?;
            let x = Slot {
                id: text(slot.member("id"), "a slot's ID")?,
                name: text(slot.member("name"), "a slot's name")?,
                color: text(slot.member("color"), "a slot's color")?,
                label: text(slot.member("label"), "a slot's label")?,
            };
            if x.id.len() > 64 {
                return Err(bad("a slot's ID is longer than 64 bytes"));
            }
            if x.name.len() > MAX_NAME || x.label.len() > MAX_NAME {
                return Err(bad("a slot's name or label is longer than 256 bytes"));
            }
            if !valid_color(&x.color) {
                return Err(bad("a slot's color is not #rrggbb or empty"));
            }
            // A placeholder: no ID, a name only, for a Performance a converter could not supply.
            if x.id.is_empty() && x.name.is_empty() {
                return Err(bad("a slot has neither an ID nor a name; an empty slot is null"));
            }
            out.slots.push(Some(x));
        }
        s.pages.push(out);
        if s.pages.len() > MAX_PAGES {
            return Err(bad("it has more than 100 pages"));
        }
    }
    if s.pages.is_empty() {
        return Err(bad("it has no pages"));
    }
    Ok(s)
}

/// The document, written with its info block, which goes where write_info and content_hash find it.
pub fn setlist_json(s: &Setlist) -> String {
    let (head, tail) = around(s);
    head + &info_json(&s.info) + &tail
}

/// Writes setlist.json into `folder`, made if needed, its info's hash made from what is written.
/// Returns the info as written.
pub fn write_setlist(folder: &Path, mut s: Setlist, types: &[ItemType]) -> Result<Info, String> {
    read_setlist(setlist_json(&s).as_bytes(), types)?; // what is written reads back
    let (head, tail) = around(&s);
    s.info.hash = content_hash(format!("{head}{tail}\n").as_bytes(), &folder.join("nodes"))?;
    super::write_atomically(&folder.join("setlist.json"), &format!("{head}{}{tail}\n", info_json(&s.info)))?;
    Ok(s.info)
}

/// The first `n` bytes of `s`, cut back to a whole character.
// The C++ cuts at the byte, which can split a character and leave text its own reader refuses.
fn prefix(s: &str, n: usize) -> String {
    let mut end = n.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or_default().to_owned()
}

/// A version 1 setlist (the Setlist app's own file before setlists were library items) as a version
/// 2 one with no ID: its entries as one page, or a page per screen of a grid.
pub fn setlist_from_version_1(json: &[u8]) -> Result<Setlist, String> {
    let d = parse(json)?;
    if text(d.member("format"), "its format")? != "oscairn.setlist" {
        return Err(bad("its format is not oscairn.setlist"));
    }
    if !matches!(d.member("version"), Some(Value::Number(n)) if n == "1") {
        return Err(bad("its version is not 1"));
    }
    let mut s = Setlist::default();
    s.info.name = prefix(&text(d.member("name"), "its name")?, MAX_NAME);
    let display = d.member("display");
    s.mode = text(display.and_then(|v| v.member("mode")), "its display's mode")?;
    if !MODES.contains(&s.mode.as_str()) {
        return Err(bad("its display's mode is not list, scroll or grid"));
    }
    s.columns = side(display.and_then(|v| v.member("columns")), "its grid's columns")?;
    s.rows = side(display.and_then(|v| v.member("rows")), "its grid's rows")?;
    let mut entries = Vec::new();
    for e in elements(d.member("entries"), "its entries")? {
        if entries.len() >= MAX_SLOTS {
            break;
        }
        let mut slot = Slot {
            id: text(e.member("id"), "an entry's ID")?,
            name: text(e.member("name"), "an entry's name")?,
            color: text(e.member("color"), "an entry's color")?,
            label: String::new(),
        };
        if slot.id.is_empty() || slot.id.len() > 64 || !valid_color(&slot.color) {
            continue; // version 1 refused these; none is lost that it read
        }
        slot.name = prefix(&slot.name, MAX_NAME);
        entries.push(slot);
    }
    // A grid showed a screen of columns × rows at a time: each screen becomes a page, so every
    // entry keeps its place (screens put together where there would be more than 100 pages).
    let per_page = if s.mode == "grid" { ((s.columns * s.rows) as usize).max(entries.len().div_ceil(MAX_PAGES)) } else { entries.len().max(1) };
    for (i, slot) in entries.into_iter().enumerate() {
        if i % per_page == 0 {
            s.pages.push(Page { name: format!("Page {}", s.pages.len() + 1), slots: Vec::new() });
        }
        if let Some(page) = s.pages.last_mut() {
            page.slots.push(Some(slot));
        }
    }
    if s.pages.is_empty() {
        s.pages.push(Page { name: "Page 1".to_owned(), slots: Vec::new() });
    }
    Ok(s)
}

/// The Performance IDs a setlist's slots name, each once, in order; placeholders and empty slots name none.
pub fn setlist_performances(s: &Setlist) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    s.pages.iter().flat_map(|p| p.slots.iter().flatten()).filter(|x| !x.id.is_empty() && seen.insert(x.id.clone())).map(|x| x.id.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_1_name_is_cut_at_a_whole_character() {
        let name = format!("{}é", "a".repeat(255));
        let doc = format!(r#"{{"format":"oscairn.setlist","version":1,"name":"{name}","display":{{"mode":"list","columns":4,"rows":3}},"entries":[]}}"#);
        let s = setlist_from_version_1(doc.as_bytes()).unwrap_or_default();
        assert_eq!(s.info.name, "a".repeat(255));
    }
}
