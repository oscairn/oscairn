// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for RFC 0049 stage 4 section 6 slice 6:
//! `library.export` and `library.exportLibrary`.

use oscairn_control::json::{self, quote, Value};
use oscairn_control::{JsonRpc, Session};
use oscairn_package::rules::{platform, plugin_folder_name};
use oscairn_package::{Container, Manifest, Selection};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempHome {
    path: PathBuf,
    prev: Option<std::ffi::OsString>,
}

impl TempHome {
    fn new(label: &str) -> Result<Self, String> {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("oscairn-export-{label}-{}-{n}", std::process::id()));
        if path.exists() {
            fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
        }
        fs::create_dir_all(&path).map_err(|e| e.to_string())?;
        let prev = std::env::var_os("OSCAIRN_DATA_HOME");
        std::env::set_var("OSCAIRN_DATA_HOME", &path);
        Ok(Self { path, prev })
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("OSCAIRN_DATA_HOME", v),
            None => std::env::remove_var("OSCAIRN_DATA_HOME"),
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn call(rpc: &mut JsonRpc, session: &mut Session, method: &str, params: &str) -> Result<Value, String> {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    let reply = rpc.dispatch(session, req.as_bytes()).ok_or("no reply")?;
    json::parse(reply.as_bytes()).ok_or_else(|| format!("invalid reply JSON: {reply}"))
}

fn as_str(v: Option<&Value>) -> Result<&str, String> {
    match v {
        Some(Value::String(s)) => Ok(s),
        other => Err(format!("expected string, got {other:?}")),
    }
}

fn as_i64(v: Option<&Value>) -> Result<i64, String> {
    match v {
        Some(Value::Number(s)) => s.parse::<i64>().map_err(|e| e.to_string()),
        other => Err(format!("expected number, got {other:?}")),
    }
}

fn as_bool(v: Option<&Value>) -> Result<bool, String> {
    match v {
        Some(Value::Bool(b)) => Ok(*b),
        other => Err(format!("expected bool, got {other:?}")),
    }
}

fn as_array(v: Option<&Value>) -> Result<&[Value], String> {
    match v {
        Some(Value::Array(a)) => Ok(a),
        other => Err(format!("expected array, got {other:?}")),
    }
}

fn write_file(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, content).map_err(|e| e.to_string())
}

fn err_code_msg(reply: &Value) -> Result<(i64, &str), String> {
    let err = reply.member("error").ok_or_else(|| format!("expected error, got {reply:?}"))?;
    Ok((as_i64(err.member("code"))?, as_str(err.member("message"))?))
}

