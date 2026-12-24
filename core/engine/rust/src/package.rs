// SPDX-License-Identifier: AGPL-3.0-or-later
//! The package reader (core/package/rust, RFC 0050's format 4) for the C++ installer, behind one C
//! call: a JSON request in, a JSON answer out (core/control/src/package4.cpp). Requests:
//! - `{"op":"open","container"}`: the manifest's exact text, its SHA-256, the publisher's signature,
//!   which verifies over it, and `here`, whether each part's listing is in the container; `notContainer` beside the error when the file or folder is not a format 4
//!   container at all, or its manifest's format is not `oscairn.package` (a version 3 archive or package folder).
//! - `{"op":"missing","container","stores","trees","platform","optional","skip"}`: the blobs a download must still
//!   fetch (read::missing), each `{sha256,size}`.
//! - `{"op":"read","container","stores","trees","into","platform","optional","skip","keep","room"}`: everything checked
//!   and, when it fits the bytes free (`room`, read from the file system without it), staged into `into`, one folder per part, each part's root and files (path and SHA-256);
//!   each listing read is kept in `keep` as `<sha256>.json` (RFC 0050, "Chunks").
//!
//! - `{"op":"write",...}`: writes a package (write_package below), for exports.
//!
//! Any refusal is `{"error":"<why>"}`. Packages are untrusted; the reader checks them.
use oscairn_package::container::Container;
use oscairn_package::manifest::Kind;
use oscairn_package::read::{missing, read, read_manifest, PartState, Selection, SkipPart};
use serde_json::{json, Value};
use std::ffi::{c_char, c_int, CStr, CString};
use std::path::{Path, PathBuf};

fn container(r: &Value) -> Result<Container, String> {
    let path = r["container"].as_str().ok_or("no container")?;
    let mut c = Container::open(Path::new(path)).map_err(|e| e.to_string())?;
    // A version 3 package folder opens as a container too: its manifest's format says which it is.
    if serde_json::from_slice::<Value>(c.manifest()).ok().and_then(|m| m.get("format").cloned()) != Some(json!("oscairn.package")) {
        return Err("not a package of format 4".to_owned());
    }
    for store in r["stores"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        c = c.with_store(PathBuf::from(store));
    }
    for tree in r["trees"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        c = c.with_tree(PathBuf::from(tree));
    }
    Ok(c)
}

fn kind_of(name: &str) -> Option<Kind> {
    match name {
        "build" => Some(Kind::Build),
        "assets" => Some(Kind::Assets),
        "library" => Some(Kind::Library),
        "licenses" => Some(Kind::Licenses),
        "app" => Some(Kind::App),
        _ => None,
    }
}

