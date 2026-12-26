// SPDX-License-Identifier: AGPL-3.0-or-later
//! An item document's info block (RFC 0021): read, written in place, and the content hash over
//! the rest of the document and its nodes folder. Ported from core/control/src/library.cpp's
//! readInfo, infoJson, infoSpan, writeInfo, contentHash and validColor, function by function.

use super::item_types::ItemType;
use crate::json::{self, quote, Value};
use std::path::{Path, PathBuf};

pub const MAX_FILE: u64 = 4 * 1024 * 1024;
const MAX_TAGS: usize = 32;
const MAX_TAG: usize = 64;

/// Where an item came from when it is a copy of a locked library's: that library, the item and its hash.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Origin {
    pub library: String,
    pub item: String,
    pub hash: String,
}

/// The info block, as Control::PerformanceInfo holds it from a file (not `unsaved`, which no file has).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Info {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub color: String,
    pub revision: String,
    pub parent: String,
    pub hash: String,
    /// The document's own version (RFC 0052).
    pub version: u32,
    pub origin: Origin,
    /// Its "fits" (RFC 0052, models for some modes) as canonical JSON (`{"mode":[2,3]}`); empty when it has none.
    pub fits: String,
}

/// RFC 0052's fits field and filter field: 1 to 32 bytes of lowercase letters, digits and '-'.
pub fn fits_field(f: &str) -> bool {
    !f.is_empty() && f.len() <= 32 && f.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn fits_value(v: &Value) -> Result<i64, String> {
    let Value::Number(n) = v else { return Err("invalid fits".to_owned()) };
    n.parse::<i64>().map_err(|_| "invalid fits".to_owned()) // a whole number, no fraction or exponent
}

/// An info block's "fits" (library.cpp's fitsOf): an object of at most 32 fields, each a whole number or a list of 1 to
/// 64; canonical JSON, fields by name and each one's values sorted once, or empty when absent.
fn fits_of(info: &Value) -> Result<String, String> {
    let Some(f) = info.member("fits") else { return Ok(String::new()) };
    let Value::Object(members) = f else { return Err("invalid fits".to_owned()) };
    let mut fields: std::collections::BTreeMap<&str, std::collections::BTreeSet<i64>> = std::collections::BTreeMap::new();
    for (count, (key, value)) in members.iter().enumerate() {
        if count >= 32 || !fits_field(key) || fields.contains_key(key.as_str()) {
            return Err("invalid fits".to_owned());
        }
        let values = fields.entry(key).or_default();
        if let Value::Array(list) = value {
            if list.is_empty() || list.len() > 64 {
                return Err("invalid fits".to_owned());
            }
            for e in list {
                values.insert(fits_value(e)?);
            }
        } else {
            values.insert(fits_value(value)?);
        }
    }
    if fields.is_empty() {
        return Ok("{}".to_owned());
    }
    let parts: Vec<String> = fields
        .iter()
        .map(|(k, values)| format!("{}:[{}]", quote(k), values.iter().map(i64::to_string).collect::<Vec<_>>().join(",")))
        .collect();
    Ok(format!("{{{}}}", parts.join(",")))
}

/// Whether an item's canonical fits keep it for a filter field's plain value (library.cpp's fitsKeep): without the
/// field it fits every value.
pub fn item_fits(fits: &str, field: &str, value: i64) -> bool {
    if fits.is_empty() {
        return true;
    }
    let Some(doc) = json::parse(fits.as_bytes()) else { return true };
    let Some(Value::Array(values)) = doc.member(field) else { return true };
    values.iter().any(|e| fits_value(e).is_ok_and(|v| v == value))
}

/// A file read whole when it is a regular file no larger than `limit`, its size checked before any
/// byte is read (#645): "cannot read <file>" or "<file> is too large" as the C++ says them.
pub fn read_bounded(file: &Path, limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let cannot = || format!("cannot read {}", file.display());
    let meta = std::fs::metadata(file).map_err(|_| cannot())?;
    if !meta.is_file() {
        return Err(cannot());
    }
    if meta.len() > limit {
        return Err(format!("{} is too large", file.display()));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file).and_then(|f| f.take(limit).read_to_end(&mut bytes)).map_err(|_| cannot())?;
    Ok(bytes)
}

/// `c` is empty or `#` and six hex digits, either case.
pub fn valid_color(c: &str) -> bool {
    c.is_empty() || (c.len() == 7 && c.starts_with('#') && c.bytes().skip(1).all(|x| x.is_ascii_hexdigit()))
}

pub(crate) fn sha256_file(file: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(file).map_err(|_| format!("cannot read {}", file.display()))?;
    let mut hash = Sha256::new();
    std::io::copy(&mut f, &mut hash).map_err(|_| format!("cannot read {}", file.display()))?;
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Every regular file under `folder` (symbolic links to files counted, to folders not followed), as
/// std::filesystem's recursive_directory_iterator walks it; an unreadable folder ends its part of the walk.
fn files_under(folder: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            files_under(&path, out);
        } else if std::fs::metadata(&path).is_ok_and(|m| m.is_file()) {
            out.push(path);
        }
    }
}

