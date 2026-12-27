// SPDX-License-Identifier: AGPL-3.0-or-later
//! Item types (RFC 0023), ported from core/control/src/item_types.cpp function by function: a
//! type's manifest read and checked, Oscairn's own built in. The C++ keeps the known types in one
//! global list behind a lock; here the caller owns the list (`built_in` to start it), and the
//! functions that consulted the global take it.

use crate::json::{self, Value};

/// A field of a type's items, which its extractor reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub id: String,
    pub name: String,
    pub facet: bool,
}

/// What a kind of item is, as item_types.h's ItemType.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemType {
    pub id: String,
    pub name: String,
    pub plural: String,
    /// recognize: a folder with this suffix holding this document of this format, read at this
    /// document version (0: any); or, for files, one of these extensions.
    pub suffix: String,
    pub document: String,
    pub format: String,
    pub version: u32,
    pub extensions: Vec<String>,
    pub storage: String,
    pub folder: String,
    pub identity: String,
    pub fields: Vec<Field>,
    /// The package that declares it, under whose ID its ID is; empty for Oscairn's own.
    pub owner: String,
    pub extractor: String,
    pub handler: String,
}

impl ItemType {
    /// Its ID, without "oscairn." for Oscairn's own ("performance").
    pub fn kind(&self) -> &str {
        self.id.strip_prefix("oscairn.").unwrap_or(&self.id)
    }
    /// An item kept as a folder holding a document with an info block, which the library indexes.
    pub fn indexed(&self) -> bool {
        self.storage == "managed" && !self.document.is_empty()
    }
    pub fn in_place(&self) -> bool {
        self.storage == "in-place"
    }
}

fn bad(why: &str) -> String {
    format!("not a usable item type: {why}")
}

fn text(v: Option<&Value>, what: &str) -> Result<String, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(bad(&format!("its {what} is not text"))),
    }
}

fn lower_word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// Reverse-DNS: at least two lowercase words joined by dots.
fn reverse_dns(id: &str) -> bool {
    id.len() <= 128 && id.contains('.') && id.split('.').all(lower_word)
}

/// Built-in types keep their top-level folders (`Performances`, `Sounds`, `Setlists`);
/// every other item type lives under `Items/<type-id>`. `Assets` is the archives' own (loose samples): no type's.
fn type_folder_ok(folder: &str, id: &str) -> bool {
    if id.starts_with("oscairn.") {
        matches!(folder, "Performances" | "Sounds" | "Setlists")
    } else {
        folder.strip_prefix("Items/") == Some(id)
    }
}

/// C's strtoul in base 10 on a JSON number's text, as the C++ reads a document version, with a 64-bit
/// unsigned long: the leading digits, a minus sign negating them modulo 2^64, the largest value on overflow.
fn strtoul(n: &str) -> u64 {
    let (negative, digits) = match n.as_bytes().first() {
        Some(b'-') => (true, n.get(1..).unwrap_or("")),
        Some(b'+') => (false, n.get(1..).unwrap_or("")),
        _ => (false, n),
    };
    let mut value: u64 = 0;
    for d in digits.bytes().take_while(u8::is_ascii_digit) {
        match value.checked_mul(10).and_then(|v| v.checked_add(u64::from(d - b'0'))) {
            Some(v) => value = v,
            None => return u64::MAX,
        }
    }
    if negative {
        value.wrapping_neg()
    } else {
        value
    }
}

fn number_text(v: &Value) -> Option<&str> {
    match v {
        Value::Number(n) => Some(n),
        _ => None,
    }
}

/// Oscairn's own types (RFC 0023 step 1), as manifests like any other.
const BUILT_IN: [&str; 3] = [
    r#"{"format":"oscairn.type","version":1,"id":"oscairn.performance","name":"Performance","plural":"Performances",
                "recognize":{"folder":".oscairn","document":"performance.json","format":"oscairn.performance","version":14},
                "storage":"managed","folder":"Performances","identity":"id","fields":[]}"#,
    r#"{"format":"oscairn.type","version":1,"id":"oscairn.sound","name":"Sound","plural":"Sounds",
                "recognize":{"folder":".osound","document":"sound.json","format":"oscairn.sound","version":9},
                "storage":"managed","folder":"Sounds","identity":"id","fields":[]}"#,
    r#"{"format":"oscairn.type","version":1,"id":"oscairn.setlist","name":"Setlist","plural":"Setlists",
                "recognize":{"folder":".osetlist","document":"setlist.json","format":"oscairn.setlist","version":2},
                "storage":"managed","folder":"Setlists","identity":"id","fields":[]}"#,
];

