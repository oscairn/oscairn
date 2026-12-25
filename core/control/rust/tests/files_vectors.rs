// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0049 step 2: the file readers' recorded vectors (core/control/tests/vectors/files.txt),
//! written by the C++ readers (core/control/tests/files_vectors.cpp), read again by their Rust
//! ports. Every output must be the C++'s, byte for byte: what was read, or the error, and the
//! files written. A case named by its seed, target and change is made here from the seed as the
//! C++ made it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_control::files::info::{content_hash_file, info_json, read_info, read_info_file, write_info, Info};
use oscairn_control::files::item_types::{add_item_type, built_in, read_declared_type, read_item_type, ItemType};
use oscairn_control::files::library::{fields_json, read_extracted, stamp, Library, LibraryItem, LibraryQuery};
use oscairn_control::files::setlist::{read_setlist, setlist_from_version_1, setlist_json, setlist_performances, write_setlist, Setlist};
use oscairn_control::files::signing::{
    archive_message, build_message, index_message, item_message, key_id, load_key, read_signatures, verify, write_private_file, write_signatures, Signature,
};
use oscairn_control::json::{self, quote, Value};
use oscairn_control::files::repository::{self, Index, Revocations, Revoked};
use oscairn_control::files::packages::{self, Known, Lists, Repository};
use oscairn_control::files::preinstall;
use oscairn_control::files::versions::{self, Journal, PluginVersion};
use std::collections::BTreeSet;
use oscairn_layout::Param;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn count(v: &Value) -> usize {
    1 + match v {
        Value::Array(items) => items.iter().map(count).sum(),
        Value::Object(members) => members.iter().map(|(_, v)| count(v)).sum(),
        _ => 0,
    }
}

// The identity point as a key: canonical, as y = p + 1, and with its x sign bit set (Monocypher takes all three).
const SMALL_ORDER_KEYS: [&str; 3] = [
    "0100000000000000000000000000000000000000000000000000000000000000",
    "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "0100000000000000000000000000000000000000000000000000000000000080",
];
const REPLACEMENTS: [&str; 8] = ["null", "\"x\"", "9", "-1", "[]", "{}", "true", "\"\\u0000\""];
const REMOVED: i64 = 100;
const TWICE: i64 = 101;
const NEIGHBOR: i64 = 102;
const LONG_TEXT: i64 = 103;

/// files_vectors.cpp's emit: the value numbered `target` changed by `change`.
fn emit(v: &Value, out: &mut String, index: &mut usize, target: usize, change: i64) {
    let mine = *index;
    *index += 1;
    if mine == target && (0..REMOVED).contains(&change) {
        out.push_str(REPLACEMENTS[change as usize]);
        *index += count(v) - 1;
        return;
    }
    if mine == target && change == LONG_TEXT {
        out.push_str(&format!("\"{}é\"", "a".repeat(255)));
        *index += count(v) - 1;
        return;
    }
    match v {
        Value::String(s) => out.push_str(&quote(s)),
        Value::Number(n) => out.push_str(n),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Null => out.push_str("null"),
        Value::Array(items) => {
            out.push('[');
            for (i, e) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                emit(e, out, index, target, change);
            }
            out.push(']');
        }
        Value::Object(members) => {
            out.push('{');
            let mut first = true;
            for (name, value) in members {
                let name = quote(name);
                if *index == target && change == REMOVED {
                    *index += count(value);
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                if *index == target && change == TWICE {
                    out.push_str(&format!("{name}:null,"));
                }
                out.push_str(&name);
                out.push(':');
                emit(value, out, index, target, change);
            }
            if mine == target && change == NEIGHBOR {
                out.push_str(if first { "\"zz\":1" } else { ",\"zz\":1" });
            }
            out.push('}');
        }
    }
}