fn write_stored_performance(home: &Path, folder_name: &str, id: &str, name: &str, plugin_id: &str, license: Option<&str>, with_layout: bool) -> Result<(), String> {
    let plat = platform();
    let mut nodes_json = String::new();
    let mut lock_json = String::new();
    if !plugin_id.is_empty() {
        let store = home.join("Plugins").join("clap").join(plugin_folder_name(plugin_id, "1.0.0"));
        let lic = license.unwrap_or("MIT");
        write_file(
            &store.join("plugin.json"),
            format!(r#"{{"format":"clap","id":{},"version":"1.0.0","name":"Test Synth","license":{}}}"#, quote(plugin_id), quote(lic)).as_bytes(),
        )?;
        let bundle = store.join(&plat).join("test_synth.clap");
        write_file(&bundle.join("binary"), b"fake-clap-binary")?;
        if with_layout {
            write_file(&store.join(&plat).join("Layouts").join("main.json"), br#"{"controls":[]}"#)?;
        }
        let digest = oscairn_package::write::bundle_digest(&bundle).map_err(|e| e.to_string())?;
        nodes_json = format!(
            r#"{{"key":"node-1","name":"synth","plugin":{{"format":"clap","id":{},"version":"1.0.0","pathHint":{}}},"inputs":[],"outputs":[],"noteInputs":1,"noteOutputs":0,"sound":null}}"#,
            quote(plugin_id),
            quote("/abs/local/path/test_synth.clap")
        );
        lock_json = format!(
            r#"{{"format":"clap","id":{},"version":"1.0.0","platform":{},"sha256":{}}}"#,
            quote(plugin_id),
            quote(&plat),
            quote(&digest)
        );
    }
    let perf_dir = home.join("Performances").join(folder_name);
    let doc = format!(
        r#"{{"format":"oscairn.performance","version":14,"info":{{"id":{},"name":{},"description":"","tags":[],"color":"","revision":"aaaaaaaaaaaaaaaa","parent":"","hash":"{}","origin":null}},"dependencies":{{"items":[]}},"nodes":[{nodes_json}],"parts":[],"lock":{{"plugins":[{lock_json}]}}}}"#,
        quote(id),
        quote(name),
        "0".repeat(64)
    );
    write_file(&perf_dir.join("performance.json"), doc.as_bytes())?;
    if !plugin_id.is_empty() {
        write_file(&perf_dir.join("nodes").join("node-1").join("snapshot"), b"parameters 1\n")?;
    }
    Ok(())
}

#[test]
fn export_item_round_trip_signed_and_preserves_layouts() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("roundtrip")?;
    write_stored_performance(&home.path, "Pad.oscairn", "1111111111111111", "Warm Pad", "org.test.synth", Some("MIT"), true)?;

    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;

    // Create a signing key.
    let key_res = call(&mut rpc, &mut session, "keys.make", r#"{"name":"mine"}"#)?;
    if key_res.member("error").is_some() {
        return Err(format!("keys.make failed: {key_res:?}"));
    }

    let out = home.path.join("pad.olib");
    let res = call(
        &mut rpc,
        &mut session,
        "library.export",
        &format!(r#"{{"id":"1111111111111111","file":{},"sign":{{"key":"mine","items":true,"archive":true}}}}"#, quote(&out.to_string_lossy())),
    )?;
    let result = res.member("result").ok_or_else(|| format!("export failed: {res:?}"))?;
    assert!(as_bool(result.member("exported"))?);
    assert!(as_array(result.member("notes"))?.is_empty());
    assert!(out.is_file());

    // Open and verify the format 4 archive with oscairn-package.
    let container = Container::open(&out).map_err(|e| e.to_string())?;
    let manifest = Manifest::parse(container.manifest()).map_err(|e| e.to_string())?;
    assert_eq!(manifest.id, "1111111111111111");
    assert_eq!(manifest.name, "Warm Pad");
    assert_eq!(manifest.license, "MIT");
    assert!(container.signature().is_some(), "archive signature should be present");

    let lib_part = manifest.parts.iter().find(|p| p.kind == oscairn_package::manifest::Kind::Library).ok_or("missing library part")?;
    assert_eq!(lib_part.items.len(), 1);
    assert_eq!(lib_part.items.first().map(|i| i.signatures.len()), Some(1), "item should be signed");

    // Unpack and verify pathHint was stripped and Layouts/ was preserved beside the build bundle.
    let unpack = home.path.join("unpacked");
    let pkg = oscairn_package::read::read(&container, &unpack, &Selection::default()).map_err(|e| e.to_string())?;
    assert!(pkg.signature.is_some(), "archive signature should verify");
    let find_root = |kind: oscairn_package::manifest::Kind| -> Result<PathBuf, String> {
        for (part, state) in pkg.manifest.parts.iter().zip(&pkg.parts) {
            if part.kind == kind {
                if let oscairn_package::read::PartState::Read { root, .. } = state {
                    return Ok(root.clone());
                }
            }
        }
        Err(format!("missing unpacked part {kind:?}"))
    };
    let unpacked_lib = find_root(oscairn_package::manifest::Kind::Library)?;
    let staged_doc = fs::read_to_string(unpacked_lib.join("Performances/Pad.oscairn/performance.json")).map_err(|e| e.to_string())?;
    assert!(staged_doc.contains(r#""pathHint":"test_synth.clap""#), "pathHint should be stripped to bundle name, got: {staged_doc}");
    assert!(!staged_doc.contains("/abs/local/path/"), "local path must not leak into export");

    let unpacked_build = find_root(oscairn_package::manifest::Kind::Build)?;
    assert!(unpacked_build.join("test_synth.clap/binary").is_file(), "build bundle missing");
    assert!(unpacked_build.join("Layouts/main.json").is_file(), "Layouts/ must be preserved in build part (#753)");

    // Exporting again to the same path must fail.
    let dup = call(
        &mut rpc,
        &mut session,
        "library.export",
        &format!(r#"{{"id":"1111111111111111","file":{}}}"#, quote(&out.to_string_lossy())),
    )?;
    let (code, msg) = err_code_msg(&dup)?;
    assert_eq!(code, -32005);
    assert_eq!(msg, "Performance: the export file has no name or exists already");
    Ok(())
}

#[test]
fn export_refuses_copyleft_build_without_source() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("copyleft")?;
    write_stored_performance(&home.path, "Gpl.oscairn", "2222222222222222", "GPL Pad", "org.test.gpl", Some("GPL-3.0-only"), false)?;

    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;

    let out = home.path.join("gpl.olib");
    let res = call(
        &mut rpc,
        &mut session,
        "library.export",
        &format!(r#"{{"id":"2222222222222222","file":{}}}"#, quote(&out.to_string_lossy())),
    )?;
    let (code, msg) = err_code_msg(&res)?;
    assert_eq!(code, -32005);
    assert!(msg.contains("is under GPL-3.0-only and has no source"), "unexpected message: {msg}");
    assert!(!out.exists());
    Ok(())
}

#[test]
fn export_library_includes_own_items_and_setlists_with_placeholders() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("export-lib")?;
    write_stored_performance(&home.path, "One.oscairn", "3333333333333333", "Song One", "", None, false)?;
    let mut sl = oscairn_control::files::setlist::Setlist::default();
    sl.info.id = "4444444444444444".to_owned();
    sl.info.name = "Gig".to_owned();
    sl.info.revision = "bbbbbbbbbbbbbbbb".to_owned();
    sl.info.hash = "0".repeat(64);
    sl.pages.push(oscairn_control::files::setlist::Page {
        name: "Main".to_owned(),
        slots: vec![
            Some(oscairn_control::files::setlist::Slot { id: "3333333333333333".to_owned(), name: "Song One".to_owned(), color: String::new(), label: String::new() }),
            Some(oscairn_control::files::setlist::Slot { id: "9999999999999999".to_owned(), name: "Missing Song".to_owned(), color: String::new(), label: String::new() }),
        ],
    });
    let setlist_doc = oscairn_control::files::setlist::setlist_json(&sl);
    write_file(&home.path.join("Setlists/Gig.osetlist/setlist.json"), setlist_doc.as_bytes())?;

    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;

    // Missing setlist rejected.
    let bad_sl = call(
        &mut rpc,
        &mut session,
        "library.exportLibrary",
        &format!(r#"{{"file":{},"name":"My Pack","setlists":["nope"]}}"#, quote(&home.path.join("x.olib").to_string_lossy())),
    )?;
    let (code, msg) = err_code_msg(&bad_sl)?;
    assert_eq!(code, -32005);
    assert_eq!(msg, "Performance: no such setlist in the library: nope");

    let out = home.path.join("pack.olib");
    let res = call(
        &mut rpc,
        &mut session,
        "library.exportLibrary",
        &format!(r#"{{"file":{},"name":"My Pack!","setlists":["4444444444444444"]}}"#, quote(&out.to_string_lossy())),
    )?;
    let result = res.member("result").ok_or_else(|| format!("exportLibrary failed: {res:?}"))?;
    assert!(as_bool(result.member("exported"))?);
    let notes = as_array(result.member("notes"))?;
    assert_eq!(notes.len(), 1);
    assert_eq!(as_str(notes.first())?, "Missing Song in Gig is not in the library: it goes as a placeholder");

    let container = Container::open(&out).map_err(|e| e.to_string())?;
    let manifest = Manifest::parse(container.manifest()).map_err(|e| e.to_string())?;
    assert_eq!(manifest.id, "My-Pack-");
    assert_eq!(manifest.name, "My Pack!");
    let lib_part = manifest.parts.iter().find(|p| p.kind == oscairn_package::manifest::Kind::Library).ok_or("missing library part")?;
    assert_eq!(lib_part.items.len(), 2);
    Ok(())
}

#[test]
fn export_rejects_hostile_paths_missing_targets_and_invalid_params() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("errors")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // Missing target item.
    let res = call(&mut rpc, &mut session, "library.export", &format!(r#"{{"id":"missing","file":{}}}"#, quote(&home.path.join("a.olib").to_string_lossy())))?;
    let (code, msg) = err_code_msg(&res)?;
    assert_eq!(code, -32005);
    assert_eq!(msg, "Performance: no such library item");

    // Hostile/empty output paths on exportLibrary.
    let trailing = format!("{}/", home.path.display());
    for bad_file in ["", &trailing, &home.path.to_string_lossy()] {
        let res = call(&mut rpc, &mut session, "library.exportLibrary", &format!(r#"{{"file":{}}}"#, quote(bad_file)))?;
        let (code, msg) = err_code_msg(&res)?;
        assert_eq!(code, -32005);
        assert_eq!(msg, "Performance: the export file has no name or exists already");
    }

    // Invalid signing key name (traversal).
    let res = call(
        &mut rpc,
        &mut session,
        "library.exportLibrary",
        &format!(r#"{{"file":{},"sign":{{"key":"../evil","archive":true}}}}"#, quote(&home.path.join("b.olib").to_string_lossy())),
    )?;
    let (code, msg) = err_code_msg(&res)?;
    assert_eq!(code, -32005);
    assert!(msg.contains("a key's name is letters"), "unexpected: {msg}");

    // Parameter validation (-32602).
    for (method, params, expected_msg) in [
        ("library.export", r#"{}"#, "Expected a string"),
        ("library.export", r#"{"id":"x","file":"y","extra":1}"#, "Unknown or duplicate parameter field"),
        ("library.export", r#"{"id":"x","file":"y","editedSounds":"no"}"#, "Expected a boolean"),
        ("library.export", r#"{"id":"x","file":"y","sign":{"key":"k","bad":1}}"#, "Unknown or duplicate parameter field"),
        ("library.exportLibrary", r#"{}"#, "Expected a string"),
        ("library.exportLibrary", r#"{"file":"y","name":123}"#, "Expected a string"),
        ("library.exportLibrary", r#"{"file":"y","setlists":"nope"}"#, "Expected an array"),
        ("library.exportLibrary", r#"{"file":"y","extra":true}"#, "Unknown or duplicate parameter field"),
    ] {
        let res = call(&mut rpc, &mut session, method, params)?;
        let (code, msg) = err_code_msg(&res)?;
        assert_eq!(code, -32602, "{method} {params}");
        assert_eq!(msg, expected_msg, "{method} {params}");
    }
    Ok(())
}

#[test]
fn export_enforces_app_connection_permissions() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("perms")?;
    let mut session = Session::new(48000.0, 256)?;
    let file = quote(&home.path.join("out.olib").to_string_lossy());

    // Play-only app (bit 1): needs library permission.
    let mut play_only = JsonRpc::new();
    play_only.restrict(1);
    for (method, params) in [
        ("library.export", format!(r#"{{"id":"x","file":{file}}}"#)),
        ("library.exportLibrary", format!(r#"{{"file":{file}}}"#)),
    ] {
        let res = call(&mut play_only, &mut session, method, &params)?;
        let (code, msg) = err_code_msg(&res)?;
        assert_eq!(code, -32008);
        assert_eq!(msg, format!("{method} needs the library permission"));
    }

    // Library-granted app (bit 4): still refused because `file` is a host filesystem path.
    let mut lib_only = JsonRpc::new();
    lib_only.restrict(4);
    for (method, params) in [
        ("library.export", format!(r#"{{"id":"x","file":{file}}}"#)),
        ("library.exportLibrary", format!(r#"{{"file":{file}}}"#)),
    ] {
        let res = call(&mut lib_only, &mut session, method, &params)?;
        let (code, _) = err_code_msg(&res)?;
        assert_eq!(code, -32008, "{method} must reject host filesystem paths for apps");
    }
    Ok(())
}

const MODEL_TYPE: &str = r#"{"format":"oscairn.type","version":1,"id":"org.example.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.example.model"},"storage":"managed","folder":"Items/org.example.model","identity":"id"}"#;

/// RFC 0052: a model library installed as a package leaves it, with its type and license texts.
fn write_model_library(home: &Path) -> Result<(), String> {
    write_file(&home.join("Types/org.example/org.example.model.json"), MODEL_TYPE.as_bytes())?;
    let root = home.join("Libraries/org.example");
    write_file(
        &root.join("library.json"),
        br#"{"id":"org.example","name":"Example","items":[{"kind":"org.example.model","id":"same-id","name":"Alpha","path":"Items/org.example.model/One.omodel","signatures":[]}]}"#,
    )?;
    write_file(
        &root.join("Items/org.example.model/One.omodel/model.json"),
        br#"{"format":"org.example.model","version":1,"info":{"id":"same-id","name":"Alpha","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"claimed","origin":null},"payload":"one"}"#,
    )?;
    write_file(&root.join("Licenses/LICENSE.txt"), b"model terms")
}

/// A Performance whose one node names the model `id` with `sha256`, as its plugin lists it.
fn write_model_performance(home: &Path, folder: &str, id: &str, model: &str, sha256: &str) -> Result<(), String> {
    let doc = format!(
        r#"{{"format":"oscairn.performance","version":14,"info":{{"id":"{id}","name":"Uses {model}","description":"","tags":[],"color":"","revision":"aaaaaaaaaaaaaaaa","parent":"","hash":"{}","origin":null}},"dependencies":{{"items":[{{"type":"org.example.model","id":"{model}","sha256":"{sha256}"}}]}},"nodes":[{{"key":"node-1","name":"organ","plugin":{{"format":"clap","id":"org.test.organ","version":"1.0.0","pathHint":""}},"inputs":[],"outputs":[],"noteInputs":1,"noteOutputs":0,"sound":null,"assets":[{{"library":"","path":"org.example.model:{model}","sha256":"{sha256}","optional":true}}]}}],"parts":[],"lock":{{"plugins":[]}}}}"#,
        "0".repeat(64)
    );
    write_file(&home.join("Performances").join(folder).join("performance.json"), doc.as_bytes())
}

type ItemRef = (String, String, String);

fn missing_items(reply: &Value) -> Result<Vec<ItemRef>, String> {
    let result = reply.member("result").ok_or_else(|| format!("install failed: {reply:?}"))?;
    as_array(result.member("missingItems"))?
        .iter()
        .map(|m| Ok((as_str(m.member("type"))?.to_owned(), as_str(m.member("id"))?.to_owned(), as_str(m.member("sha256"))?.to_owned())))
        .collect()
}

fn notes_of(reply: &Value) -> Result<Vec<String>, String> {
    let result = reply.member("result").ok_or_else(|| format!("export failed: {reply:?}"))?;
    as_array(result.member("notes"))?.iter().map(|n| as_str(Some(n)).map(str::to_owned)).collect()
}

/// Installs `archive` on a fresh home (with the model library first when `with_model`), its missingItems.
fn install_on_fresh_home(label: &str, archive: &Path, with_model: bool, as_library: bool) -> Result<(Vec<ItemRef>, Vec<String>, bool), String> {
    let home = TempHome::new(label)?;
    if with_model {
        write_model_library(&home.path)?;
    }
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
    let reply = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{},"asLibrary":{as_library}}}"#, quote(&archive.to_string_lossy())))?;
    let missing = missing_items(&reply)?;
    let models = call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model"}"#)?;
    let hashes = models
        .member("result")
        .map(|r| as_array(r.member("items")).map(|l| l.iter().filter_map(|i| as_str(i.member("sha256")).ok().map(str::to_owned)).collect()))
        .transpose()?
        .unwrap_or_default();
    // A locked library keeps the license texts its package carried.
    let kept = fs::read_dir(home.path.join("Libraries"))
        .map(|d| d.flatten().any(|e| e.path().join("Licenses/org.example/LICENSE.txt").is_file()))
        .unwrap_or(false);
    Ok((missing, hashes, kept))
}

#[test]
fn exports_carry_named_models_and_installs_list_missing_items() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let out = std::env::temp_dir().join(format!("oscairn-export-models-{}", std::process::id()));
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let (with, gone, changed, absent) = (out.join("with.olib"), out.join("gone.olib"), out.join("changed.olib"), out.join("absent.olib"));
    let (other, unknown) = ("1".repeat(64), "2".repeat(64));
    let hash;
    {
        let home = TempHome::new("models")?;
        write_model_library(&home.path)?;
        let mut session = Session::new(48000.0, 256)?;
        let mut rpc = JsonRpc::new();
        let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
        let listed = call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model"}"#)?;
        let items = as_array(listed.member("result").and_then(|r| r.member("items")))?;
        let [item] = items else { return Err(format!("one model expected: {listed:?}")) };
        assert_eq!(as_str(item.member("library"))?, "org.example");
        hash = as_str(item.member("sha256"))?.to_owned();
        write_model_performance(&home.path, "With.oscairn", "1111111111111111", "same-id", &hash)?;
        write_model_performance(&home.path, "Changed.oscairn", "2222222222222222", "same-id", &other)?;
        write_model_performance(&home.path, "Gone.oscairn", "3333333333333333", "other-id", &unknown)?;
        let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
        let export = |rpc: &mut JsonRpc, session: &mut Session, id: &str, file: &Path| -> Result<Vec<String>, String> {
            notes_of(&call(rpc, session, "library.export", &format!(r#"{{"id":"{id}","file":{}}}"#, quote(&file.to_string_lossy())))?)
        };
        // Step 1: the model goes, its type and its library's license texts with it.
        assert_eq!(export(&mut rpc, &mut session, "1111111111111111", &with)?, ["org.test.organ 1.0.0 was left out: it is not here"]);
        let container = Container::open(&with).map_err(|e| e.to_string())?;
        let manifest = Manifest::parse(container.manifest()).map_err(|e| e.to_string())?;
        let lib_part = manifest.parts.iter().find(|p| p.kind == oscairn_package::manifest::Kind::Library).ok_or("no library part")?;
        let kinds: Vec<(&str, &str, &str)> = lib_part.items.iter().map(|i| (i.kind.as_str(), i.id.as_str(), i.path.as_str())).collect();
        assert_eq!(kinds, [("performance", "1111111111111111", "Performances/With.oscairn"), ("org.example.model", "same-id", "Items/org.example.model/One.omodel")]);
        let unpack = out.join("unpacked");
        let pkg = oscairn_package::read::read(&container, &unpack, &Selection::default()).map_err(|e| e.to_string())?;
        let root_of = |kind| {
            pkg.manifest.parts.iter().zip(&pkg.parts).find_map(|(part, state)| match state {
                oscairn_package::read::PartState::Read { root, .. } if part.kind == kind => Some(root.clone()),
                _ => None,
            })
        };
        let lib = root_of(oscairn_package::manifest::Kind::Library).ok_or("library part not read")?;
        assert!(lib.join("Items/org.example.model/One.omodel/model.json").is_file());
        assert!(lib.join("Types/org.example/org.example.model.json").is_file());
        let licenses = root_of(oscairn_package::manifest::Kind::Licenses).ok_or("no licenses part")?;
        assert_eq!(fs::read_to_string(licenses.join("org.example/LICENSE.txt")).map_err(|e| e.to_string())?, "model terms");
        // Step 3: the installed one goes and is said changed; step 4: said missing, and the export goes on.
        assert_eq!(
            export(&mut rpc, &mut session, "2222222222222222", &changed)?,
            ["Model 'Alpha' has changed since it was saved; this device's goes", "org.test.organ 1.0.0 was left out: it is not here"]
        );
        assert_eq!(
            export(&mut rpc, &mut session, "3333333333333333", &gone)?,
            ["Model 'other-id' is not here: it was left out", "org.test.organ 1.0.0 was left out: it is not here"]
        );
        // Without the model here, the Performance goes alone.
        fs::remove_dir_all(home.path.join("Libraries/org.example/Items/org.example.model")).map_err(|e| e.to_string())?;
        let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
        assert_eq!(
            export(&mut rpc, &mut session, "1111111111111111", &absent)?,
            ["Model 'same-id' is not here: it was left out", "org.test.organ 1.0.0 was left out: it is not here"]
        );
    }
    let model = |id: &str, sha: &str| ("org.example.model".to_owned(), id.to_owned(), sha.to_owned());
    // The archive satisfies what it carries, locked or as the user's own copies; round trip: the same hash here.
    for as_library in [true, false] {
        let (missing, hashes, kept) = install_on_fresh_home("with", &with, false, as_library)?;
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(hashes, std::slice::from_ref(&hash));
        assert_eq!(kept, as_library);
    }
    assert_eq!(install_on_fresh_home("changed", &changed, false, true)?.0, [model("same-id", &other)]);
    assert_eq!(install_on_fresh_home("gone", &gone, false, true)?.0, [model("other-id", &unknown)]);
    // An archive without the model: missing on a device without it, satisfied by a device with it.
    assert_eq!(install_on_fresh_home("absent", &absent, false, true)?.0, [model("same-id", &hash)]);
    assert!(install_on_fresh_home("absent-here", &absent, true, true)?.0.is_empty());
    let _ = fs::remove_dir_all(&out);
    Ok(())
}

// RFC 0048 "Export this Sound" (#406): the part straight to a one-Sound archive, not saved first; a part from a library
// Sound goes as that Sound, so importing it back replaces it rather than adding a copy.
#[test]
fn part_exports_as_one_sound_and_imports_back_as_the_same_sound() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("part-sound")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let made = call(&mut rpc, &mut session, "parts.add", r#"{"name":"Keys"}"#)?;
    let part = as_i64(made.member("result").and_then(|r| r.member("part")))?;
    let _ = call(&mut rpc, &mut session, "graph.commit", "{}")?;
    let sounds = |session: &mut Session, rpc: &mut JsonRpc| -> Result<Vec<String>, String> {
        let _ = call(rpc, session, "library.rescan", "{}")?;
        let q = call(rpc, session, "library.query", r#"{"kind":"sound"}"#)?;
        let items = as_array(q.member("result").and_then(|r| r.member("items")))?;
        items.iter().map(|i| as_str(i.member("id")).map(str::to_owned)).collect()
    };

    // Not saved first: the library stays empty, and the archive holds one Sound named after the part.
    let fresh = home.path.join("keys.olib");
    let res = call(&mut rpc, &mut session, "parts.exportSound", &format!(r#"{{"part":{part},"file":{}}}"#, quote(&fresh.to_string_lossy())))?;
    assert!(as_bool(res.member("result").and_then(|r| r.member("exported")))?, "{res:?}");
    assert!(sounds(&mut session, &mut rpc)?.is_empty(), "exporting saves nothing to the library");
    let manifest = Manifest::parse(Container::open(&fresh).map_err(|e| e.to_string())?.manifest()).map_err(|e| e.to_string())?;
    let lib_part = manifest.parts.iter().find(|p| p.kind == oscairn_package::manifest::Kind::Library).ok_or("missing library part")?;
    assert_eq!(lib_part.items.iter().map(|i| (i.kind.as_str(), i.name.as_str())).collect::<Vec<_>>(), [("sound", "Keys")]);

    // From a library Sound: the same ID, and installing it back leaves one Sound, not two.
    let saved = call(&mut rpc, &mut session, "parts.saveSound", &format!(r#"{{"part":{part},"name":"Warm Keys","new":true}}"#))?;
    let id = as_str(saved.member("result").and_then(|r| r.member("id")))?.to_owned();
    let out = home.path.join("warm.olib");
    let res = call(&mut rpc, &mut session, "parts.exportSound", &format!(r#"{{"part":{part},"file":{},"samples":false}}"#, quote(&out.to_string_lossy())))?;
    assert!(res.member("result").is_some(), "{res:?}");
    let manifest = Manifest::parse(Container::open(&out).map_err(|e| e.to_string())?.manifest()).map_err(|e| e.to_string())?;
    assert_eq!(manifest.id, id, "the exported Sound keeps the library Sound's ID");
    let installed = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{}}}"#, quote(&out.to_string_lossy())))?;
    assert!(installed.member("result").is_some(), "{installed:?}");
    assert_eq!(sounds(&mut session, &mut rpc)?, [id], "one Sound after importing it back");

    // Hostile or wrong input: refused, nothing written.
    let dup = call(&mut rpc, &mut session, "parts.exportSound", &format!(r#"{{"part":{part},"file":{}}}"#, quote(&out.to_string_lossy())))?;
    assert_eq!(err_code_msg(&dup)?.0, -32005, "an existing file is refused");
    let nope = home.path.join("nope.olib");
    for bad in [format!(r#"{{"part":999999,"file":{}}}"#, quote(&nope.to_string_lossy())), format!(r#"{{"part":{part},"file":{},"extra":1}}"#, quote(&nope.to_string_lossy())), format!(r#"{{"part":-1,"file":{}}}"#, quote(&nope.to_string_lossy()))] {
        assert!(call(&mut rpc, &mut session, "parts.exportSound", &bad)?.member("error").is_some(), "{bad}");
    }
    assert!(!nope.exists());
    Ok(())
}