/// The types every device knows before any package adds one: the start of the list the other functions take.
pub fn built_in() -> Vec<ItemType> {
    BUILT_IN.iter().filter_map(|m| read_item_type(m.as_bytes()).ok()).collect()
}

/// A type's manifest, checked (RFC 0023's rules).
pub fn read_item_type(manifest: &[u8]) -> Result<ItemType, String> {
    if manifest.len() > 64 * 1024 || json::preflight(manifest, 8).is_some() {
        return Err(bad("its manifest is not valid JSON"));
    }
    let Some(d) = json::parse(manifest) else { return Err(bad("its format is not oscairn.type")) };
    let member = |key: &str| d.member(key);
    if text(member("format"), "format")? != "oscairn.type" {
        return Err(bad("its format is not oscairn.type"));
    }
    if member("version").and_then(number_text) != Some("1") {
        return Err(bad("its version is not 1"));
    }
    let mut t = ItemType {
        id: text(member("id"), "ID")?,
        name: text(member("name"), "name")?,
        plural: text(member("plural"), "plural")?,
        storage: text(member("storage"), "storage")?,
        folder: text(member("folder"), "folder")?,
        identity: text(member("identity"), "identity")?,
        ..ItemType::default()
    };
    if !reverse_dns(&t.id) {
        return Err(bad(&format!("its ID is not reverse-DNS in lowercase: {}", t.id)));
    }
    if t.name.is_empty() || t.name.len() > 64 || t.plural.is_empty() || t.plural.len() > 64 {
        return Err(bad("its name or plural is empty or too long"));
    }
    if !["managed", "content", "in-place"].contains(&t.storage.as_str()) {
        return Err(bad("its storage is not managed, content or in-place"));
    }
    if !["id", "content", "payload", "path"].contains(&t.identity.as_str()) {
        return Err(bad("its identity is not id, content, payload or path"));
    }
    if !type_folder_ok(&t.folder, &t.id) {
        return Err(bad(&format!("its folder is not Items/{}: {}", t.id, t.folder)));
    }
    let r = match member("recognize") {
        Some(r @ Value::Object(_)) => r,
        _ => return Err(bad("it says nothing of how its items are recognized")),
    };
    if let Some(folder) = r.member("folder") {
        t.suffix = text(Some(folder), "recognize.folder")?;
        t.document = text(r.member("document"), "recognize.document")?;
        t.format = text(r.member("format"), "recognize.format")?;
        if t.suffix.len() < 2 || t.suffix.len() > 16 || !t.suffix.starts_with('.') || !lower_word(t.suffix.get(1..).unwrap_or("")) {
            return Err(bad("its folder suffix is not a dot and a lowercase word"));
        }
        if t.document.len() > 64 || !t.document.ends_with(".json") || t.document.starts_with('.') || t.document.contains(['/', '\\', ':', '\0']) {
            return Err(bad("its document is not a .json file name"));
        }
        if t.format.is_empty() || t.format.len() > 128 {
            return Err(bad("its document format is empty or too long"));
        }
        if let Some(v) = r.member("version") {
            let n = number_text(v).ok_or_else(|| bad("its document version is not a number"))?;
            let n = strtoul(n);
            if !(1..=1_000_000).contains(&n) {
                return Err(bad("its document version is out of range"));
            }
            t.version = u32::try_from(n).unwrap_or(0);
        }
    }
    if let Some(list) = r.member("extensions") {
        let Value::Array(items) = list else { return Err(bad("its extensions are not a list")) };
        for e in items {
            let x = text(Some(e), "extension")?;
            if x.len() < 2 || x.len() > 16 || !x.starts_with('.') || !lower_word(x.get(1..).unwrap_or("")) {
                return Err(bad(&format!("an extension is not a dot and a lowercase word: {x}")));
            }
            t.extensions.push(x);
        }
    }
    // A managed type's items are folders with a document holding their ID; files are recognized by extension.
    if t.storage == "managed" && (t.document.is_empty() || t.identity != "id") {
        return Err(bad("a managed type's items are folders holding a document, identified by ID"));
    }
    if t.storage != "managed" && !t.document.is_empty() {
        return Err(bad("only a managed type's items are folders holding a document"));
    }
    // Step 4: one of Oscairn's extractors reads its files' fields (and a payload identity).
    if let Some(extractor) = member("extractor") {
        t.extractor = text(Some(extractor), "extractor")?;
        if t.extractor != "audio" {
            return Err(bad(&format!("its extractor is not one Oscairn has: {}", t.extractor)));
        }
        if t.storage != "in-place" {
            return Err(bad("only an in-place type's files are read by an extractor, so far"));
        }
    }
    // A handler of Oscairn's keeps the items: their files' form, identity and store (samples.h).
    if let Some(handler) = member("handler") {
        t.handler = text(Some(handler), "handler")?;
        let extension = match t.handler.as_str() {
            "sample" => ".osp",
            "waveform" => ".owf",
            _ => return Err(bad(&format!("its handler is not one Oscairn has: {}", t.handler))),
        };
        if t.storage != "content" || t.identity != "content" || t.extensions != [extension] {
            return Err(bad(&format!("a type kept by the {} handler is stored and identified by content, its files {extension}", t.handler)));
        }
    }
    if let Some(fields) = member("fields") {
        let Value::Array(items) = fields else { return Err(bad("its fields are not a list")) };
        for e in items {
            let f = Field {
                id: text(e.member("id"), "field's ID")?,
                name: text(e.member("name"), "field's name")?,
                facet: e.member("facet") == Some(&Value::Bool(true)),
            };
            if !lower_word(&f.id) || f.name.is_empty() || f.name.len() > 64 || t.fields.len() >= 32 {
                return Err(bad("a field's ID or name is wrong"));
            }
            t.fields.push(f);
        }
    }
    Ok(t)
}