fn type_dump(t: &ItemType) -> String {
    let fields: Vec<String> = t.fields.iter().map(|f| format!(r#"{{"id":{},"name":{},"facet":{}}}"#, quote(&f.id), quote(&f.name), f.facet)).collect();
    let extensions: Vec<String> = t.extensions.iter().map(|x| quote(x)).collect();
    format!(
        r#"{{"id":{},"name":{},"plural":{},"suffix":{},"document":{},"format":{},"version":{},"extensions":[{}],"storage":{},"folder":{},"identity":{},"fields":[{}],"owner":{},"extractor":{},"handler":{},"kind":{},"indexed":{},"inPlace":{}}}"#,
        quote(&t.id),
        quote(&t.name),
        quote(&t.plural),
        quote(&t.suffix),
        quote(&t.document),
        quote(&t.format),
        t.version,
        extensions.join(","),
        quote(&t.storage),
        quote(&t.folder),
        quote(&t.identity),
        fields.join(","),
        quote(&t.owner),
        quote(&t.extractor),
        quote(&t.handler),
        quote(t.kind()),
        t.indexed(),
        t.in_place()
    )
}

/// An error as the C++ test writes it: "error: " and what(), which as a C string ends at a NUL.
fn attempt(f: impl FnOnce() -> Result<String, String>) -> String {
    f().unwrap_or_else(|e| format!("error: {}", e.split('\0').next().unwrap_or_default()))
}

fn put(file: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
}

#[derive(Clone)]
struct ScratchPrefix {
    text: Vec<u8>,
    escaped: bool,
}

/// A scratch path as the machine writes it, as a JSON string escapes it (backslashes doubled), with forward
/// slashes, and with or without Windows' \\?\ prefix; longer forms first so a prefixed path wins over its
/// bare form. Windows resolves short temp names (RUNNER~1) in a canonical path, so both are given.
fn path_prefixes(bases: &[String]) -> Vec<ScratchPrefix> {
    let mut out: Vec<ScratchPrefix> = Vec::new();
    let mut add = |p: Vec<u8>, escaped: bool| {
        if p.is_empty() || out.iter().any(|x| x.text == p && x.escaped == escaped) {
            return;
        }
        out.push(ScratchPrefix { text: p, escaped });
    };
    for b in bases {
        let mut forms = vec![b.clone()];
        if let Some(rest) = b.strip_prefix(r"\\?\UNC\") {
            forms.push(format!(r"\\{rest}"));
        } else if let Some(rest) = b.strip_prefix(r"\\?\") {
            forms.push(rest.to_owned());
        } else {
            let bytes = b.as_bytes();
            if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
                forms.push(format!(r"\\?\{b}"));
            }
        }
        for f in forms {
            let mut escaped = String::new();
            for c in f.chars() {
                if c == '\\' {
                    escaped.push_str("\\\\");
                } else {
                    escaped.push(c);
                }
            }
            let slash = f.replace('\\', "/");
            add(f.clone().into_bytes(), false);
            if escaped != f {
                add(escaped.into_bytes(), true);
            }
            add(slash.into_bytes(), false);
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.text.len()));
    out
}

fn scratch_prefixes(scratch: &Path) -> Vec<ScratchPrefix> {
    let mut bases = vec![scratch.display().to_string()];
    if let Ok(real) = std::fs::canonicalize(scratch) {
        let real = real.display().to_string();
        if real != bases[0] {
            bases.push(real);
        }
    }
    path_prefixes(&bases)
}

/// After <dir>, a Windows path's separators become forward slashes: in a JSON string they are escaped as \\,
/// elsewhere as single backslashes. The path ends at its closing quote (JSON), newline, or | (folders list).
fn normalize_path_suffix(text: &mut Vec<u8>, at: usize, escaped: bool) {
    if escaped {
        let end = text[at..].iter().position(|&c| c == b'\n' || c == b'"').map_or(text.len(), |n| at + n);
        let mut fixed = Vec::with_capacity(end - at);
        let mut i = at;
        while i < end {
            if text[i] == b'\\' && i + 1 < end && text[i + 1] == b'\\' {
                fixed.push(b'/');
                i += 2;
            } else {
                fixed.push(text[i]);
                i += 1;
            }
        }
        text.splice(at..end, fixed);
    } else {
        let end = text[at..].iter().position(|&c| c == b'\n' || c == b'|' || c == b'"').map_or(text.len(), |n| at + n);
        for c in &mut text[at..end] {
            if *c == b'\\' {
                *c = b'/';
            }
        }
    }
}

fn placeless_bytes_with(mut text: Vec<u8>, prefixes: &[ScratchPrefix], windows: bool) -> Vec<u8> {
    for prefix in prefixes {
        let mut from = 0;
        while let Some(rel) = text[from..].windows(prefix.text.len()).position(|w| w == prefix.text.as_slice()) {
            let at = from + rel;
            text.splice(at..at + prefix.text.len(), b"<dir>".iter().copied());
            if windows {
                normalize_path_suffix(&mut text, at + 5, prefix.escaped);
            }
            from = at + 5;
        }
    }
    text
}

/// The scratch folder's path written as <dir>, with forward slashes, as the C++ writes it.
fn placeless(scratch: &Path, text: String) -> String {
    let out = placeless_bytes_with(text.into_bytes(), &scratch_prefixes(scratch), cfg!(windows));
    String::from_utf8_lossy(&out).into_owned()
}

fn setlist_out(s: &Setlist) -> String {
    format!("{}\n{}", setlist_json(s), setlist_performances(s).join(","))
}


// ---- repositories: files_vectors.cpp's scenarios, built the same way and read by files::repository

const ROOT_SEED: &str = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb";
const INDEX_SEED: &str = "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7";
const OTHER_SEED: &str = "f5e5767cf153319517630f226876b86c8160cc583bc013744c6bf255f5cc0ee5";

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn seed_key(scratch: &Path, name: &str, seed: &str) -> oscairn_control::files::signing::Key {
    let file = scratch.join(format!("{name}.key"));
    let _ = std::fs::remove_file(&file);
    write_private_file(&file, format!("oscairn-key-1\n{seed}\n").as_bytes()).unwrap();
    load_key(&file).unwrap()
}

fn replace_all(text: &mut Vec<u8>, from: &[u8], to: &[u8]) {
    let mut at = 0;
    while let Some(found) = text[at..].windows(from.len()).position(|w| w == from) {
        let start = at + found;
        text.splice(start..start + from.len(), to.iter().copied());
        at = start + to.len();
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn stored_gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    let mut at = 0;
    loop {
        let n = (data.len() - at).min(65535);
        let last = at + n == data.len();
        out.push(u8::from(last));
        out.extend_from_slice(&(n as u16).to_le_bytes());
        out.extend_from_slice(&(!(n as u16)).to_le_bytes());
        out.extend_from_slice(&data[at..at + n]);
        at += n;
        if at >= data.len() {
            break;
        }
    }
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

#[derive(Default)]
struct Built {
    files: std::collections::BTreeMap<String, Vec<u8>>,
    kept: Vec<u8>,
    kept_revocations: Vec<u8>,
    blob_sha: String,
    vars: Vec<(String, String)>,
    trusted: Vec<String>,
    revoked: Vec<String>,
    expected: Vec<String>,
    cache: bool,
}

fn fill(vars: &[(String, String)], text: &[u8]) -> Vec<u8> {
    let mut t = text.to_vec();
    for (k, v) in vars {
        if k.contains("_SIZE") {
            replace_all(&mut t, format!("\"{k}\"").as_bytes(), v.as_bytes());
        }
        replace_all(&mut t, k.as_bytes(), v.as_bytes());
    }
    t
}

fn other_platform() -> String {
    (if oscairn_package::rules::platform() == "linux-arm64" { "linux-x86_64" } else { "linux-arm64" }).to_owned()
}

fn build_repository(scenario: &Value, scratch: &Path) -> Built {
    let root = seed_key(scratch, "root", ROOT_SEED);
    let index = seed_key(scratch, "index", INDEX_SEED);
    let other = seed_key(scratch, "other", OTHER_SEED);
    let mut b = Built::default();
    let mut vars: Vec<(String, String)> = vec![
        ("$ROOTKEY".into(), root.public_key()),
        ("$INDEXKEY".into(), index.public_key()),
        ("$OTHERKEY".into(), other.public_key()),
        ("$DELEGATION".into(), root.sign(&index_message(format!("{}\n", index.public_key()).as_bytes())).signature),
        ("$PLATFORM".into(), oscairn_package::rules::platform()),
        ("$OTHERPLATFORM".into(), other_platform()),
    ];
    let named = |vars: &mut Vec<(String, String)>, prefix: &str, bytes: &[u8]| {
        vars.push((format!("${prefix}_SHA"), sha(bytes)));
        vars.push((format!("${prefix}_SIZE"), bytes.len().to_string()));
    };
    if let Some(Value::String(t)) = scenario.member("blob") {
        named(&mut vars, "BLOB", t.as_bytes());
        b.blob_sha = sha(t.as_bytes());
        vars.insert(0, ("$BLOB_SHA_2".into(), b.blob_sha[..2].to_owned()));
        b.files.insert(repository::blob_path(&b.blob_sha), t.as_bytes().to_vec());
    }
    // The value written minified, as the C++ test holds it: a C string, to its first NUL.
    let file = |vars: &[(String, String)], key: &str| {
        scenario.member(key).map(|v| {
            let mut text = repository::write_minified(v);
            text.truncate(text.iter().position(|&b| b == 0).unwrap_or(text.len()));
            fill(vars, &text)
        })
    };
    if let Some(t) = file(&vars, "index") {
        let gz = stored_gzip(&t);
        named(&mut vars, "INDEX", &gz);
        b.files.insert(format!("index/{}.json.gz", sha(&gz)), gz);
    }
    if let Some(t) = file(&vars, "delta") {
        let gz = stored_gzip(&t);
        named(&mut vars, "DELTA", &gz);
        b.files.insert(format!("index/{}.delta.gz", sha(&gz)), gz);
    }
    if let Some(t) = file(&vars, "revocations") {
        named(&mut vars, "REV", &t);
        b.files.insert(format!("revocations/{}.json", sha(&t)), t);
    }
    // "rootSize", "sigSize", "keptSize": that file padded to so many bytes, spaces before its closing bracket (the limits' edges).
    let padded = |mut t: Vec<u8>, key: &str| {
        let n = scenario.member(key).map_or(0, |n| integer(Some(n)) as usize);
        if !t.is_empty() && t.len() < n {
            let at = t.len() - 1;
            t.splice(at..at, std::iter::repeat_n(b' ', n - t.len()));
        }
        t
    };
    if let Some(t) = file(&vars, "root").map(|t| padded(t, "rootSize")) {
        let by_index = index.sign(&index_message(&t)).signature;
        vars.push(("$ROOTSIG".into(), by_index.clone()));
        vars.push(("$ROOTBYROOT".into(), root.sign(&index_message(&t)).signature));
        b.files.insert("repository.sig".into(), format!(r#"[{{"key":"{}","signature":"{by_index}"}}]"#, index.public_key()).into_bytes());
        b.files.insert("repository.json".into(), t);
    }
    if let Some(t) = file(&vars, "sig") {
        b.files.insert("repository.sig".into(), t);
    }
    if let Some(sig) = b.files.remove("repository.sig") {
        b.files.insert("repository.sig".into(), padded(sig, "sigSize"));
    }
    b.kept = padded(file(&vars, "kept").unwrap_or_default(), "keptSize");
    b.kept_revocations = file(&vars, "keptRevocations").unwrap_or_default();
    for (list, into) in [("trusted", &mut b.trusted), ("revoked", &mut b.revoked), ("expected", &mut b.expected)] {
        if let Some(Value::Array(items)) = scenario.member(list) {
            for k in items {
                let text = match k {
                    Value::String(s) => s.clone(),
                    _ => String::new(),
                };
                into.push(String::from_utf8(fill(&vars, text.as_bytes())).unwrap());
            }
        }
    }
    b.cache = scenario.member("cache") == Some(&Value::Bool(true));
    b.vars = vars;
    b
}

fn revoked_list(v: &[Revoked]) -> String {
    v.iter().map(|r| format!(" {}{}{}{}{}{}", quote(&r.key), quote(&r.id), quote(&r.version), quote(&r.sha256), quote(&r.reason), quote(&r.date))).collect()
}

fn repository_index_dump(x: &Index) -> String {
    let list = |v: &[String]| format!("[{}]", v.iter().map(|e| quote(e)).collect::<Vec<_>>().join(","));
    let mut o = format!(
        "{} {} {} {} {} {} {}\nmirrors {}\nkeys{}\nversions{}\nbuilds{}\nrevocations {}",
        quote(&x.repository),
        quote(&x.name),
        x.root_key,
        x.index_key,
        quote(&x.blob_base),
        x.serial,
        x.format,
        list(&x.mirrors),
        revoked_list(&x.revoked.keys),
        revoked_list(&x.revoked.versions),
        revoked_list(&x.revoked.builds),
        sha(&x.revocations_json)
    );
    for p in &x.packages {
        o += &format!(
            "\npackage {}{}{}{}{}{}{}{}",
            quote(&p.id),
            quote(&p.name),
            quote(&p.summary),
            quote(&p.license),
            quote(&p.publisher_id),
            quote(&p.publisher_name),
            quote(&p.publisher_key),
            list(&p.tags)
        );
        for v in &p.versions {
            let types: String = v.types.iter().map(|(t, n)| format!("{}={n},", quote(t))).collect();
            let deps: String = v.dependencies.iter().map(|(i, n)| format!("{}@{},", quote(i), quote(n))).collect();
            o += &format!(
                "\n version {}{}{}{} {} {} {} {} {} {} {} {} {} {} {} {} {}",
                quote(&v.version),
                quote(&v.channel),
                quote(&v.yanked),
                quote(&v.needs),
                v.manifest_sha256,
                v.pieces_sha256,
                v.pieces_size,
                if v.code { "code" } else { "data" },
                list(&v.platforms),
                v.size,
                v.installed,
                types,
                deps,
                list(&v.exports),
                v.manifest_size,
                v.signature_size,
                v.signature_sha256
            );
            for t in &v.parts {
                o += &format!("\n  part {}{}{}{} {} {} {}", quote(&t.kind), quote(&t.role), quote(&t.id), quote(&t.version), t.items, t.size, t.installed);
                for i in &t.typed {
                    o += &format!("\n    typed {}{}{}", quote(&i.r#type), quote(&i.id), quote(&i.sha256));
                }
            }
        }
    }
    o.replace(&oscairn_package::rules::platform(), "$PLATFORM").replace(&other_platform(), "$OTHERPLATFORM")
}

fn listing(folder: &Path) -> String {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(read) = std::fs::read_dir(dir) else { return };
        for e in read.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if p.is_file() {
                let rel = p.strip_prefix(base).unwrap().components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                // The cached index names this build's platform: hash it with the placeholders, so every runner records the same.
                let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).replace(&oscairn_package::rules::platform(), "$PLATFORM").replace(&other_platform(), "$OTHERPLATFORM");
                out.push(format!("{rel} {}", sha(text.as_bytes())));
            }
        }
    }
    let mut out = Vec::new();
    walk(folder, folder, &mut out);
    out.sort();
    out.iter().map(|l| format!("\n{l}")).collect()
}

type Answers = std::collections::HashMap<String, (Vec<(i32, Vec<u8>)>, usize)>;

fn repository_run(input: &[u8], on_web: bool, scratch: &Path) -> String {
    let Some(scenario @ Value::Object(_)) = json::preflight(input, 64).is_none().then(|| json::parse(input)).flatten() else { return "not a scenario".into() };
    let (folder, cache) = (scratch.join("Repo"), scratch.join("Cache"));
    let _ = std::fs::remove_dir_all(&folder);
    let _ = std::fs::remove_dir_all(&cache);
    std::fs::create_dir_all(&folder).unwrap();
    let b = build_repository(&scenario, scratch);
    for (path, bytes) in &b.files {
        put(&folder.join(path), bytes);
    }
    let root_key = seed_key(scratch, "root", ROOT_SEED).public_key();
    if !b.kept.is_empty() {
        put(&cache.join(&root_key).join("org.example.repo.index.json"), &b.kept);
    }
    if !b.kept_revocations.is_empty() {
        put(&cache.join(&root_key).join("org.example.repo.revocations.json"), &b.kept_revocations);
    }
    let text_of = |v: Option<&Value>| match v {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let log = Arc::new(Mutex::new(String::new()));
    if on_web {
        let mut answers: Answers = Answers::new();
        if let Some(Value::Object(web)) = scenario.member("web") {
            for (url, list) in web {
                let Value::Array(list) = list else { continue };
                for a in list {
                    let Value::Array(pair) = a else { continue };
                    let status = match pair.first() {
                        Some(Value::Number(n)) => n.parse().unwrap(),
                        _ => 0,
                    };
                    let mut body = fill(&b.vars, text_of(pair.get(1)).as_bytes());
                    if body.first() == Some(&b'@') {
                        body = b.files.get(std::str::from_utf8(&body[1..]).unwrap()).cloned().unwrap_or_default();
                    }
                    answers.entry(String::from_utf8(fill(&b.vars, url.as_bytes())).unwrap()).or_default().0.push((status, body));
                }
            }
        }
        let answers = Arc::new(Mutex::new(answers));
        let log = log.clone();
        repository::set_transport(Some(Arc::new(move |url: &str, from: u64, sink: &mut dyn FnMut(i32, &[u8]) -> bool| {
            log.lock().unwrap().push_str(&format!("\nGET {url}{}", if from > 0 { format!(" from {from}") } else { String::new() }));
            let mut answers = answers.lock().unwrap();
            let Some((list, asked)) = answers.get_mut(url).filter(|(l, _)| !l.is_empty()) else { return Err(format!("cannot reach {url}")) };
            let (status, body) = list[(*asked).min(list.len() - 1)].clone();
            *asked += 1;
            let start = if status == 206 { (from as usize).min(body.len()) } else { 0 };
            let mut at = start;
            while at < body.len() {
                if !sink(status, &body[at..(at + 7).min(body.len())]) {
                    break;
                }
                at += 7;
            }
            Ok(status)
        })));
    }
    let time = text_of(scenario.member("time"));
    std::env::set_var("OSCAIRN_TIME", if time.is_empty() { "known" } else { &time });
    let mut seen = repository::Seen::default();
    let out = attempt(|| {
        let mut source = if on_web { repository::web(&text_of(scenario.member("base")), None)? } else { repository::folder(&folder)? };
        let index = repository::open(source.as_mut(), &b.trusted, &b.revoked, &mut seen, b.cache.then_some(cache.as_path()), &b.expected)?;
        let mut o = repository_index_dump(&index);
        if let Some(Value::Array(f)) = scenario.member("fetch") {
            let to = scratch.join("fetched");
            match scenario.member("have") {
                Some(Value::String(have)) => put(&to, have.as_bytes()),
                _ => {
                    let _ = std::fs::remove_file(&to);
                }
            }
            let want = text_of(f.first());
            let size = match f.get(1) {
                Some(Value::Number(n)) => n.parse().unwrap(),
                _ => 0,
            };
            let got = attempt(|| source.fetch(if want == "$BLOB_SHA" { &b.blob_sha } else { &want }, size, &to, &mut |_| {}).map(|()| "ok".to_owned()));
            o += &format!("\nfetch: {got} {}", std::fs::read(&to).map_or_else(|_| "none".to_owned(), |bytes| sha(&bytes)));
        }
        Ok(o)
    });
    if on_web {
        repository::set_transport(None);
    }
    std::env::remove_var("OSCAIRN_TIME");
    // The index file is named by the hash of its bytes, which hold this build's platform: log it as "$INDEX_SHA", so every runner records the same.
    let mut log = log.lock().unwrap().clone();
    for (k, v) in &b.vars {
        if k == "$INDEX_SHA" {
            log = log.replace(v, k);
        }
    }
    placeless(scratch, format!("rootKey {}\nname {}\n{out}\ncache:{}{log}", seen.root_key, quote(&seen.name), listing(&cache)))
}

fn revocations_dump(r: &Revocations) -> String {
    [&r.keys, &r.versions, &r.builds]
        .iter()
        .map(|list| format!("[{}]", list.iter().map(|e| format!("{}{}{}{}{}{};", quote(&e.key), quote(&e.id), quote(&e.version), quote(&e.sha256), quote(&e.reason), quote(&e.date))).collect::<String>()))
        .collect()
}

fn run(op: &str, format: &str, need_id: bool, input: &[u8], scratch: &Path) -> String {
    let types = built_in();
    let text = || String::from_utf8_lossy(input).into_owned();
    match op {
        "type" => attempt(|| {
            let t = read_item_type(input)?;
            let owner = t.id.rfind('.').map_or(t.id.as_str(), |dot| &t.id[..dot]).to_owned();
            let mut added = t.clone();
            if added.owner.is_empty() {
                added.owner = "test".to_owned();
            }
            let mut list = built_in();
            let add = attempt(|| add_item_type(&mut list, added).map(|()| "added".to_owned()));
            let declared = attempt(|| read_declared_type(&types, input, &owner).map(|d| type_dump(&d)));
            Ok(format!("{}\nadd: {add}\ndeclared by {owner}: {declared}", type_dump(&t)))
        }),
        "info" => attempt(|| read_info(input, format, need_id, &types).map(|i| info_json(&i))),
        "setlist" => attempt(|| read_setlist(input, &types).map(|s| setlist_out(&s))),
        "repository" => repository_run(input, false, scratch),
        "web" => repository_run(input, true, scratch),
        "revocations" => attempt(|| repository::revocations(input).map(|r| revocations_dump(&r))),
        "pieces" => attempt(|| {
            repository::pieces(input).map(|list| {
                list.iter().map(|p| format!("{}{}{}{} {} {}\n", quote(&p.sha256), quote(&p.kind), quote(&p.path), quote(&p.platform), p.size, p.installed)).collect()
            })
        }),
        "gunzip" => attempt(|| repository::gunzip(input, format.parse().unwrap()).map(|b| String::from_utf8_lossy(&b).into_owned())),
        "older" => {
            let text = text();
            let (a, b) = text.split_once(' ').unwrap_or((&text, ""));
            format!("{}{}", u8::from(repository::older(a, b)), u8::from(repository::older(b, a)))
        }
        "setlist1" => attempt(|| setlist_from_version_1(input).map(|s| setlist_out(&s))),
        "setlistWrite" => {
            let folder = scratch.join("Write.osetlist");
            let _ = std::fs::remove_dir_all(&folder);
            put(&folder.join("nodes/a/b.bin"), b"one");
            put(&folder.join("nodes/a-b.bin"), b"two");
            placeless(
                scratch,
                attempt(|| {
                    let info = write_setlist(&folder, read_setlist(input, &types)?, &types)?;
                    Ok(format!("{}\n{}", info_json(&info), String::from_utf8_lossy(&std::fs::read(folder.join("setlist.json")).unwrap())))
                }),
            )
        }
        "file" => {
            let folder = scratch.join("File.oscairn");
            let _ = std::fs::remove_dir_all(&folder);
            let file = folder.join("performance.json");
            put(&file, input);
            put(&folder.join("nodes/a/b.bin"), b"one");
            put(&folder.join("nodes/a-b.bin"), b"two");
            put(&folder.join("nodes/c.txt"), b"three");
            let info = Info {
                id: "0000000000000001".into(),
                name: "Written \"over\"\n".into(),
                tags: vec!["a".into(), "b".into()],
                hash: "h".into(),
                ..Info::default()
            };
            let mut out = format!("{}\n{}\n", attempt(|| read_info_file(&file, format, &types).map(|i| info_json(&i))), attempt(|| content_hash_file(&file)));
            out += &attempt(|| write_info(&file, &info).map(|()| String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned()));
            placeless(scratch, out)
        }
        "sign" => {
            let file = scratch.join("sign.key");
            let _ = std::fs::remove_file(&file);
            write_private_file(&file, format!("oscairn-key-1\n{format}\n").as_bytes()).unwrap();
            let key = load_key(&file).unwrap();
            let s = key.sign(input);
            let flipped = |at: usize| {
                let mut t = s.clone();
                let c = if &t.signature[at..=at] == "0" { "1" } else { "0" };
                t.signature.replace_range(at..=at, c);
                t
            };
            let hex = |b: Vec<u8>| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
            let message = text();
            let mut out = format!(
                "{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
                key.public_key(),
                key_id(&key.public_key()),
                s.signature,
                hex(build_message(&message, "id", "1.0", "linux-x86_64", "digest")),
                hex(archive_message(input)),
                hex(item_message(&message)),
                hex(index_message(input))
            );
            let longer = [input, b"x"].concat();
            let checks: [(Signature, &[u8]); 8] = [
                (s.clone(), input),
                (s.clone(), &longer),
                (flipped(0), input),
                (flipped(63), input),
                (flipped(64), input),
                (flipped(127), input),
                (Signature { key: s.key.clone(), signature: format!("{}00", s.signature) }, input),
                (Signature { key: s.key[2..].to_owned(), signature: s.signature.clone() }, input),
            ];
            for (t, m) in checks {
                out.push(if verify(&t, m) { '1' } else { '0' });
            }
            out
        }
        "verify" => {
            let t = text();
            let mut parts = t.splitn(3, ' ');
            let (key, signature, message) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            (if verify(&Signature { key: key.into(), signature: signature.into() }, message.as_bytes()) { "1" } else { "0" }).to_owned()
        }
        "sigfile" => {
            let (file, again) = (scratch.join("Synth.clap.sig"), scratch.join("again.sig"));
            let _ = std::fs::remove_file(&file);
            let _ = std::fs::remove_file(&again);
            put(&file, input);
            placeless(
                scratch,
                attempt(|| {
                    let list = read_signatures(&file)?;
                    write_signatures(&again, &list)?;
                    Ok(String::from_utf8_lossy(&std::fs::read(&again).unwrap()).into_owned())
                }),
            )
        }
        "keyfile" => {
            let file = scratch.join("Keys").join("author.key");
            let _ = std::fs::remove_dir_all(file.parent().unwrap());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            write_private_file(&file, input).unwrap();
            placeless(scratch, attempt(|| load_key(&file).map(|k| k.public_key())))
        }
        _ => panic!("no op {op} for {}", text()),
    }
}

// ---- the library: files_vectors.cpp's libraryRun, the same steps over the Rust Library

fn at(v: Option<&Value>, i: usize) -> Option<&Value> {
    match v {
        Some(Value::Array(items)) => items.get(i),
        _ => None,
    }
}

fn elements(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn integer(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.parse().unwrap(),
        _ => 0,
    }
}

fn stamp_of(f: &Path) -> i64 {
    stamp(f).unwrap_or(0)
}

/// Seconds since 1970, or before now when negative.
fn set_time(f: &Path, seconds: i64) {
    use std::time::{Duration, SystemTime};
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() as i64;
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs((if seconds < 0 { now + seconds } else { seconds }) as u64);
    let mut options = std::fs::File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0x100).custom_flags(0x0200_0000); // FILE_WRITE_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS (a folder too)
    }
    #[cfg(not(windows))]
    options.read(true);
    options.open(f).unwrap().set_modified(at).unwrap();
}

fn sql_value(v: &Value, home: &Path) -> String {
    match v {
        Value::String(s) => {
            // <home>/a/b: that file in the data folder, by the platform's separators.
            let value = match s.strip_prefix("<home>/") {
                Some(rel) => home.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)).display().to_string(),
                None => s.clone(),
            };
            format!("'{}'", value.replace('\'', "''"))
        }
        Value::Number(n) => n.parse::<i64>().unwrap().to_string(),
        Value::Object(_) => match (v.member("stamp"), v.member("sql")) {
            (Some(s), _) => stamp_of(&home.join(text_of(Some(s)))).to_string(),
            (_, Some(s)) => text_of(Some(s)),
            _ => "NULL".into(),
        },
        _ => "NULL".into(),
    }
}

fn sha256(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn item_dump(i: &LibraryItem, input: &str) -> String {
    let masked = |id: &str| {
        if id == sha256(&i.path) {
            "<path hash>".to_owned()
        } else if id.len() == 16 && !input.contains(id) {
            "<random>".to_owned()
        } else {
            id.to_owned()
        }
    };
    let fields: Vec<String> = i.fields.iter().map(|(k, v)| format!("{}:{}", quote(k), quote(v))).collect();
    let tags: Vec<String> = i.tags.iter().map(|t| quote(t)).collect();
    format!(
        r#"{{"id":{},"kind":{},"name":{},"description":{},"path":{},"tags":[{}],"favorite":{},"recent":{},"color":{},"revision":{},"hash":{},"library":{},"origin":[{},{},{}],"readOnly":{},"inPlace":{},"fields":{{{}}}}}"#,
        quote(&masked(&i.id)),
        quote(&i.kind),
        quote(&i.name),
        quote(&i.description),
        quote(&i.path),
        tags.join(","),
        i.favorite,
        i.recent,
        quote(&i.color),
        quote(&masked(&i.revision)),
        quote(&i.hash),
        quote(&i.library),
        quote(&i.origin.library),
        quote(&i.origin.item),
        quote(&i.origin.hash),
        i.read_only,
        i.in_place,
        fields.join(",")
    )
}

/// The index as written, as files_vectors.cpp's indexDump writes it.
fn index_dump(home: &Path, input: &str) -> Vec<u8> {
    use rusqlite::types::ValueRef;
    let file = home.join("library").join("index.sqlite");
    if !file.exists() {
        return b"none".to_vec();
    }
    let mut out = Vec::new();
    let read = (|| -> rusqlite::Result<()> {
        let db = rusqlite::Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut s = db.prepare("SELECT path,kind,modified,id,name,description,tags,color,revision,hash,origin_library,origin_item,origin_hash,fields FROM items ORDER BY path")?;
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            let path = match r.get_ref(0)? {
                ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                _ => String::new(),
            };
            let mut row: Vec<Vec<u8>> = Vec::new();
            for c in 0..14 {
                row.push(match r.get_ref(c)? {
                    ValueRef::Integer(n) => {
                        let mut file = c == 2 && n == stamp_of(Path::new(&path));
                        if c == 2 {
                            for f in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                                file = file || n == stamp_of(&f.path());
                            }
                        }
                        if file { b"\"file\"".to_vec() } else { n.to_string().into_bytes() }
                    }
                    ValueRef::Text(t) => {
                        let made = (c == 3 || c == 8) && t.len() == 16 && !input.as_bytes().windows(16).any(|w| w == t);
                        if made {
                            quote("<random>").into_bytes()
                        } else if c == 3 && t == sha256(&path).as_bytes() {
                            quote("<path hash>").into_bytes()
                        } else {
                            quote_bytes(t)
                        }
                    }
                    ValueRef::Null => b"null".to_vec(),
                    _ => b"\"(blob)\"".to_vec(),
                });
            }
            out.extend_from_slice(b"\n[");
            out.extend_from_slice(&row.join(&b","[..]));
            out.push(b']');
        }
        Ok(())
    })();
    if read.is_err() {
        return b"unreadable".to_vec();
    }
    out
}