/// The hash a document's info block carries: over the document without its info block, a newline,
/// and each file of its nodes folder, sorted by path (component by component, as std::filesystem
/// compares paths), as `<path> <sha256>` lines.
pub fn content_hash(document_without_info: &[u8], nodes: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut summary = document_without_info.to_vec();
    summary.push(b'\n');
    let mut files = Vec::new();
    if nodes.is_dir() {
        files_under(nodes, &mut files);
    }
    files.sort();
    for f in &files {
        let relative = f.strip_prefix(nodes).unwrap_or(f);
        let generic: Vec<_> = relative.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        summary.extend_from_slice(generic.join("/").as_bytes());
        summary.push(b' ');
        summary.extend_from_slice(sha256_file(f)?.as_bytes());
        summary.push(b'\n');
    }
    Ok(Sha256::digest(&summary).iter().map(|b| format!("{b:02x}")).collect())
}

/// The opening brace of `,"info":{`, with any JSON whitespace between its parts: a package's documents may be indented.
fn info_brace(text: &[u8]) -> Option<usize> {
    const KEY: &[u8] = b"\"info\"";
    let space = |c: &u8| matches!(c, b' ' | b'\t' | b'\r' | b'\n');
    let next = |from: usize, want: u8| {
        let at = from + text.get(from..)?.iter().position(|c| !space(c))?;
        (text.get(at) == Some(&want)).then_some(at)
    };
    text.windows(KEY.len()).enumerate().filter(|(_, w)| *w == KEY).find_map(|(key, _)| {
        let before = text.get(..key)?.iter().rev().find(|c| !space(c))?;
        (*before == b',').then_some(())?;
        next(next(key + KEY.len(), b':')? + 1, b'{')
    })
}

/// The top-level info object, by its key, from its opening brace to just past its matching one, outside strings.
pub fn info_span(text: &[u8], file: &Path) -> Result<(usize, usize), String> {
    let from = info_brace(text).ok_or_else(|| format!("no info block in {}", file.display()))?;
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for (at, &ch) in text.iter().enumerate().skip(from) {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == b'\\' {
                escaped = true;
            } else if ch == b'"' {
                quoted = false;
            }
            continue;
        }
        match ch {
            b'"' => quoted = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok((from, at + 1));
                }
            }
            _ => {}
        }
    }
    Err(format!("an unfinished info block in {}", file.display()))
}

/// A document file's content hash: its text without the info block, and the nodes folder beside it.
pub fn content_hash_file(file: &Path) -> Result<String, String> {
    content_hash_of(&read_bounded(file, MAX_FILE)?, file)
}

/// content_hash_file, with `text` as the document `file` holds.
pub(crate) fn content_hash_of(text: &[u8], file: &Path) -> Result<String, String> {
    let (from, to) = info_span(text, file)?;
    let rest = [text.get(..from).unwrap_or_default(), text.get(to..).unwrap_or_default()].concat();
    content_hash(&rest, &file.parent().unwrap_or(Path::new("")).join("nodes"))
}