/// A type by its ID or its kind.
pub fn item_type<'a>(types: &'a [ItemType], id_or_kind: &str) -> Option<&'a ItemType> {
    types.iter().find(|t| t.id == id_or_kind || t.kind() == id_or_kind)
}

/// The type whose items a handler keeps.
pub fn handler_type<'a>(types: &'a [ItemType], handler: &str) -> Option<&'a ItemType> {
    types.iter().find(|t| !handler.is_empty() && t.handler == handler)
}

/// Adds a type; refuses one whose ID, kind or folder another type has, or whose handler another keeps.
pub fn add_item_type(types: &mut Vec<ItemType>, t: ItemType) -> Result<(), String> {
    for other in types.iter() {
        if other.id == t.id || other.kind() == t.kind() || other.folder.eq_ignore_ascii_case(&t.folder) {
            return Err(bad(&format!("another type has its ID or folder: {}", other.id)));
        }
        if !t.handler.is_empty() && other.handler == t.handler {
            return Err(bad(&format!("another type is kept by its handler, {}: {}", t.handler, other.id)));
        }
    }
    types.push(t);
    Ok(())
}

/// Forgets a type a package declared; Oscairn's own stay.
pub fn remove_item_type(types: &mut Vec<ItemType>, id: &str) {
    types.retain(|t| t.id != id || t.owner.is_empty());
}