/// detail::quote over bytes that may not be UTF-8.
fn quote_bytes(t: &[u8]) -> Vec<u8> {
    match std::str::from_utf8(t) {
        Ok(s) => quote(s).into_bytes(),
        Err(_) => {
            let mut out = vec![b'"'];
            for &c in t {
                match c {
                    b'"' | b'\\' => out.extend_from_slice(&[b'\\', c]),
                    c if c < 32 => out.extend_from_slice(format!("\\u{:04x}", c).as_bytes()),
                    c => out.push(c),
                }
            }
            out.push(b'"');
            out
        }
    }
}

fn library_run(input: &[u8], scratch: &Path) -> Vec<u8> {
    let in_text = String::from_utf8(input.to_vec()).unwrap();
    let d = json::parse(input).expect("a library case that is not JSON");
    let home = scratch.join("Home");
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let place = |v: Option<&Value>| home.join(text_of(v).replace("<pid>", &std::process::id().to_string()));
    let write = |f: Option<&Value>| {
        let file = place(at(f, 0));
        if text_of(at(f, 0)).ends_with('/') {
            std::fs::create_dir_all(&file).unwrap();
            return;
        }
        let mut bytes = text_of(at(f, 1)).into_bytes();
        bytes.extend(std::iter::repeat_n(b' ', integer(at(f, 2)) as usize));
        put(&file, &bytes);
    };
    for f in elements(d.member("files")) {
        write(Some(f));
    }
    for m in elements(d.member("many")) {
        let folder = place(at(Some(m), 0));
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..integer(at(Some(m), 1)) {
            std::fs::write(folder.join(format!("f{i}{}", text_of(at(Some(m), 2)))), b"").unwrap();
        }
    }
    for t in elements(d.member("times")) {
        set_time(&place(at(Some(t), 0)), integer(at(Some(t), 1)));
    }
    if let Some(sql) = d.member("indexSql") {
        std::fs::create_dir_all(home.join("library")).unwrap();
        let mut all = text_of(Some(sql));
        for row in elements(d.member("index")) {
            let values: Vec<String> = elements(Some(row)).iter().map(|v| sql_value(v, &home)).collect();
            all += &format!(";INSERT INTO items VALUES({})", values.join(","));
        }
        rusqlite::Connection::open(home.join("library").join("index.sqlite")).unwrap().execute_batch(&all).expect("a planted index that SQLite refuses");
    }
    let mut library: Option<Library> = None;
    let mut out: Vec<u8> = Vec::new();
    for step in elements(d.member("steps")) {
        let (name, arg) = match step {
            Value::String(s) => (s.clone(), None),
            Value::Object(members) => (members[0].0.clone(), Some(&members[0].1)),
            _ => panic!("a step that is neither"),
        };
        let result: Result<Vec<u8>, String> = (|| {
            let s = |t: String| Ok(t.into_bytes());
            match name.as_str() {
                "open" => {
                    let l = Library::new(&home, built_in(), "")?;
                    let n = l.items().len();
                    library = Some(l);
                    return s(n.to_string());
                }
                "close" => {
                    library = None;
                    return s("closed".into());
                }
                "write" => {
                    write(arg);
                    return s("written".into());
                }
                "time" => {
                    set_time(&place(at(arg, 0)), integer(at(arg, 1)));
                    return s("set".into());
                }
                "remove" => {
                    let p = place(arg);
                    let _ = std::fs::remove_dir_all(&p).or_else(|_| std::fs::remove_file(&p));
                    return s("removed".into());
                }
                "user" => {
                    let f = home.join("library").join("user.json");
                    return Ok(if f.exists() { std::fs::read(f).unwrap() } else { b"none".to_vec() });
                }
                "index" => return Ok(index_dump(&home, &in_text)),
                "listing" => {
                    let pid = std::process::id().to_string();
                    let mut names: Vec<String> = std::fs::read_dir(place(arg))
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|e| {
                            let n = e.file_name().to_string_lossy().into_owned();
                            match n.find(&format!("-{pid}-")) {
                                Some(p) => format!("{}<pid>{}", &n[..p + 1], &n[p + 1 + pid.len()..]),
                                None => n,
                            }
                        })
                        .collect();
                    names.sort();
                    names.dedup();
                    return s(names.join(","));
                }
                "types" => {
                    let mut kinds: Vec<String> = library.as_ref().map_or_else(built_in, |l| l.types.clone()).iter().map(|t| format!("{}{}", t.kind(), if t.owner.is_empty() { String::new() } else { format!("@{}", t.owner) })).collect();
                    kinds.sort();
                    kinds.dedup();
                    return s(kinds.join(","));
                }
                _ => {}
            }
            let Some(l) = library.as_mut() else { panic!("no library open for {name}") };
            match name.as_str() {
                "rescan" => s(l.rescan().to_string()),
                "items" => {
                    let mut items = l.items().to_vec();
                    items.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
                    s(items.iter().map(|i| format!("\n{}", item_dump(i, &in_text))).collect())
                }
                "query" => {
                    let a = arg;
                    let q = LibraryQuery {
                        text: text_of(a.and_then(|a| a.member("text"))),
                        tags: elements(a.and_then(|a| a.member("tags"))).iter().map(|t| text_of(Some(t))).collect(),
                        types: elements(a.and_then(|a| a.member("types"))).iter().map(|t| text_of(Some(t))).collect(),
                        favorites: a.and_then(|a| a.member("favorites")).is_some(),
                        recent: a.and_then(|a| a.member("recent")).is_some(),
                        limit: a.and_then(|a| a.member("limit")).map_or(200, |l| integer(Some(l)) as u32),
                        kind: text_of(a.and_then(|a| a.member("kind"))),
                        source: text_of(a.and_then(|a| a.member("source"))),
                        id: text_of(a.and_then(|a| a.member("id"))),
                        ..LibraryQuery::default()
                    };
                    let r = l.query(&q);
                    let mut o = format!("total {}", r.total);
                    for i in &r.items {
                        o += &format!("\n{}", item_dump(i, &in_text));
                    }
                    o += "\ntags:";
                    for (t, n) in &r.tags {
                        o += &format!(" {t}={n}");
                    }
                    o += "\ncolors:";
                    for (t, c) in &r.tag_colors {
                        o += &format!(" {t}={c}");
                    }
                    o += "\nhidden:";
                    for t in &r.hidden_tags {
                        o += &format!(" {t}");
                    }
                    s(o)
                }
                "installed" => s(l.installed().iter().map(|x| format!("\n{} {} {}", x.id, x.name, x.items)).collect()),
                "favorite" => l.set_favorite(&text_of(at(arg, 0)), at(arg, 1) == Some(&Value::Bool(true))).map(|()| b"ok".to_vec()),
                "tag" => l.set_tag(&text_of(at(arg, 0)), at(arg, 1) == Some(&Value::Bool(true)), &text_of(at(arg, 2))).map(|()| b"ok".to_vec()),
                "used" => l.used(&text_of(arg)).map(|()| b"ok".to_vec()),
                "newFolder" => l.new_folder(&text_of(at(arg, 0)), &text_of(at(arg, 1))).map(|p| p.display().to_string().into_bytes()),
                "installType" => {
                    let manifest = text_of(at(arg, 1));
                    let t = read_declared_type(&l.types, manifest.as_bytes(), &text_of(at(arg, 0)))?;
                    l.install_type(t, manifest.as_bytes()).map(|()| b"ok".to_vec())
                }
                "forgetOrphans" => {
                    l.forget_orphans();
                    s("ok".into())
                }
                "addFolder" => l.add_folder(&place(arg).display().to_string()).map(|()| b"ok".to_vec()),
                "removeFolder" => {
                    let p = place(arg);
                    let p = std::fs::canonicalize(&p).unwrap_or(p).display().to_string();
                    // As the library keeps it: std::filesystem::canonical's has no verbatim prefix.
                    l.remove_folder(p.strip_prefix(r"\\?\").unwrap_or(&p)).map(|()| b"ok".to_vec())
                }
                "folders" => s(l.folders().join("|")),
                _ => panic!("no library step {name}"),
            }
        })();
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        match result {
            Ok(r) => out.extend_from_slice(&r),
            Err(e) => out.extend_from_slice(format!("error: {}", e.split('\0').next().unwrap_or_default()).as_bytes()),
        }
        out.push(b'\n');
    }
    drop(library);
    placeless_bytes(scratch, out)
}

fn replace_bytes(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

/// placeless over bytes that may not be UTF-8.
fn placeless_bytes(scratch: &Path, text: Vec<u8>) -> Vec<u8> {
    placeless_bytes_with(text, &scratch_prefixes(scratch), cfg!(windows))
}

#[test]
fn windows_scratch_paths_are_placeless() {
    let short = r"C:\Users\RUNNER~1\AppData\Local\Temp\oscairn-files-vectors-1".to_owned();
    let long = r"C:\Users\runneradmin\AppData\Local\Temp\oscairn-files-vectors-1".to_owned();
    let prefixes = path_prefixes(&[short.clone(), long.clone()]);
    let escaped = |s: &str| s.replace('\\', "\\\\");
    let check = |text: &str, want: &str, windows: bool| {
        let got = placeless_bytes_with(text.as_bytes().to_vec(), &prefixes, windows);
        assert_eq!(String::from_utf8_lossy(&got), want);
    };
    check(
        &format!("error: no info block in {short}\\File.oscairn\\performance.json\n"),
        "error: no info block in <dir>/File.oscairn/performance.json\n",
        true,
    );
    let json = format!("{{\"path\":\"{}\\\\Home\\\\Libraries\\\\org.example.new\\\\Performances\\\\Organ.oscairn\",\"name\":\"Organ newer\"}}", escaped(&short));
    check(
        &json,
        "{\"path\":\"<dir>/Home/Libraries/org.example.new/Performances/Organ.oscairn\",\"name\":\"Organ newer\"}",
        true,
    );
    let json = format!("{{\"path\":\"{}\\\\Home\\\\Performances\\\\Bass.oscairn\"}}", escaped(&long));
    check(&json, "{\"path\":\"<dir>/Home/Performances/Bass.oscairn\"}", true);
    check(
        r"\\?\C:\Users\runneradmin\AppData\Local\Temp\oscairn-files-vectors-1\Home\Performances\Bass.oscairn",
        "<dir>/Home/Performances/Bass.oscairn",
        true,
    );
    check(&format!("folders: {short}\\Home|{long}\\Other\n"), "folders: <dir>/Home|<dir>/Other\n", true);
    let unix = path_prefixes(&["/tmp/oscairn-files-vectors-1".to_owned()]);
    let got = placeless_bytes_with(b"/tmp/oscairn-files-vectors-1/Home\\name\n".to_vec(), &unix, false);
    assert_eq!(String::from_utf8_lossy(&got), "<dir>/Home\\name\n");
}

// ---- the file halves of packages.cpp, preinstall.cpp and versions.cpp: files_vectors.cpp's ops over files::packages,
// files::preinstall and files::versions, in a data folder (OSCAIRN_DATA_HOME) each case makes

/// The case's data folder, OSCAIRN_DATA_HOME while it runs, made new; the variable as it was after.
struct Home {
    path: PathBuf,
    before: Option<std::ffi::OsString>,
}

impl Home {
    fn new(scratch: &Path) -> Home {
        let path = scratch.join("Data");
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        let before = std::env::var_os("OSCAIRN_DATA_HOME");
        std::env::set_var("OSCAIRN_DATA_HOME", &path);
        Home { path, before }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        match &self.before {
            Some(v) => std::env::set_var("OSCAIRN_DATA_HOME", v),
            None => std::env::remove_var("OSCAIRN_DATA_HOME"),
        }
    }
}

/// Every folder and file under a folder, by relative path with forward slashes, a file with its bytes (a large one by its size).
fn tree(folder: &Path) -> Vec<u8> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<Vec<u8>>) {
        let Ok(read) = std::fs::read_dir(dir) else { return };
        for e in read.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            if p.is_dir() {
                out.push(format!("{rel}/").into_bytes());
                walk(base, &p, out);
            } else {
                let size = std::fs::metadata(&p).unwrap().len();
                if size > 4096 {
                    out.push(format!("{rel} ({size} bytes)").into_bytes());
                } else {
                    let mut line = format!("{rel} = ").into_bytes();
                    line.extend(std::fs::read(&p).unwrap());
                    out.push(line);
                }
            }
        }
    }
    let mut out = Vec::new();
    if folder.is_dir() {
        walk(folder, folder, &mut out);
    }
    out.sort();
    out.into_iter().flat_map(|l| std::iter::once(b'\n').chain(l)).collect()
}

