// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for RFC 0049 stage 4 section 6 slice 5:
//! library.contents, library.uninstall, packages.removePart, and packages.uninstall.

use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};
use oscairn_package::manifest::Manifest;
use oscairn_package::rules::platform;
use oscairn_package::signing::Key;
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
        let path = std::env::temp_dir().join(format!("oscairn-pkguninst-{label}-{}-{n}", std::process::id()));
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

fn as_u64(v: Option<&Value>) -> Result<u64, String> {
    match v {
        Some(Value::Number(s)) => s.parse::<u64>().map_err(|e| e.to_string()),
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

fn err_code(v: &Value) -> Result<&str, String> {
    match v.member("error").and_then(|e| e.member("code")) {
        Some(Value::Number(s)) => Ok(s),
        other => Err(format!("expected error code, got {other:?} in {v:?}")),
    }
}

fn err_msg(v: &Value) -> Result<&str, String> {
    as_str(v.member("error").and_then(|e| e.member("message")))
}

fn write_file(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, content).map_err(|e| e.to_string())
}

fn saved_model_document(format: &str, version: u32, id: &str, name: &str, kind: &str, item_id: &str, hash: &str) -> String {
    r#"{"format":"@FORMAT@","version":@VERSION@,"info":{"id":"@ID@","name":"@NAME@","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"dependencies":{"items":[{"type":"@KIND@","id":"@ITEM_ID@","sha256":"@HASH@"}]},"nodes":[{"key":"node-1","name":"organ","plugin":{"format":"clap","id":"org.test.organ","version":"1.0.0","pathHint":""},"inputs":[],"outputs":[],"noteInputs":1,"noteOutputs":0,"sound":null,"assets":[{"library":"","path":"@KIND@:@ITEM_ID@","sha256":"@HASH@","optional":true}]}],"parts":[],"lock":{"plugins":[]}}"#
        .replace("@FORMAT@", format)
        .replace("@VERSION@", &version.to_string())
        .replace("@ID@", id)
        .replace("@NAME@", name)
        .replace("@KIND@", kind)
        .replace("@ITEM_ID@", item_id)
        .replace("@HASH@", hash)
}

fn seed_library(home: &Path, id: &str, name: &str) -> Result<(), String> {
    let dir = home.join("Libraries").join(id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_file(&dir.join("library.json"), format!(r#"{{"format":"oscairn.library","version":1,"id":"{id}","name":"{name}"}}"#).as_bytes())
}

fn seed_plugin(home: &Path, format: &str, id: &str, version: &str, name: &str) -> Result<(), String> {
    let folder = home.join("Plugins").join(format).join(oscairn_package::rules::plugin_folder_name(id, version));
    write_file(
        &folder.join("plugin.json"),
        format!(r#"{{"format":"{format}","id":"{id}","version":"{version}","name":"{name}","license":"MIT"}}"#).as_bytes(),
    )?;
    let plat = folder.join(platform());
    let ext = if format == "clap" { "clap" } else { "lv2" };
    write_file(&plat.join(format!("dummy.{ext}")), b"stub")
}

fn seed_app(home: &Path, id: &str, version: &str, name: &str, listing: &str) -> Result<(), String> {
    let folder = home.join("Apps").join(format!("{id}@{version}"));
    write_file(
        &folder.join("installed.json"),
        format!(r#"{{"listing":"{listing}","name":"{name}","installed":100,"key":"","status":"unsigned","permissions":[]}}"#).as_bytes(),
    )?;
    write_file(&folder.join("app.json"), b"{}")
}

fn write_packages_json(home: &Path, packages_array_body: &str) -> Result<(), String> {
    write_file(
        &home.join("packages.json"),
        format!("{{\"format\":\"oscairn.packages\",\"version\":2,\"packages\":[{packages_array_body}]}}\n").as_bytes(),
    )
}

#[test]
fn library_uninstall_and_dependent_refusals() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("lib-uninst")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // Missing library.
    let miss = call(&mut rpc, &mut session, "library.uninstall", r#"{"library":"nope"}"#)?;
    assert_eq!(err_code(&miss)?, "-32005");
    assert_eq!(err_msg(&miss)?, "Performance: no such library installed");

    // Unknown field evenIfUsed rejected on RPC.
    let bad_field = call(&mut rpc, &mut session, "library.uninstall", r#"{"library":"nope","evenIfUsed":true}"#)?;
    assert_eq!(err_code(&bad_field)?, "-32602");

    // Standalone library with no dependents.
    seed_library(&home.path, "solo-lib", "Solo")?;
    let ok = call(&mut rpc, &mut session, "library.uninstall", r#"{"library":"solo-lib"}"#)?;
    assert!(as_bool(ok.member("result").and_then(|r| r.member("accepted")))?);
    assert!(!home.path.join("Libraries/solo-lib").exists());

    // #586: library held by a format 4 package, which is needed by two dependents.
    seed_library(&home.path, "base-lib", "Base")?;
    seed_library(&home.path, "dep-one", "Dep One")?;
    seed_library(&home.path, "dep-two", "Dep Two")?;
    write_packages_json(
        &home.path,
        concat!(
            r#"{"id":"base-pkg","version":"1.0.0","kind":"package","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Base Pkg","#,
            r#""parts":[{"kind":"library","role":"required","id":"base-lib","version":"1.0.0","platform":"","name":"Base","items":0,"installed":10,"listing":"aaaa"}],"optional":[]},"#,
            r#"{"id":"dep-one","version":"2.0.0","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[{"id":"base-pkg","version":"1.0.0"}],"name":"Dep One"}"#,
        ),
    )?;
    let ref1 = call(&mut rpc, &mut session, "library.uninstall", r#"{"library":"base-lib"}"#)?;
    assert_eq!(err_code(&ref1)?, "-32005");
    assert_eq!(err_msg(&ref1)?, "Performance: base-pkg is needed by dep-one 2.0.0; remove it first");
    assert!(home.path.join("Libraries/base-lib").exists());

    // Two dependents -> plural "remove them first".
    write_packages_json(
        &home.path,
        concat!(
            r#"{"id":"base-pkg","version":"1.0.0","kind":"package","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Base Pkg","#,
            r#""parts":[{"kind":"library","role":"required","id":"base-lib","version":"1.0.0","platform":"","name":"Base","items":0,"installed":10,"listing":"aaaa"}],"optional":[]},"#,
            r#"{"id":"dep-one","version":"2.0.0","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[{"id":"base-pkg","version":"1.0.0"}],"name":"Dep One"},"#,
            r#"{"id":"dep-two","version":"","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[{"id":"base-pkg","version":"1.0.0"}],"name":"Dep Two"}"#,
        ),
    )?;
    let ref2 = call(&mut rpc, &mut session, "library.uninstall", r#"{"library":"base-lib"}"#)?;
    assert_eq!(err_code(&ref2)?, "-32005");
    assert_eq!(err_msg(&ref2)?, "Performance: base-pkg is needed by dep-one 2.0.0, dep-two; remove them first");

    // evenIfUsed bypasses refusal.
    session.uninstall_library_even_if_used("base-lib", true)?;
    assert!(!home.path.join("Libraries/base-lib").exists());
    Ok(())
}

#[test]
fn packages_remove_part_preserves_siblings() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("rem-part")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    seed_library(&home.path, "req-lib", "Required")?;
    seed_library(&home.path, "opt-lib", "Optional")?;
    seed_app(&home.path, "com.example.app", "1.0.0", "App", "cccc")?;
    let plat = platform();
    write_packages_json(
        &home.path,
        &format!(
            concat!(
                r#"{{"id":"suite","version":"1.0.0","kind":"package","repository":"https://r.example","plugins":[],"sha256":"abc","signers":[],"otherBuild":false,"needs":[],"name":"Suite","#,
                r#""parts":["#,
                r#"{{"kind":"library","role":"required","id":"req-lib","version":"1.0.0","platform":"","name":"Required","items":0,"installed":10,"listing":"aaaa"}},"#,
                r#"{{"kind":"library","role":"optional","id":"opt-lib","version":"1.0.0","platform":"","name":"Optional","items":0,"installed":20,"listing":"bbbb"}},"#,
                r#"{{"kind":"app","role":"optional","id":"com.example.app","version":"1.0.0","platform":"{plat}","name":"App","items":0,"installed":30,"listing":"cccc","permissions":["play"]}}"#,
                r#"],"optional":["opt-lib"]}}"#,
            ),
            plat = plat,
        ),
    )?;

    // Refuses missing package, required library part, and non-library optional part.
    let e1 = call(&mut rpc, &mut session, "packages.removePart", r#"{"id":"missing","part":"opt-lib"}"#)?;
    assert_eq!(err_msg(&e1)?, "refused: no package missing with parts is installed");
    let e2 = call(&mut rpc, &mut session, "packages.removePart", r#"{"id":"suite","part":"req-lib"}"#)?;
    assert_eq!(err_msg(&e2)?, "refused: req-lib is not an optional part of suite installed here");
    let e3 = call(&mut rpc, &mut session, "packages.removePart", r#"{"id":"suite","part":"com.example.app"}"#)?;
    assert_eq!(err_msg(&e3)?, "refused: com.example.app is not an optional part of suite installed here");

    // Removes optional library part and keeps app's listing and permissions aligned.
    let ok = call(&mut rpc, &mut session, "packages.removePart", r#"{"id":"suite","part":"opt-lib"}"#)?;
    assert!(as_bool(ok.member("result").and_then(|r| r.member("accepted")))?);
    assert!(!home.path.join("Libraries/opt-lib").exists());
    assert!(home.path.join("Libraries/req-lib").exists());

    let raw = fs::read(home.path.join("packages.json")).map_err(|e| e.to_string())?;
    let doc = json::parse(&raw).ok_or("invalid packages.json")?;
    let pkg = as_array(doc.member("packages"))?.first().ok_or("no package")?;
    let parts = as_array(pkg.member("parts"))?;
    assert_eq!(parts.len(), 2);
    let app_part = parts.get(1).ok_or("no app part")?;
    assert_eq!(as_str(app_part.member("listing"))?, "cccc");
    let perms = as_array(app_part.member("permissions"))?;
    assert_eq!(perms.len(), 1);
    assert_eq!(as_str(perms.first())?, "play");
    assert!(as_array(pkg.member("optional"))?.is_empty());
    Ok(())
}

#[test]
fn packages_uninstall_format4_shared_unused_and_appdata() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("pkg-uninst")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let plat = platform();

    seed_library(&home.path, "main-lib", "Main")?;
    seed_library(&home.path, "shared-lib", "Shared")?;
    seed_library(&home.path, "dep-a", "Dep A")?;
    seed_library(&home.path, "dep-b", "Dep B")?;
    seed_plugin(&home.path, "clap", "org.example.synth", "1.0.0", "Synth")?;
    seed_app(&home.path, "com.example.App", "1.0.0", "MyApp", "dddd")?;
    write_file(&home.path.join("AppData/com.example.App/save.txt"), b"state")?;
    write_file(&home.path.join("AppOwners/com.example.app"), b"com.example.App\n\n")?;

    // main-pkg needs dep-a, which needs dep-b; holder-pkg shares shared-lib and needs nothing.
    write_packages_json(
        &home.path,
        &format!(
            concat!(
                r#"{{"id":"main-pkg","version":"1.0.0","kind":"package","repository":"","plugins":[{{"format":"clap","id":"org.example.synth","version":"1.0.0"}}],"sha256":"","signers":[],"otherBuild":false,"needs":[{{"id":"dep-a","version":"1.0.0"}}],"name":"Main Pkg","#,
                r#""parts":["#,
                r#"{{"kind":"library","role":"required","id":"main-lib","version":"1.0.0","platform":"","name":"Main","items":0,"installed":10,"listing":"1111"}},"#,
                r#"{{"kind":"library","role":"required","id":"shared-lib","version":"1.0.0","platform":"","name":"Shared","items":0,"installed":10,"listing":"2222"}},"#,
                r#"{{"kind":"build","role":"required","id":"","version":"","platform":"{plat}","name":"","items":0,"installed":10,"listing":"3333","builds":[{{"format":"clap","id":"org.example.synth","version":"1.0.0"}}]}},"#,
                r#"{{"kind":"app","role":"required","id":"com.example.App","version":"1.0.0","platform":"{plat}","name":"MyApp","items":0,"installed":10,"listing":"dddd","permissions":[]}}"#,
                r#"],"optional":[]}},"#,
                r#"{{"id":"holder-pkg","version":"1.0.0","kind":"package","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Holder","#,
                r#""parts":[{{"kind":"library","role":"required","id":"shared-lib","version":"1.0.0","platform":"","name":"Shared","items":0,"installed":10,"listing":"2222"}}],"optional":[]}},"#,
                r#"{{"id":"dep-a","version":"1.0.0","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[{{"id":"dep-b","version":"1.0.0"}}],"name":"Dep A"}},"#,
                r#"{{"id":"dep-b","version":"1.0.0","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Dep B"}}"#,
            ),
            plat = plat,
        ),
    )?;

    // Refused to uninstall dep-a while main-pkg depends on it.
    let refused = call(&mut rpc, &mut session, "packages.uninstall", r#"{"id":"dep-a"}"#)?;
    assert_eq!(err_code(&refused)?, "-32005");
    assert!(err_msg(&refused)?.contains("is used by Main Pkg 1.0.0; nothing was removed"));

    // Uninstall main-pkg with withUnused: true and withData: true.
    let ok = call(&mut rpc, &mut session, "packages.uninstall", r#"{"id":"main-pkg","withUnused":true,"withData":true}"#)?;
    let removed = as_array(ok.member("result").and_then(|r| r.member("removed")))?;
    let ids: Vec<&str> = removed.iter().map(|x| as_str(x.member("id"))).collect::<Result<_, _>>()?;
    assert_eq!(ids, vec!["main-pkg", "dep-a", "dep-b"]);
    assert!(!home.path.join("Libraries/main-lib").exists());
    assert!(!home.path.join("Libraries/dep-a").exists());
    assert!(!home.path.join("Libraries/dep-b").exists());
    assert!(home.path.join("Libraries/shared-lib").exists(), "shared library part held by holder-pkg must stay");
    assert!(!home.path.join("Apps/com.example.App@1.0.0").exists());
    assert!(!home.path.join("AppData/com.example.App").exists());
    assert!(!home.path.join("AppOwners/com.example.app").exists());

    // Remaining packages.json holds only holder-pkg.
    let inst = call(&mut rpc, &mut session, "packages.installed", "{}")?;
    let pkgs = as_array(inst.member("result").and_then(|r| r.member("packages")))?;
    assert_eq!(pkgs.len(), 1);
    assert_eq!(as_str(pkgs.first().and_then(|p| p.member("id")))?, "holder-pkg");
    Ok(())
}

#[test]
fn library_contents_format4_and_hostile_inputs() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("contents")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // Missing file and non-zip file.
    let miss = call(&mut rpc, &mut session, "library.contents", r#"{"file":"/nonexistent/path/x.olib"}"#)?;
    assert_eq!(err_code(&miss)?, "-32005");
    assert_eq!(err_msg(&miss)?, "not a usable Oscairn archive: it is not a zip archive");

    let junk = home.path.join("junk.olib");
    write_file(&junk, b"not a zip at all")?;
    let bad = call(&mut rpc, &mut session, "library.contents", &format!(r#"{{"file":{}}}"#, json::quote(&junk.to_string_lossy())))?;
    assert_eq!(err_msg(&bad)?, "not a usable Oscairn archive: it is not a zip archive");

    // Corrupt format 4 folder (has blobs/ but no library.json).
    let corrupt = home.path.join("corrupt");
    fs::create_dir_all(corrupt.join("blobs")).map_err(|e| e.to_string())?;
    let c_err = call(&mut rpc, &mut session, "library.contents", &format!(r#"{{"file":{}}}"#, json::quote(&corrupt.to_string_lossy())))?;
    assert_eq!(err_code(&c_err)?, "-32005");
    assert!(err_msg(&c_err)?.starts_with("not a usable Oscairn package:"));

    // Valid signed format 4 .olib with a library part and an app part for this platform.
    let src_lib = home.path.join("src-lib");
    write_file(&src_lib.join("Sounds/Lead/sound.json"), br#"{"format":"oscairn.sound","version":9,"dependencies":{"items":[]}}"#)?;
    let src_app = home.path.join("src-app");
    write_file(&src_app.join("app.json"), br#"{"format":"oscairn.app","version":1,"id":"com.example.demo","versionName":"1.0.0","name":"Demo","entry":"index.html","permissions":[]}"#)?;
    write_file(&src_app.join("index.html"), b"<h1>hi</h1>")?;

    let plat = platform();
    let manifest_json = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.pack","name":"Demo Pack","release":"1.0.0","license":"MIT","#,
            r#""dependencies":{{"packages":[]}},"plugins":[],"parts":["#,
            r#"{{"kind":"library","role":"required","id":"org.example.lib","version":"1.0.0","name":"Demo Lib","listing":{{"sha256":"{z1}","size":1}},"installed":1,"items":[{{"kind":"sound","id":"s1","name":"Lead","path":"Sounds/Lead"}}]}},"#,
            r#"{{"kind":"app","role":"required","id":"com.example.demo","version":"1.0.0","name":"Demo App","platform":"{plat}","listing":{{"sha256":"{z2}","size":1}},"installed":1,"sha256":"{z2}","signatures":[]}}"#,
            r#"]}}"#,
        ),
        plat = plat,
        z1 = "1".repeat(64),
        z2 = "2".repeat(64),
    );
    let manifest = Manifest::parse(manifest_json.as_bytes()).map_err(|e| e.to_string())?;
    let key = Key::from_seed(&[7u8; 32]);
    let olib = home.path.join("demo.olib");
    let _ = oscairn_package::write::write(&olib, &manifest, &[src_lib, src_app], Some(&key)).map_err(|e| e.to_string())?;

    let res = call(&mut rpc, &mut session, "library.contents", &format!(r#"{{"file":{}}}"#, json::quote(&olib.to_string_lossy())))?;
    let r = res.member("result").ok_or_else(|| format!("expected result, got {res:?}"))?;
    assert_eq!(as_str(r.member("id"))?, "org.example.pack");
    assert_eq!(as_str(r.member("kind"))?, "package");
    assert_eq!(as_u64(r.member("format"))?, 4);
    assert_eq!(as_str(r.member("release"))?, "1.0.0");
    assert_eq!(as_str(r.member("signer").and_then(|s| s.member("status")))?, "unknown");
    assert_eq!(as_str(r.member("signer").and_then(|s| s.member("publicKey")))?, key.public_key());

    let parts = as_array(r.member("parts"))?;
    assert_eq!(parts.len(), 2);
    let app_part = parts.get(1).ok_or("no app part")?;
    assert_eq!(as_str(app_part.member("kind"))?, "app");
    assert_eq!(as_str(app_part.member("status"))?, "", "#717: app part emits status field");
    assert!(as_bool(app_part.member("here"))?);

    let code = as_array(r.member("code"))?;
    assert_eq!(code.len(), 1);
    let app_code = code.first().ok_or("no code entry")?;
    assert_eq!(as_str(app_code.member("kind"))?, "app");
    assert_eq!(as_str(app_code.member("status"))?, "unsigned");
    assert_eq!(app_code.member("granted"), Some(&Value::Null));

    // Trust the key for content -> signer.status becomes "trusted".
    let _ = call(
        &mut rpc,
        &mut session,
        "trust.set",
        &format!(r#"{{"key":"{}","name":"Test Pub","scope":["content"],"revoked":false}}"#, key.public_key()),
    )?;
    let trusted = call(&mut rpc, &mut session, "library.contents", &format!(r#"{{"file":{}}}"#, json::quote(&olib.to_string_lossy())))?;
    assert_eq!(as_str(trusted.member("result").and_then(|x| x.member("signer")).and_then(|s| s.member("status")))?, "trusted");

    // Revoke the key -> signer.status becomes "revoked".
    let _ = call(
        &mut rpc,
        &mut session,
        "trust.set",
        &format!(r#"{{"key":"{}","name":"Test Pub","scope":["content"],"revoked":true}}"#, key.public_key()),
    )?;
    let revoked = call(&mut rpc, &mut session, "library.contents", &format!(r#"{{"file":{}}}"#, json::quote(&olib.to_string_lossy())))?;
    assert_eq!(as_str(revoked.member("result").and_then(|x| x.member("signer")).and_then(|s| s.member("status")))?, "revoked");
    Ok(())
}

#[test]
fn packages_uninstall_even_if_used_selective_and_symlink_appdata() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("pkg-uninst-extra")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let plat = platform();

    // Even if used forces uninstall of a dependency.
    seed_library(&home.path, "dep-x", "Dep X")?;
    seed_library(&home.path, "dep-y", "Dep Y")?;
    seed_library(&home.path, "top", "Top")?;
    seed_app(&home.path, "com.example.keep", "1.0.0", "Keep", "eeee")?;
    write_file(&home.path.join("AppData/com.example.keep/data.bin"), b"keep")?;

    let outside = home.path.join("outside-target");
    write_file(&outside.join("secret.txt"), b"do-not-delete")?;
    seed_app(&home.path, "com.example.link", "1.0.0", "Link", "ffff")?;
    fs::create_dir_all(home.path.join("AppData")).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, home.path.join("AppData/com.example.link")).map_err(|e| e.to_string())?;

    write_packages_json(
        &home.path,
        &format!(
            concat!(
                r#"{{"id":"top","version":"1.0.0","kind":"package","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[{{"id":"dep-x","version":"1.0.0"}},{{"id":"dep-y","version":"1.0.0"}}],"name":"Top","#,
                r#""parts":["#,
                r#"{{"kind":"library","role":"required","id":"top","version":"1.0.0","platform":"","name":"Top","items":0,"installed":1,"listing":"a"}},"#,
                r#"{{"kind":"app","role":"required","id":"com.example.keep","version":"1.0.0","platform":"{plat}","name":"Keep","items":0,"installed":1,"listing":"eeee","permissions":[]}}"#,
                r#"],"optional":[]}},"#,
                r#"{{"id":"dep-x","version":"1.0.0","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Dep X"}},"#,
                r#"{{"id":"dep-y","version":"1.0.0","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Dep Y"}},"#,
                r#"{{"id":"link-pkg","version":"1.0.0","kind":"package","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Link","#,
                r#""parts":[{{"kind":"app","role":"required","id":"com.example.link","version":"1.0.0","platform":"{plat}","name":"Link","items":0,"installed":1,"listing":"ffff","permissions":[]}}],"optional":[]}}"#,
            ),
            plat = plat,
        ),
    )?;

    // Selective withUnused removes dep-x only, leaves dep-y; withData omitted keeps AppData.
    let ok = call(&mut rpc, &mut session, "packages.uninstall", r#"{"id":"top","withUnused":["dep-x"]}"#)?;
    let ids: Vec<&str> = as_array(ok.member("result").and_then(|r| r.member("removed")))?
        .iter()
        .map(|x| as_str(x.member("id")))
        .collect::<Result<_, _>>()?;
    assert_eq!(ids, vec!["top", "dep-x"]);
    assert!(home.path.join("Libraries/dep-y").exists());
    assert!(home.path.join("AppData/com.example.keep/data.bin").exists());

    // Symlink AppData is unlinked without deleting the target directory's files.
    let _ = call(&mut rpc, &mut session, "packages.uninstall", r#"{"id":"link-pkg","withData":true}"#)?;
    assert!(fs::symlink_metadata(home.path.join("AppData/com.example.link")).is_err());
    assert!(outside.join("secret.txt").exists(), "symlink target must remain intact");

    // Re-seed a dependent on dep-y and force-uninstall with evenIfUsed: true.
    seed_library(&home.path, "user-lib", "User")?;
    write_packages_json(
        &home.path,
        concat!(
            r#"{"id":"user-lib","version":"1.0.0","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[{"id":"dep-y","version":"1.0.0"}],"name":"User"},"#,
            r#"{"id":"dep-y","version":"1.0.0","kind":"library","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Dep Y"}"#,
        ),
    )?;
    let forced = call(&mut rpc, &mut session, "packages.uninstall", r#"{"id":"dep-y","evenIfUsed":true}"#)?;
    assert_eq!(as_array(forced.member("result").and_then(|r| r.member("removed")))?.len(), 1);
    assert!(!home.path.join("Libraries/dep-y").exists());
    Ok(())
}

#[test]
fn library_delete_warns_for_saved_model_users() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("delete-warning")?;
    let kind = "org.example.model";
    let item_id = "model-one";
    write_file(
        &home.path.join("Types/org.example/org.example.model.json"),
        br#"{"format":"oscairn.type","version":1,"id":"org.example.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.example.model"},"storage":"managed","folder":"Items/org.example.model","identity":"id"}"#,
    )?;
    write_file(
        &home.path.join("Libraries/models/library.json"),
        br#"{"format":"oscairn.library","version":1,"id":"models","name":"Models","items":[{"kind":"org.example.model","id":"model-one","name":"One","path":"Items/org.example.model/One.omodel","signatures":[]}]}"#,
    )?;
    write_file(
        &home.path.join("Libraries/models/Items/org.example.model/One.omodel/model.json"),
        br#"{"format":"org.example.model","version":1,"info":{"id":"model-one","name":"One","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"payload":"one"}"#,
    )?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let listed = call(&mut rpc, &mut session, "assets.items", &format!(r#"{{"type":"{kind}"}}"#))?;
    let items = as_array(listed.member("result").and_then(|r| r.member("items")))?;
    let hash = as_str(items.first().and_then(|i| i.member("sha256")))?.to_owned();
    assert!(!hash.is_empty(), "the real managed item hash is listed");
    write_file(
        &home.path.join("Performances/Saved.oscairn/performance.json"),
        saved_model_document("oscairn.performance", 14, "aaaaaaaaaaaaaaaa", "Saved Performance", kind, "other-id", &hash).as_bytes(), // step 2: same hash, another ID
    )?;
    write_file(
        &home.path.join("Sounds/Saved.osound/sound.json"),
        saved_model_document("oscairn.sound", 9, "bbbbbbbbbbbbbbbb", "Saved Sound", kind, item_id, &hash).as_bytes(),
    )?;
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
    let deleted = call(&mut rpc, &mut session, "library.delete", &format!(r#"{{"id":"{item_id}"}}"#))?;
    let result = deleted.member("result").ok_or("missing delete result")?;
    let warnings = as_array(result.member("warnings"))?;
    assert_eq!(warnings.len(), 2, "both saved document kinds are named: {warnings:?}");
    assert!(warnings.iter().any(|w| {
        as_str(w.member("kind")).ok() == Some("performance")
            && as_str(w.member("id")).ok() == Some("aaaaaaaaaaaaaaaa")
            && as_str(w.member("name")).ok() == Some("Saved Performance")
    }));
    assert!(warnings.iter().any(|w| {
        as_str(w.member("kind")).ok() == Some("sound")
            && as_str(w.member("id")).ok() == Some("bbbbbbbbbbbbbbbb")
            && as_str(w.member("name")).ok() == Some("Saved Sound")
    }));
    Ok(())
}

#[test]
fn package_and_part_removal_warn_for_saved_model_users() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("package-warning")?;
    let kind = "org.example.model";
    let item_id = "model-one";
    write_file(
        &home.path.join("Types/org.example/org.example.model.json"),
        br#"{"format":"oscairn.type","version":1,"id":"org.example.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.example.model"},"storage":"managed","folder":"Items/org.example.model","identity":"id"}"#,
    )?;
    write_file(
        &home.path.join("Libraries/models/library.json"),
        br#"{"format":"oscairn.library","version":1,"id":"models","name":"Models","items":[{"kind":"org.example.model","id":"model-one","name":"One","path":"Items/org.example.model/One.omodel","signatures":[]}]}"#,
    )?;
    write_file(
        &home.path.join("Libraries/models/Items/org.example.model/One.omodel/model.json"),
        br#"{"format":"org.example.model","version":1,"info":{"id":"model-one","name":"One","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"payload":"one"}"#,
    )?;
    write_packages_json(
        &home.path,
        r#"{"id":"suite","version":"1.0.0","kind":"package","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Suite","parts":[{"kind":"library","role":"optional","id":"models","version":"1.0.0","platform":"","name":"Models","items":1,"installed":10,"listing":"aaaa"}],"optional":["models"]}"#,
    )?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let listed = call(&mut rpc, &mut session, "assets.items", &format!(r#"{{"type":"{kind}"}}"#))?;
    let items = as_array(listed.member("result").and_then(|r| r.member("items")))?;
    let hash = as_str(items.first().and_then(|i| i.member("sha256")))?.to_owned();
    write_file(
        &home.path.join("Performances/Saved.oscairn/performance.json"),
        saved_model_document("oscairn.performance", 14, "aaaaaaaaaaaaaaaa", "Saved Performance", kind, item_id, &hash).as_bytes(),
    )?;
    write_file(
        &home.path.join("Sounds/Saved.osound/sound.json"),
        saved_model_document("oscairn.sound", 9, "bbbbbbbbbbbbbbbb", "Saved Sound", kind, item_id, &hash).as_bytes(),
    )?;
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
    let preview = call(&mut rpc, &mut session, "packages.removal", r#"{"id":"suite"}"#)?;
    let preview_warnings = as_array(preview.member("result").and_then(|r| r.member("warnings")))?;
    assert_eq!(preview_warnings.len(), 2, "packages.removal names both saved users: {preview_warnings:?}");
    let removed = call(&mut rpc, &mut session, "packages.removePart", r#"{"id":"suite","part":"models"}"#)?;
    let warnings = as_array(removed.member("result").and_then(|r| r.member("warnings")))?;
    assert_eq!(warnings.len(), 2, "packages.removePart names both saved users: {warnings:?}");
    assert!(warnings.iter().any(|w| as_str(w.member("kind")).ok() == Some("performance") && as_str(w.member("name")).ok() == Some("Saved Performance")));
    assert!(warnings.iter().any(|w| as_str(w.member("kind")).ok() == Some("sound") && as_str(w.member("name")).ok() == Some("Saved Sound")));
    assert!(!home.path.join("Libraries/models").exists(), "the optional part was actually removed");
    Ok(())
}

// #792: what goes with the removed library is no user of it.
#[test]
fn removal_warnings_do_not_name_what_is_removed_with_the_model() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("own-warning")?;
    let kind = "org.example.model";
    write_file(
        &home.path.join("Types/org.example/org.example.model.json"),
        br#"{"format":"oscairn.type","version":1,"id":"org.example.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.example.model"},"storage":"managed","folder":"Items/org.example.model","identity":"id"}"#,
    )?;
    write_file(&home.path.join("Libraries/models/library.json"), br#"{"format":"oscairn.library","version":1,"id":"models","name":"Models"}"#)?;
    write_file(
        &home.path.join("Libraries/models/Items/org.example.model/One.omodel/model.json"),
        br#"{"format":"org.example.model","version":1,"info":{"id":"model-one","name":"One","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"payload":"one"}"#,
    )?;
    write_packages_json(
        &home.path,
        r#"{"id":"suite","version":"1.0.0","kind":"package","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Suite","parts":[{"kind":"library","role":"optional","id":"models","version":"1.0.0","platform":"","name":"Models","items":3,"installed":10,"listing":"aaaa"}],"optional":["models"]}"#,
    )?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let listed = call(&mut rpc, &mut session, "assets.items", &format!(r#"{{"type":"{kind}"}}"#))?;
    let items = as_array(listed.member("result").and_then(|r| r.member("items")))?;
    let hash = as_str(items.first().and_then(|i| i.member("sha256")))?.to_owned();
    // The library's own Performance and Sound use its model, and so does the user's Performance.
    for (path, format, version, id, name) in [
        ("Libraries/models/Performances/Demo.oscairn/performance.json", "oscairn.performance", 14, "aaaaaaaaaaaaaaaa", "Demo"),
        ("Libraries/models/Sounds/Demo.osound/sound.json", "oscairn.sound", 9, "bbbbbbbbbbbbbbbb", "Demo Sound"),
        ("Performances/Mine.oscairn/performance.json", "oscairn.performance", 14, "cccccccccccccccc", "Mine"),
    ] {
        write_file(&home.path.join(path), saved_model_document(format, version, id, name, kind, "model-one", &hash).as_bytes())?;
    }
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
    let own = call(&mut rpc, &mut session, "library.query", "{}")?;
    assert_eq!(as_array(own.member("result").and_then(|r| r.member("items")))?.len(), 4, "the three and the model are listed");
    for (method, params) in [("packages.removal", r#"{"id":"suite"}"#), ("packages.removePart", r#"{"id":"suite","part":"models"}"#)] {
        let reply = call(&mut rpc, &mut session, method, params)?;
        let warnings = as_array(reply.member("result").and_then(|r| r.member("warnings")))?;
        let names: Vec<_> = warnings.iter().filter_map(|w| as_str(w.member("name")).ok()).collect();
        assert_eq!(names, ["Mine"], "{method}");
    }
    Ok(())
}

#[test]
fn another_exact_copy_suppresses_removal_warnings() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("copy-warning")?;
    let kind = "org.example.model";
    let item_id = "model-one";
    write_file(
        &home.path.join("Types/org.example/org.example.model.json"),
        br#"{"format":"oscairn.type","version":1,"id":"org.example.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.example.model"},"storage":"managed","folder":"Items/org.example.model","identity":"id"}"#,
    )?;
    for (library, name, folder) in [("models-a", "Z target", "Z"), ("models-b", "A first", "A")] {
        write_file(
            &home.path.join(format!("Libraries/{library}/library.json")),
            format!(r#"{{"format":"oscairn.library","version":1,"id":"{library}","name":"{library}","items":[{{"kind":"{kind}","id":"{item_id}","name":"{name}","path":"Items/org.example.model/{folder}.omodel","signatures":[]}}]}}"#).as_bytes(),
        )?;
        write_file(
            &home.path.join(format!("Libraries/{library}/Items/org.example.model/{folder}.omodel/model.json")),
            format!(r#"{{"format":"{kind}","version":1,"info":{{"id":"{item_id}","name":"{name}","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null}},"payload":"same"}}"#).as_bytes(),
        )?;
    }
    write_packages_json(
        &home.path,
        r#"{"id":"suite","version":"1.0.0","kind":"package","repository":"","plugins":[],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Suite","parts":[{"kind":"library","role":"optional","id":"models-a","version":"1.0.0","platform":"","name":"Models A","items":1,"installed":10,"listing":"aaaa"}],"optional":["models-a"]}"#,
    )?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let listed = call(&mut rpc, &mut session, "assets.items", &format!(r#"{{"type":"{kind}"}}"#))?;
    let items = as_array(listed.member("result").and_then(|r| r.member("items")))?;
    assert_eq!(items.len(), 2);
    let first = items.first().ok_or("missing first item")?;
    let second = items.get(1).ok_or("missing second item")?;
    assert_eq!(as_str(first.member("name"))?, "A first");
    let hash = as_str(first.member("sha256"))?.to_owned();
    assert_eq!(hash, as_str(second.member("sha256"))?);
    write_file(
        &home.path.join("Performances/Saved.oscairn/performance.json"),
        saved_model_document("oscairn.performance", 14, "aaaaaaaaaaaaaaaa", "Saved Performance", kind, item_id, &hash).as_bytes(),
    )?;
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
    let no_warnings = |reply: &Value| match reply.member("result").and_then(|r| r.member("warnings")) {
        None => true,
        Some(Value::Array(warnings)) => warnings.is_empty(),
        _ => false,
    };
    let preview = call(&mut rpc, &mut session, "packages.removal", r#"{"id":"suite"}"#)?;
    assert!(no_warnings(&preview), "the remaining exact copy is the load-rule pick");
    let removed = call(&mut rpc, &mut session, "packages.removePart", r#"{"id":"suite","part":"models-a"}"#)?;
    assert!(no_warnings(&removed), "the remaining exact copy still satisfies the saved reference");
    assert!(home.path.join("Libraries/models-b/Items/org.example.model/A.omodel/model.json").exists());
    Ok(())
}

#[test]
fn external_info_names_over_limits_and_nul_are_skipped() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("external-info-warning")?;
    let kind = "org.example.model";
    let item_id = "model-one";
    write_file(
        &home.path.join("Types/org.example/org.example.model.json"),
        br#"{"format":"oscairn.type","version":1,"id":"org.example.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.example.model"},"storage":"managed","folder":"Items/org.example.model","identity":"id"}"#,
    )?;
    write_file(
        &home.path.join("Libraries/models/library.json"),
        br#"{"format":"oscairn.library","version":1,"id":"models","name":"Models","items":[{"kind":"org.example.model","id":"model-one","name":"One","path":"Items/org.example.model/One.omodel","signatures":[]}]}"#,
    )?;
    write_file(
        &home.path.join("Libraries/models/Items/org.example.model/One.omodel/model.json"),
        br#"{"format":"org.example.model","version":1,"info":{"id":"model-one","name":"One","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"payload":"one"}"#,
    )?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let listed = call(&mut rpc, &mut session, "assets.items", &format!(r#"{{"type":"{kind}"}}"#))?;
    let items = as_array(listed.member("result").and_then(|r| r.member("items")))?;
    let hash = as_str(items.first().and_then(|i| i.member("sha256")))?.to_owned();
    assert!(!hash.is_empty(), "the real managed item hash is listed");

    let invalid = home.path.join("InvalidExternal");
    let valid = home.path.join("ValidExternal");
    let overlong_name = "x".repeat(4097);
    write_file(
        &invalid.join("performance.json"),
        saved_model_document("oscairn.performance", 14, "cccccccccccccccc", &overlong_name, kind, item_id, &hash).as_bytes(),
    )?;
    write_file(
        &invalid.join("sound.json"),
        saved_model_document("oscairn.sound", 9, "dddddddddddddddd", "bad\\u0000name", kind, item_id, &hash).as_bytes(),
    )?;
    let boundary_name = "v".repeat(4096);
    write_file(
        &valid.join("performance.json"),
        saved_model_document("oscairn.performance", 14, "eeeeeeeeeeeeeeee", &boundary_name, kind, item_id, &hash).as_bytes(),
    )?;
    write_file(
        &home.path.join("assets/roots.tsv"),
        format!(
            "{}\torg.test.manual\t0000\ttone.wav\n{}\torg.test.manual\t0000\ttone.wav\n",
            invalid.display(),
            valid.display()
        )
        .as_bytes(),
    )?;
    let _ = call(&mut rpc, &mut session, "library.rescan", "{}")?;
    let deleted = call(&mut rpc, &mut session, "library.delete", &format!(r#"{{"id":"{item_id}"}}"#))?;
    let result = deleted.member("result").ok_or("missing delete result")?;
    assert!(as_bool(result.member("accepted"))?);
    let warnings = as_array(result.member("warnings"))?;
    assert_eq!(warnings.len(), 1, "only the valid external document warns: {warnings:?}");
    let warning = warnings.first().ok_or("missing valid external warning")?;
    assert_eq!(as_str(warning.member("kind"))?, "performance");
    assert_eq!(as_str(warning.member("id"))?, "eeeeeeeeeeeeeeee");
    let name = as_str(warning.member("name"))?;
    assert_eq!(name.len(), 4096, "C++ text() accepts exactly 4096 bytes");
    assert!(name.bytes().all(|b| b == b'v'));
    assert!(!home.path.join("Libraries/models/Items/org.example.model/One.omodel").exists());
    Ok(())
}