/// RFC 0052's managed-item hash: the document without its info, then every other file in the
/// item's folder by path and its own SHA-256, in path order.
pub fn managed_content_hash_file(file: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let text = read_bounded(file, MAX_FILE)?;
    let (from, to) = info_span(&text, file)?;
    let mut summary = [text.get(..from).unwrap_or_default(), text.get(to..).unwrap_or_default()].concat();
    summary.push(b'\n');
    let parent = file.parent().unwrap_or(Path::new(""));
    let mut files = Vec::new();
    files_under(parent, &mut files);
    files.retain(|f| f != file);
    files.sort();
    for f in &files {
        let relative = f.strip_prefix(parent).unwrap_or(f);
        let generic: Vec<_> = relative.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        summary.extend_from_slice(generic.join("/").as_bytes());
        summary.push(b' ');
        summary.extend_from_slice(sha256_file(f)?.as_bytes());
        summary.push(b'\n');
    }
    Ok(Sha256::digest(&summary).iter().map(|b| format!("{b:02x}")).collect())
}

fn list(values: &[String]) -> String {
    format!("[{}]", values.iter().map(|v| quote(v)).collect::<Vec<_>>().join(","))
}

/// The info block as every document writes it.
pub fn info_json(info: &Info) -> String {
    let o = &info.origin;
    let origin = if o.library.is_empty() {
        "null".to_owned()
    } else {
        format!(r#"{{"library":{},"item":{},"hash":{}}}"#, quote(&o.library), quote(&o.item), quote(&o.hash))
    };
    let fits = if info.fits.is_empty() { String::new() } else { format!(r#","fits":{}"#, info.fits) };
    format!(
        r#"{{"id":{},"name":{},"description":{},"tags":{},"color":{},"revision":{},"parent":{},"hash":{},"origin":{origin}{fits}}}"#,
        quote(&info.id),
        quote(&info.name),
        quote(&info.description),
        list(&info.tags),
        quote(&info.color),
        quote(&info.revision),
        quote(&info.parent),
        quote(&info.hash)
    )
}

/// `info` written over a document file's info block, the rest of the file as it was.
pub fn write_info(file: &Path, info: &Info) -> Result<(), String> {
    let text = read_bounded(file, MAX_FILE)?;
    let (from, to) = info_span(&text, file)?;
    let out = [text.get(..from).unwrap_or_default(), info_json(info).as_bytes(), text.get(to..).unwrap_or_default()].concat();
    super::write_atomically_bytes(file, &out)
}

pub(crate) fn str(v: Option<&Value>) -> Result<String, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err("expected a string".to_owned()),
    }
}

pub(crate) fn strings(v: Option<&Value>) -> Result<Vec<String>, String> {
    match v {
        Some(Value::Array(items)) => items.iter().map(|e| str(Some(e))).collect(),
        _ => Err("expected a list".to_owned()),
    }
}

/// An info block's members, their types checked: `name` must be there, any other left out is empty (#924); an empty
/// `id` is the caller's to refuse. Without the document's version and `fits`.
fn members(info: &Value) -> Result<Info, String> {
    let text = |key: &str| info.member(key).map_or(Ok(String::new()), |v| str(Some(v)));
    let origin = match info.member("origin") {
        None | Some(Value::Null) => Origin::default(),
        Some(o) => Origin { library: str(o.member("library"))?, item: str(o.member("item"))?, hash: str(o.member("hash"))? },
    };
    Ok(Info {
        id: text("id")?,
        name: str(info.member("name"))?,
        description: text("description")?,
        tags: info.member("tags").map_or(Ok(Vec::new()), |v| strings(Some(v)))?,
        color: text("color")?,
        revision: text("revision")?,
        parent: text("parent")?,
        hash: text("hash")?,
        origin,
        ..Info::default()
    })
}

/// A document file's info block, the document of `format` at the version its type reads.
pub fn read_info_file(file: &Path, format: &str, types: &[ItemType]) -> Result<Info, String> {
    read_info(&read_bounded(file, MAX_FILE)?, format, true, types)
}

/// A document's info block, checked: of `format`, at the version its type among `types` reads,
/// with an ID when `need_id`.
pub fn read_info(document: &[u8], format: &str, need_id: bool, types: &[ItemType]) -> Result<Info, String> {
    if document.len() as u64 > MAX_FILE {
        return Err("the document is too large".to_owned());
    }
    let doc = if json::preflight(document, 32).is_none() { json::parse(document) } else { None };
    let Some(d) = doc else { return Err(format!("not a {format}")) };
    if str(d.member("format"))? != format {
        return Err(format!("not a {format}"));
    }
    // The document version its type reads (RFC 0023), when it names one.
    let t = types.iter().find(|t| t.format == format).ok_or_else(|| format!("no item type reads {format}"))?;
    let document_version = match d.member("version") {
        Some(Value::Number(n)) if t.version == 0 || *n == t.version.to_string() => n.parse::<u32>().map_err(|_| "unsupported version".to_owned())?,
        _ => return Err("unsupported version".to_owned()),
    };
    let info = match d.member("info") {
        Some(i @ Value::Object(_)) => i,
        _ => return Err("no info block".to_owned()),
    };
    let mut out = Info { version: document_version, ..members(info)? };
    if (need_id && out.id.is_empty())
        || out.id.len() > 64
        || !valid_color(&out.color)
        || out.name.len() > 256
        || out.description.len() > 4096
        || out.tags.len() > MAX_TAGS
        || out.tags.iter().any(|t| t.is_empty() || t.len() > MAX_TAG)
    {
        return Err("invalid info".to_owned());
    }
    out.fits = fits_of(info)?;
    if matches!(format, "oscairn.performance" | "oscairn.sound") {
        crate::session::performance::check_item_dependencies(&d)?;
    }
    Ok(out)
}

/// RFC 0052: reads a dormant item document's info block without requiring a registered `ItemType`.
pub fn read_dormant_info_file(file: &Path) -> Result<Info, String> {
    let document = read_bounded(file, MAX_FILE)?;
    if document.len() as u64 > MAX_FILE {
        return Err("the document is too large".to_owned());
    }
    let doc = if json::preflight(&document, 32).is_none() { json::parse(&document) } else { None };
    let Some(d @ Value::Object(_)) = doc else { return Err("not a JSON object".to_owned()) };
    let format = str(d.member("format"))?;
    if format.is_empty() || format.len() > 128 {
        return Err("missing format".to_owned());
    }
    let document_version = match d.member("version") {
        Some(Value::Number(n)) => {
            let v = n.parse::<u32>().map_err(|_| "unsupported version".to_owned())?;
            if v == 0 {
                return Err("unsupported version".to_owned());
            }
            v
        }
        _ => return Err("unsupported version".to_owned()),
    };
    let info = match d.member("info") {
        Some(i @ Value::Object(_)) => i,
        _ => return Err("no info block".to_owned()),
    };
    let mut out = Info { version: document_version, ..members(info)? };
    if out.id.is_empty()
        || out.id.len() > 64
        || !valid_color(&out.color)
        || out.name.len() > 256
        || out.description.len() > 4096
        || out.tags.len() > MAX_TAGS
        || out.tags.iter().any(|t| t.is_empty() || t.len() > MAX_TAG)
    {
        return Err("invalid info".to_owned());
    }
    out.fits = fits_of(info)?;
    Ok(out)
}

/// RFC 0052: finds the direct `.json` document in a dormant item's folder whose `info.id` matches
/// `expected_id` (when non-empty).
pub fn dormant_document(folder: &Path, expected_id: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(folder).ok()?;
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_symlink() || !ft.is_file() {
                return None;
            }
            let path = e.path();
            let name = path.file_name()?.to_string_lossy();
            if name.is_empty() || name.starts_with('.') || path.extension().and_then(|s| s.to_str()) != Some("json") {
                return None;
            }
            Some(path)
        })
        .collect();
    candidates.sort();
    for file in candidates {
        if let Ok(info) = read_dormant_info_file(&file) {
            if expected_id.is_empty() || info.id == expected_id {
                return Some(file);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::item_types::built_in;

    #[test]
    fn sound_info_checks_item_dependencies() -> Result<(), String> {
        let document = br#"{"format":"oscairn.sound","version":9,"info":{"id":"s","name":"S","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"dependencies":{"items":[]},"nodes":[{"assets":[{"library":"","path":"org.a.model:a","sha256":"2222222222222222222222222222222222222222222222222222222222222222","optional":true}]}]}"#;
        let types = built_in();
        let error = read_info(document, "oscairn.sound", true, &types)
            .err()
            .ok_or_else(|| "a Sound with mismatched dependencies.items was accepted".to_owned())?;
        assert!(error.contains("dependencies.items"), "{error}");
        let valid = String::from_utf8_lossy(document).replace(
            r#""dependencies":{"items":[]}"#,
            r#""dependencies":{"items":[{"type":"org.a.model","id":"a","sha256":"2222222222222222222222222222222222222222222222222222222222222222"}]}"#,
        );
        assert!(read_info(valid.as_bytes(), "oscairn.sound", true, &types).is_ok());
        Ok(())
    }

    #[test]
    fn library_reader_refuses_duplicate_dependency_keys() -> Result<(), String> {
        let document = br#"{"format":"oscairn.sound","version":9,"info":{"id":"s","name":"S","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"dependencies":{"items":[]},"nodes":[],"nodes":[{"assets":[{"library":"","path":"org.a.model:a","sha256":"2222222222222222222222222222222222222222222222222222222222222222","optional":true}]}]}"#;
        assert!(read_info(document, "oscairn.sound", true, &built_in()).is_err(), "library reader accepted duplicate nodes");
        Ok(())
    }

    // #924: an info block needs its id and name alone; what is left out is empty, what is there is still checked.
    #[test]
    fn an_info_block_needs_only_its_id_and_name() -> Result<(), String> {
        let types = [ItemType { id: "org.a.model".into(), format: "org.a.model".into(), version: 1, ..ItemType::default() }];
        let folder = std::env::temp_dir().join(format!("oscairn-minimal-info-{}", std::process::id()));
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let file = folder.join("model.json");
        let both = |info: &str, need_id: bool| -> Result<[Result<Info, String>; 2], String> {
            let document = format!(r#"{{"format":"org.a.model","version":1,"info":{info}}}"#);
            std::fs::write(&file, &document).map_err(|e| e.to_string())?;
            Ok([read_info(document.as_bytes(), "org.a.model", need_id, &types), read_dormant_info_file(&file)])
        };
        let minimal = Info { id: "a".into(), name: "A".into(), version: 1, ..Info::default() };
        for info in [r#"{"id":"a","name":"A"}"#, r#"{"id":"a","name":"A","origin":null}"#] {
            assert_eq!(both(info, true)?, [Ok(minimal.clone()), Ok(minimal.clone())], "{info}");
        }
        for info in [r#"{"name":"A"}"#, r#"{"id":"","name":"A"}"#, r#"{"id":"a"}"#, r#"{"id":1,"name":"A"}"#, r#"{"id":"a","name":null}"#] {
            assert!(both(info, true)?.iter().all(Result::is_err), "{info}");
        }
        assert!(both(r#"{"name":"A"}"#, false)?[0].is_ok(), "no ID where none is needed");
        for member in [
            r#""description":1"#, r#""description":null"#, r#""tags":"keys""#, r#""tags":null"#, r#""tags":[1]"#, r#""tags":[""]"#, r#""color":7"#, r#""color":"red""#,
            r#""revision":[]"#, r#""parent":{}"#, r#""hash":false"#, r#""origin":"factory""#, r#""origin":{}"#, r#""origin":{"library":"l","item":"i"}"#,
        ] {
            let info = format!(r#"{{"id":"a","name":"A",{member}}}"#);
            assert!(both(&info, true)?.iter().all(Result::is_err), "{info}");
        }
        let _ = std::fs::remove_dir_all(&folder);
        Ok(())
    }
}