fn slurp(file: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(file).map_err(|e| e.to_string())
}

fn attempt_bytes(f: impl FnOnce() -> Result<Vec<u8>, String>) -> Vec<u8> {
    f().unwrap_or_else(|e| format!("error: {}", e.split('\0').next().unwrap_or_default()).into_bytes())
}

fn repository_dump(r: &Repository) -> String {
    format!("{}{}{}{}{}", quote(&r.address), quote(&r.name), quote(&r.key), quote(&r.origin), if r.enabled { "on" } else { "off" })
}

fn known_dump(k: &Known) -> String {
    let mut o = String::from("seen:");
    for (key, ids) in &k.seen {
        for (id, n) in ids {
            o += &format!(" {}/{}={n}", quote(key), quote(id));
        }
    }
    o += "\nunkeyed:";
    for (id, n) in &k.unkeyed {
        o += &format!(" {}={n}", quote(id));
    }
    o += "\nadded:";
    for r in &k.added {
        o += &format!(" {}", repository_dump(r));
    }
    o += "\nenabled:";
    for (a, on) in &k.enabled {
        o += &format!(" {}={}", quote(a), if *on { "1" } else { "0" });
    }
    o
}

fn repositories_of(list: Option<&Value>) -> Vec<Repository> {
    elements(list)
        .iter()
        .map(|r| {
            let r = Some(r);
            Repository { address: text_of(at(r, 0)), name: text_of(at(r, 1)), key: text_of(at(r, 2)), origin: text_of(at(r, 3)), enabled: at(r, 4) != Some(&Value::Bool(false)) }
        })
        .collect()
}