fn selection(r: &Value) -> Selection {
    Selection {
        platform: r["platform"].as_str().map(str::to_owned),
        optional: r["optional"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
        skip: r["skip"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| {
                Some(SkipPart {
                    kind: kind_of(x["kind"].as_str()?)?,
                    id: x["id"].as_str().unwrap_or_default().to_owned(),
                    version: x["version"].as_str().unwrap_or_default().to_owned(),
                    platform: x["platform"].as_str().unwrap_or_default().to_owned(),
                    listing: x["listing"].as_str()?.to_owned(),
                    builds: x["builds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|b| Some((b[0].as_str()?.to_owned(), b[1].as_str()?.to_owned(), b[2].as_str()?.to_owned())))
                        .collect::<Option<_>>()?,
                })
            })
            .collect(),
        room: r["room"].as_u64(),
    }
}

fn signature(c: &Container) -> Result<Value, String> {
    let (_, signature) = read_manifest(c).map_err(|e| e.to_string())?;
    Ok(signature.map_or(Value::Null, |s| json!({"key": s.key, "signature": s.signature})))
}

/// `{"op":"write","out","manifest","folders","seed"}`: a new package at `out` (write::write), each part of the manifest
/// (its text; listings, installed bytes and build digests are filled in) from the folder at the same index, signed by
/// the key with this seed (64 hex digits) when given. Answers `{"manifest"}`, the manifest written.
fn write_package(r: &Value) -> Result<Value, String> {
    use oscairn_package::manifest::Manifest;
    let text = r["manifest"].as_str().ok_or("no manifest")?;
    let m = Manifest::parse(text.as_bytes()).map_err(|e| e.to_string())?;
    let folders: Vec<PathBuf> = r["folders"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect();
    let key = r["seed"]
        .as_str()
        .map(|s| oscairn_package::signing::unhex::<32>(s).map(|seed| oscairn_package::signing::Key::from_seed(&seed)).ok_or("a key's seed is 64 hex digits"))
        .transpose()?;
    let out = PathBuf::from(r["out"].as_str().ok_or("no file to write")?);
    let manifest = oscairn_package::write::write(&out, &m, &folders, key.as_ref()).map_err(|e| e.to_string())?;
    Ok(json!({"manifest": String::from_utf8_lossy(&manifest)}))
}

fn answer(r: &Value) -> Result<Value, Value> {
    if r["op"] == "write" {
        return write_package(r).map_err(|e| json!({"error": e}));
    }
    if r["op"] == "sign" {
        // `{"op":"sign","container","seed"}`: a `.olib` signed whole again (write::sign_again).
        let seed = r["seed"].as_str().and_then(oscairn_package::signing::unhex::<32>).ok_or_else(|| json!({"error": "a key's seed is 64 hex digits"}))?;
        let path = PathBuf::from(r["container"].as_str().unwrap_or_default());
        return oscairn_package::write::sign_again(&path, &oscairn_package::signing::Key::from_seed(&seed)).map(|_| json!({})).map_err(|e| json!({"error": e.to_string()}));
    }
    // Not a container of this format at all (a version 3 archive or folder): its entries or its manifest's format say so.
    // Any other refusal is a package of this format that does not hold.
    let c = container(r).map_err(|e| json!({"error": e, "notContainer": e.contains("an entry that is not library.json") || e.contains("not a package of format 4")}))?;
    answer_from(r, &c).map_err(|e| json!({"error": e}))
}

fn answer_from(r: &Value, c: &Container) -> Result<Value, String> {
    let manifest = String::from_utf8(c.manifest().to_vec()).map_err(|_| "the manifest is not UTF-8".to_owned())?;
    match r["op"].as_str() {
        Some("open") => {
            let (m, _) = read_manifest(c).map_err(|e| e.to_string())?;
            let here: Vec<bool> = m.parts.iter().map(|p| c.has(&p.listing)).collect();
            Ok(json!({"manifest": manifest, "sha256": oscairn_package::sha256(c.manifest()), "signature": signature(c)?, "here": here}))
        }
        Some("missing") => {
            let blobs = missing(c, &selection(r)).map_err(|e| e.to_string())?;
            Ok(json!({"blobs": blobs.into_iter().map(|(sha256, size)| json!({"sha256": sha256, "size": size})).collect::<Vec<_>>()}))
        }
        Some("read") => {
            let into = PathBuf::from(r["into"].as_str().ok_or("no folder to stage into")?);
            let p = read(c, &into, &selection(r)).map_err(|e| e.to_string())?;
            let keep = r["keep"].as_str().map(PathBuf::from);
            let mut parts = Vec::new();
            for (part, state) in p.manifest.parts.iter().zip(&p.parts) {
                let PartState::Read { listing, root } = state else {
                    parts.push(Value::Null);
                    continue;
                };
                if let Some(keep) = &keep {
                    let bytes = c.blob_bytes(&part.listing, part.listing_size).map_err(|e| e.to_string())?;
                    std::fs::create_dir_all(keep).and_then(|_| std::fs::write(keep.join(format!("{}.json", part.listing)), bytes)).map_err(|e| format!("{}: {e}", keep.display()))?;
                }
                let files: Vec<Value> = listing.files.iter().map(|f| json!([f.path, f.sha256])).collect();
                parts.push(json!({"root": root.to_string_lossy(), "files": files}));
            }
            Ok(json!({"manifest": manifest, "sha256": p.manifest_sha256, "signature": signature(c)?, "parts": parts}))
        }
        _ => Err("unknown request".to_owned()),
    }
}

/// # Safety
/// `request` is a NUL-terminated string. The answer is freed with rust_package_free.
#[no_mangle]
pub unsafe extern "C" fn rust_package_call(request: *const c_char) -> *mut c_char {
    // SAFETY: the caller's contract: a NUL-terminated string, alive for the call.
    let request = unsafe { CStr::from_ptr(request) };
    let out = serde_json::from_slice::<Value>(request.to_bytes()).map_err(|e| json!({"error": e.to_string()})).and_then(|r| answer(&r)).unwrap_or_else(|e| e);
    // JSON escapes any NUL in a string, so the text holds none.
    CString::new(out.to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// # Safety
/// `answer` came from rust_package_call, or is null, and is not used again.
#[no_mangle]
pub unsafe extern "C" fn rust_package_free(answer: *mut c_char) {
    if !answer.is_null() {
        // SAFETY: the string rust_package_call made, handed back once.
        drop(unsafe { CString::from_raw(answer) });
    }
}

/// `oscairn-plugin-scan --extract <extractor> <file>` (core/plugin-host/src/scan.cpp): the file's metadata on stdout
/// (oscairn_package::extract), or why it cannot be read on stderr. The helper's exit code.
///
/// # Safety
/// Both are NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn rust_extract(extractor: *const c_char, file: *const c_char) -> c_int {
    use std::io::Write;
    // SAFETY: the caller's contract: NUL-terminated strings, alive for the call.
    let (extractor, file) = unsafe { (CStr::from_ptr(extractor), CStr::from_ptr(file)) };
    #[cfg(unix)]
    let file = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(file.to_bytes()); // any bytes are a file's name here
    #[cfg(not(unix))]
    let file = &*file.to_string_lossy();
    let answer = oscairn_package::extract::extract(&extractor.to_string_lossy(), Path::new(file));
    let mut out = std::io::stdout();
    match answer.and_then(|a| out.write_all(&a).and_then(|()| out.flush()).map_err(|e| e.to_string())) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "{e}");
            1
        }
    }
}