/// A package's type: its ID under the owner's, its folder and ID not one of Oscairn's own types'.
pub fn read_declared_type(types: &[ItemType], manifest: &[u8], owner: &str) -> Result<ItemType, String> {
    let mut t = read_item_type(manifest)?;
    if owner.is_empty() || !t.id.starts_with(&format!("{owner}.")) {
        return Err(bad(&format!("{} is not under its package's ID, {owner}", t.id)));
    }
    if let Some(b) = types.iter().find(|b| b.owner.is_empty() && (b.folder.eq_ignore_ascii_case(&t.folder) || b.id == t.id)) {
        return Err(bad(&format!("{} takes the folder or ID of Oscairn's own {}", t.id, b.id)));
    }
    t.owner = owner.to_owned();
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strtoul_as_c_reads_a_version() {
        assert_eq!(strtoul("13"), 13);
        assert_eq!(strtoul("1.9"), 1);
        assert_eq!(strtoul("2e3"), 2);
        assert_eq!(strtoul("-"), 0);
        assert_eq!(strtoul("-1"), u64::MAX);
        assert_eq!(strtoul("-18446744073709551615"), 1);
        assert_eq!(strtoul("99999999999999999999"), u64::MAX);
    }

    #[test]
    fn the_built_in_types_read() {
        let types = built_in();
        assert_eq!(types.iter().map(ItemType::kind).collect::<Vec<_>>(), ["performance", "sound", "setlist"]);
        assert_eq!(item_type(&types, "oscairn.sound").map(|t| t.version), Some(9));
    }

    #[test]
    fn items_type_id_folder_is_accepted_and_mismatch_refused() {
        let ok = r#"{"format":"oscairn.type","version":1,"id":"org.oscairn.va.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.oscairn.va.model","version":1},"storage":"managed","folder":"Items/org.oscairn.va.model","identity":"id","fields":[]}"#;
        assert_eq!(read_item_type(ok.as_bytes()).map(|t| t.folder), Ok("Items/org.oscairn.va.model".into()));
        let wrong = ok.replace("Items/org.oscairn.va.model", "Items/org.oscairn.other.model");
        assert!(read_item_type(wrong.as_bytes()).is_err());
        let reserved = ok.replace("Items/org.oscairn.va.model", "Items");
        assert!(read_item_type(reserved.as_bytes()).is_err());
        let own = |folder: &str| ok.replace("Items/org.oscairn.va.model", folder).replace("org.oscairn.va.model", "oscairn.model");
        assert!(read_item_type(own("Sounds").as_bytes()).is_ok());
        assert!(read_item_type(own("Assets").as_bytes()).is_err(), "Assets is no type's folder");
    }

    /// RFC 0023's manifest and each way core/control/tests/item_types.cpp has it refused.
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn a_manifest_that_names_paths_reuses_a_kept_folder_or_claims_another_id_is_refused() {
        let base = r#"{"format":"oscairn.type","version":1,"id":"org.example.pattern","name":"Pattern","plural":"Patterns","recognize":{"folder":".opattern","document":"pattern.json","format":"org.example.pattern","version":1},"storage":"managed","folder":"Items/org.example.pattern","identity":"id","fields":[{"id":"steps","name":"Steps","facet":true}]}"#;
        let with = |key: &str, to: &str| base.replacen(key, to, 1);
        let folder = |to: &str| with(r#""folder":"Items/org.example.pattern""#, &format!(r#""folder":"{to}""#));
        assert!(read_item_type(base.as_bytes()).is_ok_and(|t| t.id == "org.example.pattern" && t.plural == "Patterns" && t.fields.len() == 1 && t.fields[0].facet && t.indexed()));
        let refused = [
            ("another format", with(r#""format":"oscairn.type""#, r#""format":"oscairn.app""#)),
            ("another version", with(r#""version":1,"id""#, r#""version":2,"id""#)),
            ("an ID that is not reverse-DNS", with(r#""id":"org.example.pattern""#, r#""id":"Pattern""#)),
            ("an ID with capitals", with(r#""id":"org.example.pattern""#, r#""id":"org.Example.pattern""#)),
            ("a folder that climbs out", folder("../Patterns")),
            ("a folder path", folder("a/b")),
            ("a hidden folder", folder(".Patterns")),
            ("a folder Oscairn keeps", folder("Plugins")),
            ("the Items root", folder("Items")),
            ("another ID's Items folder", folder("Items/org.example.other")),
            ("a plain folder name for a type not Oscairn's own", folder("Patterns")),
            ("the name a library's owner is kept under", folder("signer")),
            ("a folder suffix without its dot", with(r#""folder":".opattern""#, r#""folder":"opattern""#)),
            ("a document path", with(r#""document":"pattern.json""#, r#""document":"../pattern.json""#)),
            ("a document path on Windows", with(r#""document":"pattern.json""#, r#""document":"a\\pattern.json""#)),
            ("a document on a drive", with(r#""document":"pattern.json""#, r#""document":"C:pattern.json""#)),
            ("a document with a NUL", with(r#""document":"pattern.json""#, r#""document":"pattern\u0000.json""#)),
            ("an unknown storage", with(r#""storage":"managed""#, r#""storage":"cloud""#)),
            ("a managed type identified by its path", with(r#""identity":"id""#, r#""identity":"path""#)),
            ("an unknown identity", with(r#""identity":"id""#, r#""identity":"name""#)),
            (
                "an extension without its dot",
                r#"{"format":"oscairn.type","version":1,"id":"org.example.wave","name":"Wave","plural":"Waves","recognize":{"extensions":["wav"]},"storage":"content","folder":"Items/org.example.wave","identity":"content"}"#.into(),
            ),
        ];
        for (what, manifest) in refused {
            assert!(read_item_type(manifest.as_bytes()).is_err(), "{what} is refused");
        }
        let wave = r#"{"format":"oscairn.type","version":1,"id":"org.example.wave","name":"Wave","plural":"Waves","recognize":{"extensions":[".wav"]},"storage":"content","folder":"Items/org.example.wave","identity":"content"}"#;
        assert!(read_item_type(wave.as_bytes()).is_ok(), "a type stored by content, recognized by extension");
    }

    #[test]
    #[allow(clippy::panic)]
    fn a_type_is_added_once_and_never_over_another_types_folder_in_any_case() {
        let manifest = |id: &str| format!(r#"{{"format":"oscairn.type","version":1,"id":"{id}","name":"P","plural":"Ps","recognize":{{"folder":".op","document":"p.json","format":"{id}","version":1}},"storage":"managed","folder":"Items/{id}","identity":"id"}}"#);
        let mut types = built_in();
        let pattern = read_item_type(manifest("org.example.pattern").as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        assert!(add_item_type(&mut types, pattern.clone()).is_ok());
        assert_eq!(types.len(), 4, "a type added is known");
        assert!(item_type(&types, "org.example.pattern").is_some());
        assert!(add_item_type(&mut types, pattern).is_err(), "a type added twice is refused");
        let mut clash = read_item_type(manifest("org.example.other").as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        clash.folder = "sounds".into();
        assert!(add_item_type(&mut types, clash).is_err(), "a folder another type has, in any letter case, is refused");
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_handler_is_one_oscairn_has_and_keeps_one_type_stored_by_content() {
        let head = r#"{"format":"oscairn.type","version":1,"id":"com.example.other","name":"Other","plural":"Others","folder":"Items/com.example.other","fields":[],"#;
        let with = |recognize: &str, handler: &str| format!(r#"{head}"recognize":{{"extensions":[{recognize}]}},"storage":"content","identity":"content","handler":"{handler}"}}"#);
        let why = |manifest: String| read_item_type(manifest.as_bytes()).err().unwrap_or_default();
        assert!(why(with(r#"".osp""#, "midi")).contains("not one Oscairn has"), "a handler Oscairn lacks is refused");
        assert!(why(with(r#"".wav""#, "sample")).contains("stored and identified by content"), "a handler's type has its files' extension");
        // Two types never name one handler: the sample types package declares the first.
        let mut types = built_in();
        let own = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../types/org.oscairn.sample-types/sample.json")).unwrap();
        let sample = read_declared_type(&types, &own, "org.oscairn.sample-types").unwrap();
        add_item_type(&mut types, sample).unwrap();
        let second = read_item_type(with(r#"".osp""#, "sample").as_bytes()).unwrap();
        assert!(add_item_type(&mut types, second).err().unwrap_or_default().contains("kept by its handler"), "two types never name one handler");
    }
}