fn strings_of(list: Option<&Value>) -> Vec<String> {
    elements(list).iter().map(|s| text_of(Some(s))).collect()
}

fn step_of(step: &Value) -> (String, Option<&Value>) {
    match step {
        Value::String(s) => (s.clone(), None),
        Value::Object(members) => (members[0].0.clone(), Some(&members[0].1)),
        _ => panic!("a step that is neither"),
    }
}

fn known_run(input: &[u8], scratch: &Path) -> Vec<u8> {
    let home = Home::new(scratch);
    let file = home.path.join("repositories.json");
    put(&file, input);
    let mut o = attempt(|| packages::read_known().map(|k| known_dump(&k))).into_bytes();
    o.extend(b"\nwritten: ");
    o.extend(attempt_bytes(|| {
        packages::write_known(&packages::read_known()?)?;
        slurp(&file)
    }));
    put(&file, input);
    o.extend(b"listed: ");
    o.extend(attempt(|| {
        let device = Repository { address: "/Volumes/Packages".into(), name: "Oscairn".into(), key: packages::official().key, origin: "device".into(), enabled: true };
        Ok(packages::listed(vec![packages::official(), device], true)?.iter().map(|r| format!("\n{}", repository_dump(r))).collect())
    }).into_bytes());
    put(&home.path.join("Repositories/old.json"), b"{}");
    o.extend(b"\nsee: ");
    o.extend(attempt(|| packages::see(&"a".repeat(64), "org.example", 7, &["b".repeat(64)]).map(|()| "ok".into())).into_bytes());
    o.extend(b"\nafter: ");
    o.extend(attempt_bytes(|| slurp(&file)));
    o.extend(tree(&home.path.join("Repositories")));
    placeless_bytes(scratch, o)
}

fn repositories_run(input: &[u8], scratch: &Path) -> Vec<u8> {
    let d = json::parse(input).expect("a repositories case that is not JSON");
    let home = Home::new(scratch);
    for f in elements(d.member("files")) {
        let f = Some(f);
        let mut bytes = text_of(at(f, 1)).into_bytes();
        bytes.extend(std::iter::repeat_n(b' ', integer(at(f, 2)) as usize));
        put(&home.path.join(text_of(at(f, 0))), &bytes);
    }
    let file = home.path.join("repositories.json");
    let mut out = Vec::new();
    for step in elements(d.member("steps")) {
        let (name, arg) = step_of(step);
        out.extend(format!("{name}: ").into_bytes());
        out.extend(attempt_bytes(|| {
            let s = |t: String| Ok(t.into_bytes());
            match name.as_str() {
                "known" => s(known_dump(&packages::read_known()?)),
                "file" => {
                    if file.exists() {
                        slurp(&file)
                    } else {
                        s("none".into())
                    }
                }
                "tree" => Ok(tree(&home.path)),
                "write" => {
                    let mut k = Known::default();
                    for e in elements(arg.and_then(|a| a.member("seen"))) {
                        let e = Some(e);
                        k.seen.entry(text_of(at(e, 0))).or_default().insert(text_of(at(e, 1)), integer(at(e, 2)) as u64);
                    }
                    for e in elements(arg.and_then(|a| a.member("unkeyed"))) {
                        k.unkeyed.insert(text_of(at(Some(e), 0)), integer(at(Some(e), 1)) as u64);
                    }
                    k.added = repositories_of(arg.and_then(|a| a.member("added")));
                    for e in elements(arg.and_then(|a| a.member("enabled"))) {
                        k.enabled.insert(text_of(at(Some(e), 0)), at(Some(e), 1) == Some(&Value::Bool(true)));
                    }
                    packages::write_known(&k)?;
                    s("written".into())
                }
                "see" => {
                    packages::see(&text_of(at(arg, 0)), &text_of(at(arg, 1)), integer(at(arg, 2)) as u64, &strings_of(at(arg, 3)))?;
                    s("ok".into())
                }
                "listed" => {
                    let mut shipped = repositories_of(at(arg, 0));
                    shipped.insert(0, packages::official());
                    s(packages::listed(shipped, at(arg, 1) == Some(&Value::Bool(true)))?.iter().map(|r| format!("\n{}", repository_dump(r))).collect())
                }
                "checked" => {
                    let given = text_of(at(arg, 0));
                    let mut r = Repository { address: given.clone(), name: text_of(at(arg, 1)), key: text_of(at(arg, 2)), origin: "x".into(), enabled: false };
                    let origin = text_of(at(arg, 3));
                    // /a is no full path on Windows (refused); a full path as long is read in its place, and dumped as given.
                    if cfg!(windows) && given.starts_with('/') {
                        assert!(packages::checked(&r, &origin).is_err(), "a folder without its drive was taken: {given:.100}");
                        r.address = format!("C:/{}", given.get(if given.len() > 3 { 3 } else { 1 }..).unwrap_or_default()); // a short one whole, with the control character it may be refused for
                    }
                    let mut got = packages::checked(&r, &origin)?;
                    if got.address == r.address {
                        got.address = given;
                    }
                    s(repository_dump(&got))
                }
                "address" => {
                    let a = text_of(arg);
                    s(format!("{}{}", packages::address_of(&a), if packages::web(&a) { " web" } else { "" }))
                }
                "knownAs" => {
                    let known = repositories_of(at(arg, 0));
                    s(packages::known_as(&known, &text_of(at(arg, 1)), &text_of(at(arg, 2))).map_or("none".into(), repository_dump))
                }
                "recorded" => s(packages::recorded_keys(&repositories_of(at(arg, 0)), &repositories_of(at(arg, 1)), &text_of(at(arg, 2)), Path::new(&text_of(at(arg, 3)))).join(",")),
                "keep" => {
                    let index = Index { root_key: text_of(at(arg, 0)), repository: text_of(at(arg, 1)), revocations_json: text_of(at(arg, 2)).into_bytes(), ..Index::default() };
                    packages::keep_revocations(&index)?;
                    s("kept".into())
                }
                "kept" => {
                    let mut dumps: Vec<String> = packages::kept_revocations(&text_of(arg))?.iter().map(revocations_dump).collect();
                    dumps.sort();
                    s(dumps.iter().map(|d| format!("\n{d}")).collect())
                }
                "keepMirrors" => {
                    packages::keep_mirrors(repositories_of(at(arg, 0)).first().unwrap(), &strings_of(at(arg, 1)))?;
                    s("kept".into())
                }
                "keptMirrors" => s(packages::kept_mirrors(repositories_of(arg).first().unwrap())?.join(",")),
                "withdrawal" => {
                    let member = |k: &str| arg.and_then(|a| a.member(k));
                    let lists_of = |k: &str| elements(member(k)).iter().map(|r| repository::revocations(text_of(Some(r)).as_bytes())).collect::<Result<Vec<_>, _>>();
                    let lists = Lists { own: lists_of("own")?, official: lists_of("official")?, own_name: text_of(member("ownName")), official_name: text_of(member("officialName")) };
                    let (id, version) = (text_of(member("id")), text_of(member("version")));
                    let w = packages::withdrawal(&lists, &id, &version, &strings_of(member("signers")), &strings_of(member("builds")));
                    let saying = if w.reason.is_empty() { String::new() } else { format!(" {}", packages::withdrawn_saying(&id, &version, &w)) };
                    s(format!("{}{}{}{saying}", quote(&w.repository), quote(&w.reason), quote(&w.date)))
                }
                _ => panic!("no repositories step {name}"),
            }
        }));
        out.push(b'\n');
    }
    placeless_bytes(scratch, out)
}

fn preinstalled_run(input: &[u8], scratch: &Path) -> Vec<u8> {
    let home = Home::new(scratch);
    let file = home.path.join("preinstalled.json");
    put(&file, input);
    let mut o = attempt(|| {
        let r = preinstall::read_record()?;
        let mut o = String::from("releases:");
        for x in &r.releases {
            o += &format!(" {}", quote(x));
        }
        o += "\npackages:";
        for p in &r.packages {
            o += &format!(" {}{}{}", quote(&p.id), quote(&p.version), quote(&p.release));
        }
        Ok(o)
    })
    .into_bytes();
    o.extend(b"\nnew: ");
    o.extend(attempt_bytes(|| {
        preinstall::remember_preinstalled("org.example.new", "2.0", "2026.12")?;
        slurp(&file)
    }));
    o.extend(b"again: ");
    o.extend(attempt_bytes(|| {
        preinstall::remember_preinstalled("org.example.piano", "9", "2027.01")?;
        slurp(&file)
    }));
    placeless_bytes(scratch, o)
}

fn journal_dump(j: &Journal) -> String {
    let mut o = format!(
        "{}{}{}{}{}{}{}\nitems:",
        quote(&j.move_id),
        quote(&j.date),
        quote(&j.state),
        quote(&j.plugin.format),
        quote(&j.plugin.id),
        quote(&j.plugin.version),
        quote(&j.to)
    );
    for i in &j.items {
        o += &format!(" {}{}{}{}", quote(&i.id), quote(&i.kind), quote(&i.revision), quote(&i.path));
    }
    o += "\nundoing:";
    for u in &j.undoing {
        o += &format!(" {}", quote(u));
    }
    o
}

fn journal_run(input: &[u8], scratch: &Path) -> Vec<u8> {
    let home = Home::new(scratch);
    let file = home.path.join("Moves/m1/move.json");
    put(&file, input);
    placeless_bytes(
        scratch,
        attempt_bytes(|| {
            let j = versions::read_journal("m1")?;
            versions::write_journal(&j)?;
            let mut o = format!("{}\n", journal_dump(&j)).into_bytes();
            o.extend(slurp(&file)?);
            Ok(o)
        }),
    )
}

fn moves_run(input: &[u8], scratch: &Path) -> Vec<u8> {
    let d = json::parse(input).expect("a moves case that is not JSON");
    let home = Home::new(scratch);
    for f in elements(d.member("files")) {
        let f = Some(f);
        let rel = text_of(at(f, 0));
        if rel.ends_with('/') {
            std::fs::create_dir_all(home.path.join(rel)).unwrap();
        } else {
            let mut bytes = text_of(at(f, 1)).into_bytes();
            bytes.extend(std::iter::repeat_n(b' ', integer(at(f, 2)) as usize));
            put(&home.path.join(rel), &bytes);
        }
    }
    let mut out = Vec::new();
    for step in elements(d.member("steps")) {
        let (name, arg) = step_of(step);
        out.extend(format!("{name}: ").into_bytes());
        out.extend(attempt_bytes(|| {
            let s = |t: String| Ok(t.into_bytes());
            match name.as_str() {
                "tree" => Ok(tree(&home.path)),
                "read" => s(journal_dump(&versions::read_journal(&text_of(arg))?)),
                "swap" | "undo" => {
                    let mut j = versions::read_journal(&text_of(arg))?;
                    let done = if name == "swap" { versions::settle_swap(&mut j)? } else { versions::settle_undo(&mut j)? };
                    s(format!("[{}] {}", done.into_iter().collect::<Vec<_>>().join(","), journal_dump(&j)))
                }
                "removeDir" => {
                    versions::remove_move_dir(&home.path.join(text_of(arg)));
                    s("removed".into())
                }
                "inside" => s(versions::inside_data(Path::new(&text_of(arg).replace("<home>", &home.path.display().to_string())))),
                "mode" => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(home.path.join(text_of(at(arg, 0))), std::fs::Permissions::from_mode(integer(at(arg, 1)) as u32)).unwrap();
                    }
                    s("set".into())
                }
                "lock" => {
                    // Held, then not while another open file holds .moves.lock, then held again.
                    let held = |l: &versions::MovesLock| if l.held() { "held" } else { "free" };
                    let mut l = held(&versions::MovesLock::new()?).to_owned();
                    let other = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(home.path.join(".moves.lock")).unwrap();
                    if text_of(arg) == "shared" { other.try_lock_shared() } else { other.try_lock() }.expect("cannot hold the lock");
                    {
                        let lock = versions::MovesLock::new()?;
                        l += &format!(" {}", held(&lock));
                        if let Err(e) = lock.require() {
                            l += &format!(" {e}");
                        }
                    }
                    drop(other);
                    l += &format!(" {}", held(&versions::MovesLock::new()?));
                    s(l)
                }
                _ => panic!("no moves step {name}"),
            }
        }));
        out.push(b'\n');
    }
    // A rename's filesystem_error, as libc++ (macOS) and libstdc++ word it, written one way so every runner records the
    // same: its paths left out.
    let out = replace_bytes(&out, b"filesystem error: in rename: ", b"rename: ");
    let out = replace_bytes(&out, b"filesystem error: cannot rename: ", b"rename: ");
    let mut text = String::from_utf8_lossy(&out).into_owned();
    let mut at = 0;
    while let Some(found) = text[at..].find("rename: ") {
        at += found + 1;
        let line = text[at..].find('\n').map_or(text.len(), |n| at + n);
        if let Some(paths) = text[at..line].find(" [") {
            text.replace_range(at + paths..line, "");
        }
    }
    if cfg!(windows) {
        // Windows' own text for a folder that is not there.
        let missing = std::io::Error::from_raw_os_error(3).to_string(); // ERROR_PATH_NOT_FOUND
        let missing = missing.rsplit_once(" (os error ").unwrap().0;
        text = text.replace(&format!("rename: {missing}\n"), "rename: No such file or directory\n");
        // Windows' listed difference: a folder's mode does not keep what it holds from being found, so those paths are inside.
        if text == "mode: set\ninside: Locked/A\ninside: Locked/A/missing\ninside: Locked\nmode: set\ninside: Locked/A\n" {
            text = "mode: set\ninside: \ninside: \ninside: Locked\nmode: set\ninside: Locked/A\n".into();
        }
    }
    placeless_bytes(scratch, text.into_bytes())
}

fn claim_run(format: &str, input: &[u8], scratch: &Path) -> Vec<u8> {
    use oscairn_package::rules::{platform, plugin_folder_name};
    let home = Home::new(scratch);
    let publisher = seed_key(scratch, "publisher", ROOT_SEED);
    let other = seed_key(scratch, "other", OTHER_SEED);
    let store = |version: &str| home.path.join("Plugins/clap").join(plugin_folder_name("org.example.synth", version));
    let build = |version: &str, for_platform: &str, bundle: &str, by: Option<&oscairn_control::files::signing::Key>, signed_version: &str| {
        let file = store(version).join(for_platform).join(bundle);
        put(&file, format!("the build of {version} {bundle}").as_bytes());
        if let Some(by) = by {
            let digest = oscairn_package::write::bundle_digest(&file).unwrap();
            let s = by.sign(&build_message("clap", "org.example.synth", signed_version, for_platform, &digest));
            write_signatures(Path::new(&format!("{}.sig", file.display())), &[s]).unwrap();
        }
    };
    let here = platform();
    build("1.1", &here, if format == "notBundle" { "Synth.vst3" } else { "Synth.clap" }, Some(&publisher), if format == "misigned" { "1.2" } else { "1.1" });
    if format == "elsewhere" {
        build("1.0", &other_platform(), "Synth.clap", Some(&publisher), "1.0");
    } else if format != "alone" {
        build("1.0", &here, "Synth.clap", Some(if format == "other" { &other } else { &publisher }), "1.0");
    }
    // "beta": versions that are not dotted numbers, signed and claimed as the others are.
    if format == "beta" {
        build("1.1-beta", &here, "Synth.clap", Some(&publisher), "1.1-beta");
        build("1.0-beta", &here, "Synth.clap", Some(&publisher), "1.0-beta");
    }
    std::fs::create_dir_all(store("1.1").join("not-a-platform")).unwrap();
    let claim = replace_bytes(input, b"$KEY", publisher.public_key().as_bytes());
    put(&store("1.1").join("plugin.json"), &claim);
    if format == "beta" {
        put(&store("1.1-beta").join("plugin.json"), &claim);
    }
    let mut o = String::new();
    let trusted: BTreeSet<String> = [publisher.public_key(), other.public_key()].into_iter().collect();
    let plugin = |version: &str| PluginVersion { format: "clap".into(), id: "org.example.synth".into(), version: version.into() };
    for (from, to) in [("1.0", "1.1"), ("1.0.0", "1.1"), ("0.9", "1.1"), ("1.0", "1.1-beta"), ("1.0-beta", "1.1")] {
        o += &format!(
            "{from} to {to}: {}\n",
            attempt(|| Ok(match versions::claim_for(&plugin(from), to, &trusted)? {
                Some(c) => format!("{}{}{}", quote(&c.opens_state_from), quote(&c.sound_changes), if c.key == publisher.public_key() { "publisher".into() } else { quote(&c.key) }),
                None => "none".into(),
            }))
        );
    }
    let only_other: BTreeSet<String> = [other.public_key()].into_iter().collect();
    o += &format!("untrusted: {}\n", attempt(|| Ok(if versions::claim_for(&plugin("1.0"), "1.1", &only_other)?.is_some() { "claim" } else { "none" }.to_owned())));
    for version in ["1.0", "1.1"] {
        for (p, b) in versions::stored_builds("clap", "org.example.synth", version).unwrap() {
            o += &format!("{version} {p} {} {}\n", b.file_name().unwrap().to_string_lossy(), oscairn_package::write::bundle_digest(&b).unwrap());
        }
    }
    let o = o.replace(&here, "$PLATFORM").replace(&other_platform(), "$OTHERPLATFORM");
    placeless_bytes(scratch, o.into_bytes())
}

/// What an extractor answered, for typeManifests()[format], whose text the vectors hold as the seed type<format>.
fn extracted_run(seeds: &HashMap<String, Value>, format: &str, input: &[u8]) -> String {
    let mut manifest = String::new();
    emit(&seeds[&format!("type{format}")], &mut manifest, &mut 0, usize::MAX, -1);
    let t = read_item_type(manifest.as_bytes()).unwrap();
    attempt(|| read_extracted(input, &t).map(|(identity, fields)| format!("{identity}\n{}", fields_json(&fields))))
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// A member as text, or as hex where its name ends in Hex.
fn bytes(line: &Value, name: &str) -> Option<Vec<u8>> {
    match (line.member(name), line.member(&format!("{name}Hex"))) {
        (Some(Value::String(s)), _) => Some(s.clone().into_bytes()),
        (_, Some(Value::String(h))) => Some(unhex(h)),
        _ => None,
    }
}

fn number(line: &Value, name: &str) -> Option<i64> {
    match line.member(name) {
        Some(Value::Number(n)) => n.parse().ok(),
        _ => None,
    }
}

/// The parameter sets the layout cases are read against (layout-params.json, recorded from the UI's lists).
fn layout_params(folder: &Path) -> HashMap<String, Vec<Param>> {
    let doc = json::parse(&std::fs::read(folder.join("layout-params.json")).unwrap()).unwrap();
    let Value::Object(sets) = doc else { panic!("layout-params.json is not an object") };
    let text = |p: &Value, k: &str| match p.member(k) {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let whole = |p: &Value, k: &str| match p.member(k) {
        Some(Value::Number(n)) => n.parse::<u64>().unwrap(),
        _ => 0,
    };
    sets.into_iter()
        .map(|(name, list)| {
            let Value::Array(list) = list else { panic!("{name} is not a list") };
            let ps = list
                .iter()
                .map(|p| Param {
                    id: whole(p, "id") as u32,
                    name: text(p, "name"),
                    module: text(p, "module"),
                    field: text(p, "field"),
                    index: whole(p, "index"),
                    stepped: p.member("stepped") == Some(&Value::Bool(true)),
                    view: whole(p, "view"),
                    hidden: false,
                })
                .collect();
            (name, ps)
        })
        .collect()
}

/// Whether some object in `v` has a key twice.
fn key_twice(v: &Value) -> bool {
    match v {
        Value::Array(items) => items.iter().any(key_twice),
        Value::Object(members) => members.iter().enumerate().any(|(i, (k, _))| members[..i].iter().any(|(j, _)| j == k)) || members.iter().any(|(_, v)| key_twice(v)),
        _ => false,
    }
}

/// What the UI draws of each layout case (oscairn_layout::read), against what the UI's own reader drew before the
/// shared one (layouts-drawn.txt, recorded from the UI's own reader, ui/src/plugin_layout.rs at 26056f21). Equal wherever both draw. The
/// listed differences, counted: a key given twice (the first counts now, as the check reads it; serde_json took the
/// last); files the check refuses that the old reader drew; and files the check passes that the old reader refused.
fn layouts_drawn(folder: &Path, cases: &[(String, Vec<u8>)], sets: &HashMap<String, Vec<Param>>) -> (usize, usize, usize, Vec<String>) {
    let recorded: Vec<Value> = std::fs::read(folder.join("layouts-drawn.txt")).unwrap().split(|&b| b == b'\n').filter(|l| !l.is_empty()).map(|l| json::parse(l).unwrap()).collect();
    assert_eq!(recorded.len(), cases.len(), "layouts-drawn.txt has a line per layout case");
    let drawn = |n: usize| -> String {
        match (recorded[n].member("drawn"), recorded[n].member("same")) {
            (Some(Value::String(d)), _) => d.clone(),
            (_, Some(Value::Number(k))) => match recorded[k.parse::<usize>().unwrap()].member("drawn") {
                Some(Value::String(d)) => d.clone(),
                _ => panic!("case {n}: no drawing to be the same as"),
            },
            _ => panic!("case {n}: nothing recorded"),
        }
    };
    let (mut twice, mut refused_now, mut drawn_now, mut failures) = (0, 0, 0, Vec::new());
    for (n, (set, input)) in cases.iter().enumerate() {
        let old = drawn(n);
        let new = oscairn_layout::read(input, "layout.json", &sets[set]);
        if old == "version 2" {
            // Format version 2's cases (#623), recorded after the old reader was gone: the check's answer is files.txt's.
            continue;
        }
        if old == "unread" {
            // Not UTF-8: the UI reads files as text, so neither reader ever sees it; the check refuses it.
            assert!(new.is_err(), "case {n}: text that is not UTF-8 was read");
            continue;
        }
        match (old == "refused", new) {
            (true, Err(_)) => {}
            (true, Ok(_)) => drawn_now += 1,
            (false, Err(_)) => refused_now += 1,
            (false, Ok(mut l)) => {
                // What version 2 added is empty in every file the old reader drew (no nested pages, no tabs block, no widgets, no
                // selections), and so is what came after it: item pickers (RFC 0052), learn and keyboards (#531), knobs (#473), jacks and LEDs (#906). The `palette`,
                // which such a file may have, the old reader did not keep (#624).
                l.palette.clear();
                let new = format!("{l:?}").replace(", tab: None", "").replace(", tabs: [], groups: []", "").replace(", widgets: []", "").replace(", places: [-1, -1, -1]", "").replace(", selections: []", "").replace(", pickers: []", "").replace(", learn: false", "").replace(", keyboards: 0", "").replace(", knobs: []", "").replace(", leds: []", "").replace(", jacks: []", "").replace(", palette: []", "").replace(" }, None)", " })");
                if new == old {
                    continue;
                }
                if json::parse(input).is_some_and(|v| key_twice(&v)) {
                    twice += 1;
                    continue;
                }
                failures.push(format!("case {n} ({set}): {}\n  old: {old}\n  new: {new}", String::from_utf8_lossy(&input[..input.len().min(300)])));
            }
        }
    }
    (twice, refused_now, drawn_now, failures)
}

#[test]
fn the_rust_readers_give_what_the_cpp_recorded() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/vectors/files.txt");
    let all = std::fs::read(&file).unwrap();
    let scratch = std::env::temp_dir().join(format!("oscairn-files-vectors-rust-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let mut seeds: HashMap<String, Value> = HashMap::new();
    let sets = layout_params(file.parent().unwrap());
    let mut layouts: Vec<(String, Vec<u8>)> = Vec::new();
    let (mut cases, mut split, mut small_order, mut not_utf8_rows, mut failures) = (0, 0, 0, 0, Vec::new());
    for (n, line) in all.split(|&b| b == b'\n').enumerate().filter(|(_, l)| !l.is_empty()) {
        assert!(json::preflight(line, 8).is_none(), "line {} is not JSON", n + 1);
        let line = json::parse(line).unwrap_or_else(|| panic!("line {} is not JSON", n + 1));
        if let Some(Value::String(name)) = line.member("seed").filter(|_| line.member("op").is_none()) {
            seeds.insert(name.clone(), json::parse(&bytes(&line, "in").unwrap()).unwrap());
            continue;
        }
        let Some(Value::String(op)) = line.member("op") else { panic!("line {} has no op", n + 1) };
        let format = match line.member("format") {
            Some(Value::String(f)) => f.as_str(),
            _ => "",
        };
        let mut input = match (line.member("seed"), number(&line, "target"), number(&line, "change")) {
            (Some(Value::String(seed)), Some(target), Some(change)) => {
                let mut text = String::new();
                emit(&seeds[seed], &mut text, &mut 0, target as usize, change);
                text.into_bytes()
            }
            _ => bytes(&line, "in").unwrap(),
        };
        input.extend(std::iter::repeat_n(b' ', number(&line, "pad").unwrap_or(0) as usize));
        let need_id = line.member("needId") != Some(&Value::Bool(false));
        let start = std::time::Instant::now();
        let got = match op.as_str() {
            "library" => library_run(&input, &scratch),
            "known" => known_run(&input, &scratch),
            "repositories" => repositories_run(&input, &scratch),
            "preinstalled" => preinstalled_run(&input, &scratch),
            "journal" => journal_run(&input, &scratch),
            "moves" => moves_run(&input, &scratch),
            "claim" => claim_run(format, &input, &scratch),
            "extracted" => extracted_run(&seeds, format, &input).into_bytes(),
            "layout" => {
                layouts.push((format.to_owned(), input.clone()));
                oscairn_layout::check(&input, "layout.json", &sets[format]).err().unwrap_or_default().into_bytes()
            }
            _ => run(op, format, need_id, &input, &scratch).into_bytes(),
        };
        cases += 1;
        // repositories.json within a bound, however hostile, as the C++'s (#685): a known case writes one small file and
        // reads it, so its time is the readers'. Others, which set up many files, are not timed.
        if op == "known" && start.elapsed() > std::time::Duration::from_secs(10) {
            failures.push(format!("line {}: {op} took {:?}, longer than 10 s", n + 1, start.elapsed()));
        }
        let mut recorded = bytes(&line, "out").unwrap_or_default();
        // The library's listed difference: index rows whose name is text that is not UTF-8, or a blob, which the library
        // never writes (it reads only UTF-8 documents, and writes text). The C++ takes their bytes as the item's name; the
        // Rust refuses the rows and reads the items' files again, as for any other row the library could not have written.
        if op == "library" && std::str::from_utf8(&recorded).is_err() {
            let has = |text: &[u8], what: &[u8]| text.windows(what.len()).any(|w| w == what);
            assert!(has(&recorded, b"\"name\":\"N\xff\",\"description\":\"\""), "line {}: the C++ took the row not UTF-8", n + 1);
            assert!(has(&recorded, b"\"name\":\"N\",\"description\":\"\""), "line {}: the C++ took the blob", n + 1);
            assert!(has(&got, b"\"name\":\"File 0\",\"description\":\"About File 0\""), "line {}: the Rust read the first file", n + 1);
            assert!(has(&got, b"\"name\":\"File 1\",\"description\":\"About File 1\""), "line {}: the Rust read the second file", n + 1);
            not_utf8_rows += 1;
            continue;
        }
        if let Err(e) = std::str::from_utf8(&recorded) {
            // The one listed difference: a version 1 setlist's name cut at 256 bytes, which the C++
            // cuts at the byte, splitting a character (and its own reader then refuses the setlist it
            // wrote); the Rust cuts the character whole.
            assert_eq!(op, "setlist1", "line {}: the C++'s output is not UTF-8 at {}", n + 1, e.valid_up_to());
            recorded = String::from_utf8_lossy(&recorded).replace('\u{fffd}', "").into_bytes();
            split += 1;
        }
        // The other listed difference: a signature by a small-order key (the identity point here, in any encoding, with R
        // the identity in any encoding), which no honest signer makes and which Monocypher takes for any message; the
        // Rust (ed25519-dalek's verify_strict) refuses it, the stricter answer.
        if op == "verify" && SMALL_ORDER_KEYS.iter().any(|k| input.starts_with(k.as_bytes())) && recorded == b"1" && got == b"0" {
            small_order += 1;
            continue;
        }
        if got != recorded {
            failures.push(format!(
                "line {}: {op}\n  in:       {}\n  recorded: {}\n  Rust:     {}",
                n + 1,
                String::from_utf8_lossy(&input[..input.len().min(400)]),
                String::from_utf8_lossy(&recorded),
                String::from_utf8_lossy(&got)
            ));
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    let (twice, refused_now, drawn_now, drawn_failures) = layouts_drawn(file.parent().unwrap(), &layouts, &sets);
    assert!(drawn_failures.is_empty(), "{} layouts draw otherwise than before:\n{}", drawn_failures.len(), drawn_failures.iter().take(8).cloned().collect::<Vec<_>>().join("\n"));
    // The listed differences of what the UI draws (each kind in the pull request, #23): the check refuses what the old
    // reader drew (a field the format does not define, a value of the wrong type, a row a table lacks, a key given twice
    // since #722); the check passes what it refused (an empty page, a detail before its table, 1.0, 1e0, -0, "", " 0"
    // read as whole numbers, a version 2 file since version 2 came in, #623).
    assert_eq!((twice, refused_now, drawn_now), (0, 782, 20), "the layouts drawn otherwise, by kind");
    assert_eq!(split, 4, "the names the C++ splits");
    assert_eq!(small_order, 6, "the signatures by a small-order key the C++ takes");
    assert_eq!(not_utf8_rows, 1, "the index rows not UTF-8 the C++ takes");
    assert!(cases > 2000, "only {cases} cases in {}", file.display());
    assert!(
        failures.is_empty(),
        "{} of {cases} cases differ from the C++:\n{}",
        failures.len(),
        failures.iter().take(8).cloned().collect::<Vec<_>>().join("\n")
    );
}
