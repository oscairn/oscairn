// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for RFC 0049 stage 4 section 6 slice 7a:
//! library.install, packages.list, packages.job, and shared format 4 install invariants
//! (5-field SkipPart held_listings, #745 verified_held_builds spoof refusal, #753 Layouts/
//! preservation, #717 app.signer.status in installed.json, #719 structured refusal reason).

use oscairn_control::json::{self, Value};
use oscairn_control::session::{AppConsent, InstallError};
use oscairn_control::{JsonRpc, Session};
use oscairn_package::manifest::{Kind, Manifest};
use oscairn_package::read::{Package as Package4, PartState};
use oscairn_package::rules::{platform, plugin_folder_name};
use oscairn_package::signing::{app_message, build_message, index_message, key_id, Key};
use oscairn_package::write::bundle_digest;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempHome {
    path: PathBuf,
    prev: Option<std::ffi::OsString>,
}

impl TempHome {
    fn new(label: &str) -> Result<Self, String> {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("oscairn-pkginst-{label}-{}-{n}", std::process::id()));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
        fs::create_dir_all(&path).map_err(|e| e.to_string())?;
        let prev = std::env::var_os("OSCAIRN_DATA_HOME");
        std::env::set_var("OSCAIRN_DATA_HOME", &path);
        Ok(Self { path, prev })
    }
}

#[cfg(unix)]
fn make_writable_recursive(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(m) = fs::symlink_metadata(root) {
        if !m.file_type().is_symlink() {
            let mut p = m.permissions();
            p.set_mode(p.mode() | 0o200);
            let _ = fs::set_permissions(root, p);
            if m.is_dir() {
                if let Ok(entries) = fs::read_dir(root) {
                    for e in entries.flatten() {
                        make_writable_recursive(&e.path());
                    }
                }
            }
        }
    }
}

#[cfg(not(unix))]
fn make_writable_recursive(_root: &Path) {}

impl Drop for TempHome {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("OSCAIRN_DATA_HOME", v),
            None => std::env::remove_var("OSCAIRN_DATA_HOME"),
        }
        make_writable_recursive(&self.path);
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

fn err_reason(v: &Value) -> Result<&str, String> {
    as_str(v.member("error").and_then(|e| e.member("data")).and_then(|d| d.member("reason")))
}

fn write_file(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, content).map_err(|e| e.to_string())
}

fn poll_job(rpc: &mut JsonRpc, session: &mut Session, job_id: u64) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let res = call(rpc, session, "packages.job", &format!(r#"{{"job":{job_id}}}"#))?;
        let r = res.member("result").ok_or_else(|| format!("expected result, got {res:?}"))?;
        let state = as_str(r.member("state"))?;
        if state != "running" {
            return Ok(r.clone());
        }
        if Instant::now() >= deadline {
            return Err(format!("package job {job_id} timed out"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn make_signed_pack(home: &Path, plugin_key: &Key, app_key: &Key, pkg_key: &Key) -> Result<(PathBuf, Vec<u8>), String> {
    let plat = platform();
    let src_build = home.join("src-build");
    write_file(&src_build.join("demo.clap"), b"fake-clap-binary")?;
    write_file(&src_build.join("Layouts/main.json"), br#"{"format":"oscairn.layout","version":1}"#)?;

    let src_app = home.join("src-app");
    write_file(
        &src_app.join("app.json"),
        &format!(
            r#"{{"format":"oscairn.app","version":1,"id":"com.example.demo","appVersion":"1.0.0","name":"Demo","entry":"index.html","permissions":["play"],"builds":{{{plat}:"bin/demo"}}}}"#,
            plat = json::quote(&plat),
        )
        .into_bytes(),
    )?;
    write_file(&src_app.join("index.html"), b"<h1>demo</h1>")?;
    write_file(&src_app.join("bin/demo"), b"#!/bin/sh\nexit 0\n")?;

    let src_lib = home.join("src-lib");
    write_file(
        &src_lib.join("Sounds/Lead/sound.json"),
        br#"{"format":"oscairn.sound","version":9,"info":{"id":"s1","name":"Lead"},"dependencies":{"items":[]},"nodes":[]}"#,
    )?;

    let b_digest = bundle_digest(&src_build.join("demo.clap")).map_err(|e| e.to_string())?;
    let b_sig = plugin_key.sign(&build_message("clap", "org.example.synth", "1.0.0", &plat, &b_digest));
    let a_digest = bundle_digest(&src_app).map_err(|e| e.to_string())?;
    let a_sig = app_key.sign(&app_message("com.example.demo", "1.0.0", &plat, &a_digest));

    let z1 = "1".repeat(64);
    let z2 = "2".repeat(64);
    let z3 = "3".repeat(64);
    let manifest_json = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.pack","name":"Demo Pack","release":"1.0.0","license":"MIT","#,
            r#""dependencies":{{"packages":[]}},"#,
            r#""plugins":[{{"format":"clap","id":"org.example.synth","version":"1.0.0","name":"Demo Synth"}}],"#,
            r#""parts":["#,
            r#"{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{z1}","size":1}},"installed":1,"builds":[{{"format":"clap","id":"org.example.synth","version":"1.0.0","path":"demo.clap","sha256":"{b_digest}","signatures":[{{"key":"{pk}","signature":"{ps}"}}]}}]}},"#,
            r#"{{"kind":"app","role":"required","id":"com.example.demo","version":"1.0.0","name":"Demo App","platform":"{plat}","listing":{{"sha256":"{z2}","size":1}},"installed":1,"sha256":"{a_digest}","signatures":[{{"key":"{ak}","signature":"{asig}"}}]}},"#,
            r#"{{"kind":"library","role":"required","id":"org.example.pack","version":"1.0.0","name":"Demo Pack","listing":{{"sha256":"{z3}","size":1}},"installed":1,"items":[{{"kind":"sound","id":"s1","name":"Lead","path":"Sounds/Lead"}}]}}"#,
            r#"]}}"#,
        ),
        plat = plat,
        z1 = z1,
        z2 = z2,
        z3 = z3,
        b_digest = b_digest,
        pk = b_sig.key,
        ps = b_sig.signature,
        a_digest = a_digest,
        ak = a_sig.key,
        asig = a_sig.signature,
    );
    let manifest = Manifest::parse(manifest_json.as_bytes()).map_err(|e| e.to_string())?;
    let olib = home.join("demo-pack.olib");
    let written = oscairn_package::write::write(&olib, &manifest, &[src_build, src_app, src_lib], Some(pkg_key)).map_err(|e| e.to_string())?;
    Ok((olib, written))
}

#[test]
fn library_install_signed_format4_layouts_and_app_grants() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("roundtrip")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let plat = platform();

    let plugin_key = Key::from_seed(&[1u8; 32]);
    let app_key = Key::from_seed(&[2u8; 32]);
    let pkg_key = Key::from_seed(&[3u8; 32]);
    let (olib, _) = make_signed_pack(&home.path, &plugin_key, &app_key, &pkg_key)?;
    let olib_q = json::quote(&olib.to_string_lossy());

    // 1. Neither key is trusted: refused with structured reason "unknown-source" (#719).
    let r1 = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{olib_q},"asLibrary":true}}"#))?;
    assert_eq!(err_code(&r1)?, "-32005");
    assert_eq!(err_reason(&r1)?, "unknown-source");

    // 2. Trust plugin and app keys, omit grant: refused with structured reason "permissions" (#719).
    let _ = call(
        &mut rpc,
        &mut session,
        "trust.set",
        &format!(r#"{{"key":"{}","name":"Plugin Pub","scope":["plugins"],"revoked":false}}"#, plugin_key.public_key()),
    )?;
    let _ = call(
        &mut rpc,
        &mut session,
        "trust.set",
        &format!(r#"{{"key":"{}","name":"App Pub","scope":["apps"],"revoked":false}}"#, app_key.public_key()),
    )?;
    let r2 = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{olib_q},"asLibrary":true}}"#))?;
    assert_eq!(err_code(&r2)?, "-32005");
    assert_eq!(err_reason(&r2)?, "permissions");

    // 3. Grant with wrong key or missing permission is still refused with "permissions".
    let r3 = call(
        &mut rpc,
        &mut session,
        "library.install",
        &format!(r#"{{"file":{olib_q},"asLibrary":true,"grant":{{"com.example.demo":{{"version":"1.0.0","key":"","permissions":["play"]}}}}}}"#),
    )?;
    assert_eq!(err_code(&r3)?, "-32005");
    assert_eq!(err_reason(&r3)?, "permissions");

    // 4. Valid grant succeeds.
    let r4 = call(
        &mut rpc,
        &mut session,
        "library.install",
        &format!(
            r#"{{"file":{olib_q},"asLibrary":true,"grant":{{"com.example.demo":{{"version":"1.0.0","key":"{}","permissions":["play"]}}}}}}"#,
            app_key.public_key()
        ),
    )?;
    let ok = r4.member("result").ok_or_else(|| format!("expected result, got {r4:?}"))?;
    assert_eq!(as_u64(ok.member("added"))?, 1);
    assert_eq!(as_u64(ok.member("skipped"))?, 0);

    // #753: sibling Layouts/ directory preserved beside stored plugin build.
    let store_plat = home
        .path
        .join("Plugins/clap")
        .join(plugin_folder_name("org.example.synth", "1.0.0"))
        .join(&plat);
    assert!(store_plat.join("demo.clap").is_file());
    assert!(store_plat.join("demo.clap.sig").is_file());
    assert!(store_plat.join("Layouts/main.json").is_file(), "#753: Layouts/ must be preserved");

    // #717: app installed.json records signer status "trusted" and read-only folder.
    let app_dir = home.path.join("Apps/com.example.demo@1.0.0");
    let inst_bytes = fs::read(app_dir.join("installed.json")).map_err(|e| e.to_string())?;
    let inst_doc = json::parse(&inst_bytes).ok_or("invalid installed.json")?;
    assert_eq!(as_str(inst_doc.member("status"))?, "trusted", "#717: status in installed.json");
    assert_eq!(as_str(inst_doc.member("key"))?, app_key.public_key());
    assert_eq!(as_array(inst_doc.member("permissions"))?.len(), 1);
    assert!(home.path.join("AppData/com.example.demo").is_dir());
    assert!(home.path.join("AppOwners/com.example.demo").is_file());

    // #717: packages.installed surfaces app part status.
    let listed = call(&mut rpc, &mut session, "packages.installed", "{}")?;
    let pkgs = as_array(listed.member("result").and_then(|r| r.member("packages")))?;
    assert_eq!(pkgs.len(), 1);
    let parts = as_array(pkgs.first().and_then(|p| p.member("parts")))?;
    let app_part = parts
        .iter()
        .find(|p| p.member("kind") == Some(&Value::String("app".to_owned())))
        .ok_or("missing app part")?;
    assert_eq!(as_str(app_part.member("status"))?, "trusted");

    // 5-field SkipPart identity in held_listings().
    let held = session.held_listings()?;
    assert_eq!(held.len(), 3);
    assert!(held.iter().any(|h| h.kind == Kind::Build && h.platform == plat && !h.listing.is_empty()));
    assert!(held.iter().any(|h| h.kind == Kind::App && h.id == "com.example.demo" && h.version == "1.0.0" && h.platform == plat));
    assert!(held.iter().any(|h| h.kind == Kind::Library && h.id == "org.example.pack" && h.version == "1.0.0"));

    // #745: spoofed manifest build claim on a skipped (Absent) build part is refused.
    let build_listing = held
        .iter()
        .find(|h| h.kind == Kind::Build)
        .map(|h| h.listing.clone())
        .ok_or("no build listing")?;
    let z = "2".repeat(64);
    let spoof_json = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.spoof","name":"Spoof","release":"1.0.0","license":"MIT","#,
            r#""dependencies":{{"packages":[]}},"#,
            r#""plugins":[{{"format":"clap","id":"org.example.synth","version":"1.0.0","name":"Demo Synth"}},{{"format":"clap","id":"org.example.fake","version":"9.9.9","name":"Fake"}}],"#,
            r#""parts":["#,
            r#"{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{build_listing}","size":1}},"installed":1,"builds":["#,
            r#"{{"format":"clap","id":"org.example.synth","version":"1.0.0","path":"demo.clap","sha256":"{z}","signatures":[]}},"#,
            r#"{{"format":"clap","id":"org.example.fake","version":"9.9.9","path":"demo.clap","sha256":"{z}","signatures":[]}}"#,
            r#"]}}]}}"#,
        ),
        plat = plat,
        build_listing = build_listing,
        z = z,
    );
    let spoof_manifest = Manifest::parse(spoof_json.as_bytes()).map_err(|e| e.to_string())?;
    let spoof_pkg = Package4 {
        manifest: spoof_manifest,
        manifest_sha256: "3".repeat(64),
        signature: None,
        parts: vec![PartState::Absent],
    };
    let spoof_res = session.install_parts(&spoof_pkg, true, &[], &[], true, true, false, None, &BTreeMap::new());
    assert_eq!(
        spoof_res,
        Err(InstallError::Failed("refused: a build part does not match the build installed here".to_owned()))
    );

    // Matching (non-spoofed) skipped build part passes check_only!
    let legit_json = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.legit","name":"Legit","release":"1.0.0","license":"MIT","#,
            r#""dependencies":{{"packages":[]}},"#,
            r#""plugins":[{{"format":"clap","id":"org.example.synth","version":"1.0.0","name":"Demo Synth"}}],"#,
            r#""parts":["#,
            r#"{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{build_listing}","size":1}},"installed":1,"builds":["#,
            r#"{{"format":"clap","id":"org.example.synth","version":"1.0.0","path":"demo.clap","sha256":"{z}","signatures":[]}}"#,
            r#"]}}]}}"#,
        ),
        plat = plat,
        build_listing = build_listing,
        z = z,
    );
    let legit_manifest = Manifest::parse(legit_json.as_bytes()).map_err(|e| e.to_string())?;
    let legit_pkg = Package4 {
        manifest: legit_manifest,
        manifest_sha256: "4".repeat(64),
        signature: None,
        parts: vec![PartState::Absent],
    };
    let legit_res = session.install_parts(&legit_pkg, true, &[], &[], true, true, false, None, &BTreeMap::<String, AppConsent>::new());
    assert!(legit_res.is_ok(), "expected matching held build part to pass, got {legit_res:?}");

    // Ensure session clears consent after install_archive.
    let uninstall = call(&mut rpc, &mut session, "packages.uninstall", r#"{"id":"org.example.pack","withData":true}"#)?;
    assert!(uninstall.member("result").is_some(), "uninstall failed: {uninstall:?}");
    let after_reinstall = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{olib_q},"asLibrary":true}}"#))?;
    assert_eq!(err_reason(&after_reinstall)?, "permissions", "consent must not leak across calls");
    Ok(())
}

#[test]
fn packages_list_and_job_lifecycle() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("pkg-list")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // Unknown job -> -32602.
    let miss = call(&mut rpc, &mut session, "packages.job", r#"{"job":42}"#)?;
    assert_eq!(err_code(&miss)?, "-32602");
    assert_eq!(err_msg(&miss)?, "no package job 42");

    // Empty source -> starts job 1, fails with C++ message.
    let start1 = call(&mut rpc, &mut session, "packages.list", r#"{"source":""}"#)?;
    let job1 = as_u64(start1.member("result").and_then(|r| r.member("job")))?;
    assert_eq!(job1, 1);
    let done1 = poll_job(&mut rpc, &mut session, job1)?;
    assert_eq!(as_str(done1.member("state"))?, "failed");
    assert_eq!(as_str(done1.member("error"))?, "a repository is a folder holding repository.json, or its https:// address");
    assert_eq!(as_str(done1.member("reason"))?, "");

    // Missing folder -> starts job 2, fails with "not a repository: no repository.json in ...".
    let missing_dir = home.path.join("no-such-repo");
    let start2 = call(&mut rpc, &mut session, "packages.list", &format!(r#"{{"source":{}}}"#, json::quote(&missing_dir.to_string_lossy())))?;
    let job2 = as_u64(start2.member("result").and_then(|r| r.member("job")))?;
    assert_eq!(job2, 2);
    let done2 = poll_job(&mut rpc, &mut session, job2)?;
    assert_eq!(as_str(done2.member("state"))?, "failed");
    assert!(as_str(done2.member("error"))?.starts_with("not a repository: no repository.json in "));

    // Previous job ID 1 is now gone.
    let old = call(&mut rpc, &mut session, "packages.job", r#"{"job":1}"#)?;
    assert_eq!(err_code(&old)?, "-32602");
    assert_eq!(err_msg(&old)?, "no package job 1");
    Ok(())
}

/// Wrap `data` in a minimal valid gzip stream (RFC 1952 + stored DEFLATE blocks) using
/// `oscairn_package::zip::Crc32`.
fn gzip_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];
    let mut offset = 0usize;
    loop {
        let remaining = data.len().saturating_sub(offset);
        let chunk_len = remaining.min(65535);
        let is_final = offset + chunk_len >= data.len();
        out.push(if is_final { 0x01 } else { 0x00 });
        let len_u16 = chunk_len as u16;
        out.extend_from_slice(&len_u16.to_le_bytes());
        out.extend_from_slice(&(!len_u16).to_le_bytes());
        if let Some(slice) = data.get(offset..offset + chunk_len) {
            out.extend_from_slice(slice);
        }
        offset += chunk_len;
        if is_final {
            break;
        }
    }
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    out.extend_from_slice(&(!crc).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

fn put_blob(repo: &Path, bytes: &[u8]) -> Result<(String, u64), String> {
    let sha = oscairn_package::sha256(bytes);
    let prefix = sha.get(..2).ok_or("short sha256")?;
    write_file(&repo.join("blobs").join(prefix).join(&sha), bytes)?;
    Ok((sha, bytes.len() as u64))
}

struct PublishedPkg {
    id: String,
    name: String,
    version: String,
    publisher_key_id: String,
    manifest_sha: String,
    manifest_size: u64,
    sig_sha: String,
    sig_size: u64,
    parts_json: String,
    /// The index's `plugins`, `yanked` and `requires.oscairn`.
    plugins_json: String,
    yanked: String,
    needs: String,
}

fn publish_olib_to_repo(repo: &Path, olib: &Path, pkg_key: &Key) -> Result<PublishedPkg, String> {
    let container = oscairn_package::container::Container::open(olib).map_err(|e| e.to_string())?;
    let (manifest, _) = oscairn_package::read::read_manifest(&container).map_err(|e| e.to_string())?;
    let manifest_bytes = container.manifest().to_vec();
    let sig_bytes = container.signature().ok_or("unsigned olib")?.to_vec();
    let (manifest_sha, manifest_size) = put_blob(repo, &manifest_bytes)?;
    let (sig_sha, sig_size) = put_blob(repo, &sig_bytes)?;
    for (sha, size) in container.zip_blobs() {
        let bytes = container.blob_bytes(&sha, size).map_err(|e| e.to_string())?;
        let _ = put_blob(repo, &bytes)?;
    }
    let parts: Vec<String> = manifest
        .parts
        .iter()
        .map(|q| {
            let role = if q.optional { "optional" } else { "required" };
            format!(
                r#"{{"kind":{},"role":{},"id":{},"version":{},"items":{},"size":{},"installed":{}}}"#,
                json::quote(q.kind.name()),
                json::quote(role),
                json::quote(&q.id),
                json::quote(&q.version),
                q.items.len(),
                q.listing_size,
                q.installed,
            )
        })
        .collect();
    let here = platform();
    let plugins: Vec<String> = manifest.plugins.iter().map(|p| offer(&p.format, &p.id, &p.version, &here)).collect();
    Ok(PublishedPkg {
        plugins_json: plugins.join(","),
        yanked: String::new(),
        needs: String::new(),
        id: manifest.id,
        name: manifest.name,
        version: manifest.release,
        publisher_key_id: key_id(&pkg_key.public_key()),
        manifest_sha,
        manifest_size,
        sig_sha,
        sig_size,
        parts_json: format!("[{}]", parts.join(",")),
    })
}

/// A plugin version as a repository's index lists it.
fn offer(format: &str, id: &str, version: &str, platform: &str) -> String {
    format!(r#"{{"format":"{format}","id":"{id}","version":"{version}","platforms":["{platform}"]}}"#)
}

/// Its index and signed root; packages of one ID that follow each other are its versions.
fn write_repo_index(repo: &Path, root_key: &Key, index_key: &Key, serial: u64, pkgs: &[PublishedPkg]) -> Result<(), String> {
    write_repo(repo, root_key, index_key, serial, pkgs, "", &revocation_list("", ""))
}

/// A revocation list with these keys and builds, each a JSON object.
fn revocation_list(keys: &str, builds: &str) -> String {
    format!(r#"{{"format":"oscairn.repository-revocations","version":1,"keys":[{keys}],"versions":[],"builds":[{builds}]}}"#)
}

fn write_repo(repo: &Path, root_key: &Key, index_key: &Key, serial: u64, pkgs: &[PublishedPkg], mirrors: &str, revoked: &str) -> Result<(), String> {
    let rev_bytes = revoked.as_bytes();
    let rev_sha = oscairn_package::sha256(rev_bytes);
    write_file(&repo.join("revocations").join(format!("{rev_sha}.json")), rev_bytes)?;

    let version_entry = |p: &PublishedPkg| {
        format!(
            concat!(
                r#"{{"version":{ver},"channel":"stable","yanked":{yanked},"requires":{{"oscairn":{needs}}},"plugins":[{plugins}],"#,
                r#""manifest":{{"sha256":{msha},"size":{msz}}},"#,
                r#""signature":{{"sha256":{ssha},"size":{ssz}}},"#,
                r#""parts":{parts},"types":{{}},"platforms":{{}},"common":{{"size":0,"installed":0}},"noExport":true}}"#,
            ),
            yanked = json::quote(&p.yanked),
            needs = json::quote(&p.needs),
            plugins = p.plugins_json,
            ver = json::quote(&p.version),
            msha = json::quote(&p.manifest_sha),
            msz = p.manifest_size,
            ssha = json::quote(&p.sig_sha),
            ssz = p.sig_size,
            parts = p.parts_json,
        )
    };
    let pkg_entries: Vec<String> = pkgs
        .chunk_by(|a, b| a.id == b.id)
        .filter_map(|of| of.first().map(|p| (p, of)))
        .map(|(p, of)| {
            let versions: Vec<String> = of.iter().map(version_entry).collect();
            format!(
                r#"{{"id":{},"name":{},"summary":"Test","license":"MIT","tags":[],"publisher":{{"id":"org.example","name":"Example","key":{}}},"versions":[{}]}}"#,
                json::quote(&p.id),
                json::quote(&p.name),
                json::quote(&p.publisher_key_id),
                versions.join(",")
            )
        })
        .collect();
    let index_json = format!(
        r#"{{"format":"oscairn.repository-index","version":2,"repository":"org.example.repo","serial":{serial},"packages":[{}]}}"#,
        pkg_entries.join(",")
    );
    let index_gz = gzip_stored(index_json.as_bytes());
    let index_sha = oscairn_package::sha256(&index_gz);
    write_file(&repo.join("index").join(format!("{index_sha}.json.gz")), &index_gz)?;

    let delegation = root_key.sign(&index_message(format!("{}\n", index_key.public_key()).as_bytes()));
    let root_json = format!(
        concat!(
            r#"{{"format":"oscairn.repository","version":1,"repository":"org.example.repo","name":"Test Repo","serial":{serial},"#,
            r#""mirrors":[{mirrors}],"rootKey":"{rk}","indexKey":{{"key":"{ik}","signature":"{dsig}"}},"#,
            r#""index":{{"path":"index/{isha}.json.gz","sha256":"{isha}","size":{isz}}},"#,
            r#""revocations":{{"path":"revocations/{rsha}.json","sha256":"{rsha}","size":{rsz}}}}}"#,
        ),
        serial = serial,
        mirrors = mirrors,
        rk = root_key.public_key(),
        ik = index_key.public_key(),
        dsig = delegation.signature,
        isha = index_sha,
        isz = index_gz.len(),
        rsha = rev_sha,
        rsz = rev_bytes.len(),
    );
    let root_bytes = root_json.as_bytes();
    write_file(&repo.join("repository.json"), root_bytes)?;
    let root_sig = index_key.sign(&index_message(root_bytes));
    let sig_json = format!(r#"[{{"key":"{}","signature":"{}"}}]"#, root_sig.key, root_sig.signature);
    write_file(&repo.join("repository.sig"), sig_json.as_bytes())?;
    Ok(())
}

/// #585: two plugin IDs with byte-identical builds have one listing hash, and installing one never stands for the other.
#[test]
fn identical_builds_under_two_plugin_ids_both_install() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("repo-twins")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let plat = platform();
    let root_key = Key::from_seed(&[20u8; 32]);
    let index_key = Key::from_seed(&[21u8; 32]);
    let pkg_key = Key::from_seed(&[22u8; 32]);

    let build = home.path.join("src-build");
    write_file(&build.join("synth.clap"), b"the same bytes")?;
    let digest = bundle_digest(&build.join("synth.clap")).map_err(|e| e.to_string())?;
    let repo = home.path.join("repo");
    let mut published = Vec::new();
    for id in ["org.example.one", "org.example.two"] {
        let sig = pkg_key.sign(&build_message("clap", id, "1.0.0", &plat, &digest));
        let manifest = Manifest::parse(
            format!(
                concat!(
                    r#"{{"format":"oscairn.package","version":4,"id":"{id}","name":"Twin","release":"1.0.0","license":"MIT","dependencies":{{"packages":[]}},"#,
                    r#""plugins":[{{"format":"clap","id":"{id}","version":"1.0.0","name":"Twin"}}],"#,
                    r#""parts":[{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{z}","size":1}},"installed":1,"builds":[{{"format":"clap","id":"{id}","version":"1.0.0","path":"synth.clap","sha256":"{digest}","signatures":[{{"key":"{key}","signature":"{sig}"}}]}}]}}]}}"#,
                ),
                id = id,
                plat = plat,
                z = "1".repeat(64),
                digest = digest,
                key = sig.key,
                sig = sig.signature,
            )
            .as_bytes(),
        )
        .map_err(|e| e.to_string())?;
        let olib = home.path.join(format!("{id}.olib"));
        let _ = oscairn_package::write::write(&olib, &manifest, std::slice::from_ref(&build), Some(&pkg_key)).map_err(|e| e.to_string())?;
        published.push(publish_olib_to_repo(&repo, &olib, &pkg_key)?);
    }
    write_repo_index(&repo, &root_key, &index_key, 1, &published)?;
    for (key, scope) in [(&root_key, "repositories"), (&pkg_key, "plugins")] {
        let _ = call(&mut rpc, &mut session, "trust.set", &format!(r#"{{"key":"{}","name":"T","scope":["{scope}"],"revoked":false}}"#, key.public_key()))?;
    }

    // The second again, with the first's record of that listing before its own: its own is the one found.
    for id in ["org.example.one", "org.example.two", "org.example.two"] {
        let params = format!(r#"{{"source":{},"id":"{id}"}}"#, json::quote(&repo.to_string_lossy()));
        let job = as_u64(call(&mut rpc, &mut session, "packages.install", &params)?.member("result").and_then(|r| r.member("job")))?;
        let done = poll_job(&mut rpc, &mut session, job)?;
        assert_eq!(as_str(done.member("state"))?, "done", "{id}: {done:?}");
        assert!(home.path.join("Plugins/clap").join(plugin_folder_name(id, "1.0.0")).join(&plat).join("synth.clap").is_file(), "{id} is in the store");
    }
    let held = session.held_listings()?;
    let [one, two] = held.as_slice() else { return Err(format!("two held builds, not {held:?}")) };
    assert_eq!(one.listing, two.listing, "one listing hash");
    assert_eq!((one.builds.len(), two.builds.len()), (1, 1));
    assert_ne!(one.builds, two.builds, "each record holds its own plugin");
    Ok(())
}

#[test]
fn packages_install_and_add_part_local_repo() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("repo-install")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let plat = platform();

    let root_key = Key::from_seed(&[10u8; 32]);
    let index_key = Key::from_seed(&[11u8; 32]);
    let pkg_key = Key::from_seed(&[12u8; 32]);
    let plugin_key = Key::from_seed(&[13u8; 32]);
    let app_key = Key::from_seed(&[14u8; 32]);

    // Build dependency library package: org.example.dep 1.0.0.
    let dep_lib = home.path.join("src-dep-lib");
    write_file(
        &dep_lib.join("Sounds/Base/sound.json"),
        br#"{"format":"oscairn.sound","version":9,"info":{"id":"dep-s1","name":"Base"},"dependencies":{"items":[]},"nodes":[]}"#,
    )?;
    let z = "a".repeat(64);
    let dep_manifest_json = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.dep","name":"Dep Pack","release":"1.0.0","license":"MIT","#,
            r#""dependencies":{{"packages":[]}},"plugins":[],"#,
            r#""parts":[{{"kind":"library","role":"required","id":"org.example.dep","version":"1.0.0","name":"Dep Pack","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":[{{"kind":"sound","id":"dep-s1","name":"Base","path":"Sounds/Base"}}]}}]}}"#,
        ),
        z = z,
    );
    let dep_manifest = Manifest::parse(dep_manifest_json.as_bytes()).map_err(|e| e.to_string())?;
    let dep_olib = home.path.join("dep.olib");
    let _ = oscairn_package::write::write(&dep_olib, &dep_manifest, &[dep_lib], Some(&pkg_key)).map_err(|e| e.to_string())?;

    // Build main package: org.example.main 1.0.0 depending on org.example.dep >= 1.0.0,
    // with plugin build (+ Layouts/), required app, required library, and optional library.
    let build_v1 = home.path.join("src-main-build-v1");
    write_file(&build_v1.join("synth.clap"), b"clap-binary-v1")?;
    write_file(&build_v1.join("Layouts/panel.json"), br#"{"format":"oscairn.layout","version":1,"v":1}"#)?;

    let app_dir = home.path.join("src-main-app");
    write_file(
        &app_dir.join("app.json"),
        &format!(
            r#"{{"format":"oscairn.app","version":1,"id":"com.example.mainapp","appVersion":"1.0.0","name":"Main App","entry":"index.html","permissions":["play"],"builds":{{{plat}:"bin/run"}}}}"#,
            plat = json::quote(&plat),
        )
        .into_bytes(),
    )?;
    write_file(&app_dir.join("index.html"), b"<h1>main</h1>")?;
    write_file(&app_dir.join("bin/run"), b"#!/bin/sh\nexit 0\n")?;

    let req_lib = home.path.join("src-main-req");
    write_file(
        &req_lib.join("Sounds/Main/sound.json"),
        br#"{"format":"oscairn.sound","version":9,"info":{"id":"main-s1","name":"Main"},"dependencies":{"items":[]},"nodes":[]}"#,
    )?;
    let opt_lib = home.path.join("src-main-opt");
    write_file(
        &opt_lib.join("Sounds/Extra/sound.json"),
        br#"{"format":"oscairn.sound","version":9,"info":{"id":"opt-s1","name":"Extra"},"dependencies":{"items":[]},"nodes":[]}"#,
    )?;

    let b1_digest = bundle_digest(&build_v1.join("synth.clap")).map_err(|e| e.to_string())?;
    let b1_sig = plugin_key.sign(&build_message("clap", "org.example.main.synth", "1.0.0", &plat, &b1_digest));
    let a_digest = bundle_digest(&app_dir).map_err(|e| e.to_string())?;
    let a_sig = app_key.sign(&app_message("com.example.mainapp", "1.0.0", &plat, &a_digest));

    let main_manifest_json = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.main","name":"Main Pack","release":"1.0.0","license":"MIT","#,
            r#""dependencies":{{"packages":[{{"id":"org.example.dep","version":"1.0.0"}}]}},"#,
            r#""plugins":[{{"format":"clap","id":"org.example.main.synth","version":"1.0.0","name":"Main Synth"}}],"#,
            r#""parts":["#,
            r#"{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{z1}","size":1}},"installed":1,"builds":[{{"format":"clap","id":"org.example.main.synth","version":"1.0.0","path":"synth.clap","sha256":"{bd}","signatures":[{{"key":"{pk}","signature":"{ps}"}}]}}]}},"#,
            r#"{{"kind":"app","role":"required","id":"com.example.mainapp","version":"1.0.0","name":"Main App","platform":"{plat}","listing":{{"sha256":"{z2}","size":1}},"installed":1,"sha256":"{ad}","signatures":[{{"key":"{ak}","signature":"{asig}"}}]}},"#,
            r#"{{"kind":"library","role":"required","id":"org.example.main","version":"1.0.0","name":"Main Pack","listing":{{"sha256":"{z3}","size":1}},"installed":1,"items":[{{"kind":"sound","id":"main-s1","name":"Main","path":"Sounds/Main"}}]}},"#,
            r#"{{"kind":"library","role":"optional","id":"org.example.main.extras","version":"1.0.0","name":"Main Extras","listing":{{"sha256":"{z4}","size":1}},"installed":1,"items":[{{"kind":"sound","id":"opt-s1","name":"Extra","path":"Sounds/Extra"}}]}}"#,
            r#"]}}"#,
        ),
        plat = plat,
        z1 = "1".repeat(64),
        z2 = "2".repeat(64),
        z3 = "3".repeat(64),
        z4 = "4".repeat(64),
        bd = b1_digest,
        pk = b1_sig.key,
        ps = b1_sig.signature,
        ad = a_digest,
        ak = a_sig.key,
        asig = a_sig.signature,
    );
    let main_manifest = Manifest::parse(main_manifest_json.as_bytes()).map_err(|e| e.to_string())?;
    let main_olib = home.path.join("main.olib");
    let _ = oscairn_package::write::write(&main_olib, &main_manifest, &[build_v1, app_dir, req_lib, opt_lib], Some(&pkg_key))
        .map_err(|e| e.to_string())?;

    let repo = home.path.join("repo");
    let pub_dep = publish_olib_to_repo(&repo, &dep_olib, &pkg_key)?;
    let pub_main = publish_olib_to_repo(&repo, &main_olib, &pkg_key)?;
    write_repo_index(&repo, &root_key, &index_key, 1, &[pub_dep, pub_main])?;
    let repo_q = json::quote(&repo.to_string_lossy());

    // Trust repo root, plugin, and app keys.
    let _ = call(&mut rpc, &mut session, "trust.set", &format!(r#"{{"key":"{}","name":"Repo","scope":["repositories"],"revoked":false}}"#, root_key.public_key()))?;
    let _ = call(&mut rpc, &mut session, "trust.set", &format!(r#"{{"key":"{}","name":"Plugin","scope":["plugins"],"revoked":false}}"#, plugin_key.public_key()))?;
    let _ = call(&mut rpc, &mut session, "trust.set", &format!(r#"{{"key":"{}","name":"App","scope":["apps"],"revoked":false}}"#, app_key.public_key()))?;

    // Plant a different plugin build at the same slot so replace=false refuses and replace=true succeeds.
    let store_plat = home
        .path
        .join("Plugins/clap")
        .join(plugin_folder_name("org.example.main.synth", "1.0.0"))
        .join(&plat);
    write_file(&store_plat.join("synth.clap"), b"older-different-binary")?;

    // #990: library.contents names each package the archive needs and whether one here satisfies it.
    let main_q = json::quote(&main_olib.to_string_lossy());
    let need_state = |rpc: &mut JsonRpc, session: &mut Session| -> Result<Vec<(String, String, String)>, String> {
        let c = call(rpc, session, "library.contents", &format!(r#"{{"file":{main_q}}}"#))?;
        as_array(c.member("result").and_then(|r| r.member("needs")))?
            .iter()
            .map(|n| Ok((as_str(n.member("id"))?.to_owned(), as_str(n.member("version"))?.to_owned(), as_str(n.member("state"))?.to_owned())))
            .collect()
    };
    let before = need_state(&mut rpc, &mut session)?;
    assert!(matches!(before.as_slice(), [(id, v, state)] if id == "org.example.dep" && v == "1.0.0" && state != "installed"), "{before:?}");

    // Missing app grant fails with #719 reason "permissions" and installs neither dependency nor main.
    let j1 = as_u64(
        call(&mut rpc, &mut session, "packages.install", &format!(r#"{{"source":{repo_q},"id":"org.example.main","optional":[],"replace":true}}"#))?
            .member("result")
            .and_then(|r| r.member("job")),
    )?;
    let r1 = poll_job(&mut rpc, &mut session, j1)?;
    assert_eq!(as_str(r1.member("state"))?, "failed", "r1={r1:?}");
    assert_eq!(as_str(r1.member("reason"))?, "permissions");
    // #986: the package refused is the step shown failed, and the install is not shown all done.
    assert_eq!(steps_of(&r1)?, ["plan Dependency plan 2 packages done", "package Main Pack failed", "package Dep Pack done"], "r1={r1:?}");
    assert!(as_u64(r1.member("percent"))? < 100, "r1={r1:?}");
    let installed0 = call(&mut rpc, &mut session, "packages.installed", "{}")?;
    assert_eq!(as_array(installed0.member("result").and_then(|r| r.member("packages")))?.len(), 0);

    let grant = format!(
        r#"{{"com.example.mainapp":{{"version":"1.0.0","key":"{}","permissions":["play"]}}}}"#,
        app_key.public_key()
    );

    // Valid grant + replace=true + optional=[] installs dep + main, preserves Layouts/, replaces synth.clap.
    let j2 = as_u64(
        call(
            &mut rpc,
            &mut session,
            "packages.install",
            &format!(r#"{{"source":{repo_q},"id":"org.example.main","optional":[],"replace":true,"grant":{grant}}}"#),
        )?
        .member("result")
        .and_then(|r| r.member("job")),
    )?;
    let r2 = poll_job(&mut rpc, &mut session, j2)?;
    assert_eq!(as_str(r2.member("state"))?, "done", "r2={r2:?}");
    let deps = as_array(r2.member("installed").and_then(|i| i.member("dependencies")))?;
    assert_eq!(deps.len(), 1);
    assert_eq!(as_str(deps.first().and_then(|d| d.member("id")))?, "org.example.dep");
    assert_eq!(fs::read(store_plat.join("synth.clap")).map_err(|e| e.to_string())?, b"clap-binary-v1");
    assert!(store_plat.join("Layouts/panel.json").is_file(), "#753: Layouts/ preserved");
    assert!(home.path.join("Libraries/org.example.dep").is_dir());
    assert!(home.path.join("Libraries/org.example.main").is_dir());
    assert!(!home.path.join("Libraries/org.example.main.extras").exists());
    assert_eq!(need_state(&mut rpc, &mut session)?, [("org.example.dep".to_owned(), "1.0.0".to_owned(), "installed".to_owned())]);

    // #718: remove the installed app folder so addPart must reinstall the app anew.
    let installed_app = home.path.join("Apps/com.example.mainapp@1.0.0");
    make_writable_recursive(&installed_app);
    fs::remove_dir_all(&installed_app).map_err(|e| e.to_string())?;

    // Without grant -> addPart fails with reason "permissions".
    let j3 = as_u64(
        call(&mut rpc, &mut session, "packages.addPart", r#"{"id":"org.example.main","part":"org.example.main.extras"}"#)?
            .member("result")
            .and_then(|r| r.member("job")),
    )?;
    let r3 = poll_job(&mut rpc, &mut session, j3)?;
    assert_eq!(as_str(r3.member("state"))?, "failed", "r3={r3:?}");
    assert_eq!(as_str(r3.member("reason"))?, "permissions");

    // App connection with system (8) + grant -> -32008 refused.
    let mut app_rpc = JsonRpc::new();
    app_rpc.restrict(8);
    let refused = call(
        &mut app_rpc,
        &mut session,
        "packages.addPart",
        &format!(r#"{{"id":"org.example.main","part":"org.example.main.extras","grant":{grant}}}"#),
    )?;
    assert_eq!(err_code(&refused)?, "-32008");
    assert_eq!(
        err_msg(&refused)?,
        "packages.addPart takes no grant from an app: only the person confirms what an app may do"
    );

    // Trusted client with grant -> addPart reinstalls the app and adds the optional library part.
    let j4 = as_u64(
        call(
            &mut rpc,
            &mut session,
            "packages.addPart",
            &format!(r#"{{"id":"org.example.main","part":"org.example.main.extras","grant":{grant}}}"#),
        )?
        .member("result")
        .and_then(|r| r.member("job")),
    )?;
    let r4 = poll_job(&mut rpc, &mut session, j4)?;
    assert_eq!(as_str(r4.member("state"))?, "done", "r4={r4:?}");
    assert!(installed_app.join("installed.json").is_file());
    assert!(home.path.join("Libraries/org.example.main.extras").is_dir());

    // File-installed package -> addPart refuses with exact C++ message.
    let file_pkg_key = Key::from_seed(&[15u8; 32]);
    let file_manifest_json = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.fileonly","name":"File Only","release":"1.0.0","license":"MIT","#,
            r#""dependencies":{{"packages":[]}},"plugins":[],"#,
            r#""parts":[{{"kind":"library","role":"required","id":"org.example.fileonly","version":"1.0.0","name":"File Only","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":[{{"kind":"sound","id":"f-s1","name":"F","path":"Sounds/F"}}]}}]}}"#,
        ),
        z = "b".repeat(64),
    );
    let file_src = home.path.join("src-fileonly");
    write_file(&file_src.join("Sounds/F/sound.json"), br#"{"format":"oscairn.sound","version":9,"info":{"id":"f-s1","name":"F"},"dependencies":{"items":[]},"nodes":[]}"#)?;
    let file_olib = home.path.join("fileonly.olib");
    let _ = oscairn_package::write::write(
        &file_olib,
        &Manifest::parse(file_manifest_json.as_bytes()).map_err(|e| e.to_string())?,
        &[file_src],
        Some(&file_pkg_key),
    )
    .map_err(|e| e.to_string())?;
    let fi = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&file_olib.to_string_lossy())))?;
    assert!(fi.member("result").is_some(), "fi={fi:?}");
    let ap_file = call(&mut rpc, &mut session, "packages.addPart", r#"{"id":"org.example.fileonly","part":"opt"}"#)?;
    assert_eq!(err_code(&ap_file)?, "-32602");
    assert_eq!(
        err_msg(&ap_file)?,
        "org.example.fileonly was installed from a file: install that file again with opt chosen"
    );
    Ok(())
}

/// RFC 0031, "Mirrors" and "Takedown", in this session as control-repository(-web) check the C++ one: a known repository
/// read from its mirror while its address is down, an installed revoked build reported and kept, a revoked index key
/// remembered, and the official list applying to another repository's package.
#[test]
fn repository_mirrors_and_remembered_revocations() -> Result<(), String> {
    const ADDRESS: &str = "https://repo.example/r";
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("repo-mirrors")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let plat = platform();
    let (root_key, index_key, new_index_key, pkg_key) = (Key::from_seed(&[20u8; 32]), Key::from_seed(&[21u8; 32]), Key::from_seed(&[22u8; 32]), Key::from_seed(&[23u8; 32]));

    let build = home.path.join("src-build");
    write_file(&build.join("synth.clap"), b"clap-binary")?;
    let digest = bundle_digest(&build.join("synth.clap")).map_err(|e| e.to_string())?;
    let sig = pkg_key.sign(&build_message("clap", "org.example.synth", "1.0.0", &plat, &digest));
    let manifest = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.synth","name":"Synth","release":"1.0.0","license":"MIT","dependencies":{{"packages":[]}},"#,
            r#""plugins":[{{"format":"clap","id":"org.example.synth","version":"1.0.0","name":"Synth"}}],"#,
            r#""parts":[{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{z}","size":1}},"installed":1,"#,
            r#""builds":[{{"format":"clap","id":"org.example.synth","version":"1.0.0","path":"synth.clap","sha256":"{digest}","signatures":[{{"key":"{key}","signature":"{signature}"}}]}}]}}]}}"#,
        ),
        plat = plat,
        z = "1".repeat(64),
        digest = digest,
        key = sig.key,
        signature = sig.signature,
    );
    let olib = home.path.join("synth.olib");
    let _ = oscairn_package::write::write(&olib, &Manifest::parse(manifest.as_bytes()).map_err(|e| e.to_string())?, &[build], Some(&pkg_key)).map_err(|e| e.to_string())?;
    let repo = home.path.join("repo");
    let pkgs = [publish_olib_to_repo(&repo, &olib, &pkg_key)?];
    let mirrors = r#""https://mirror.example/m""#;
    write_repo(&repo, &root_key, &index_key, 1, &pkgs, mirrors, &revocation_list("", ""))?;

    // Both addresses serve the folder; the repository's own stops when `down`.
    let down = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (is_down, served) = (std::sync::Arc::clone(&down), repo.clone());
    oscairn_control::repository::set_transport(Some(std::sync::Arc::new(move |url: &str, _from: u64, sink: &mut dyn FnMut(i32, &[u8]) -> bool| {
        let path = match (url.strip_prefix("https://repo.example/r/"), url.strip_prefix("https://mirror.example/m/")) {
            (Some(_), _) if is_down.load(Ordering::Relaxed) => return Err("no route to host".into()),
            (Some(p), _) | (_, Some(p)) => p,
            _ => return Err("no such host".into()),
        };
        let Ok(bytes) = fs::read(served.join(path)) else { return Ok(404) };
        let _ = sink(200, &bytes);
        Ok(200)
    })));
    let list = |rpc: &mut JsonRpc, session: &mut Session| -> Result<Value, String> {
        let job = call(rpc, session, "packages.list", &format!(r#"{{"source":"{ADDRESS}"}}"#))?;
        poll_job(rpc, session, as_u64(job.member("result").and_then(|r| r.member("job")))?)
    };
    let withdrawn = |rpc: &mut JsonRpc, session: &mut Session| -> Result<Option<(String, String)>, String> {
        let installed = call(rpc, session, "packages.installed", "{}")?;
        let packages = as_array(installed.member("result").and_then(|r| r.member("packages")))?;
        assert_eq!(packages.len(), 1, "never removed");
        match packages.first().and_then(|p| p.member("withdrawn")) {
            None | Some(Value::Null) => Ok(None),
            w => Ok(Some((as_str(w.and_then(|w| w.member("repository")))?.into(), as_str(w.and_then(|w| w.member("reason")))?.into()))),
        }
    };

    let _ = call(&mut rpc, &mut session, "trust.set", &format!(r#"{{"key":"{}","name":"Plugin","scope":["plugins"],"revoked":false}}"#, pkg_key.public_key()))?;
    let added = call(&mut rpc, &mut session, "packages.addRepository", &format!(r#"{{"address":"{ADDRESS}","key":"{}","name":"Mine"}}"#, root_key.public_key()))?;
    assert!(added.member("result").is_some(), "added={added:?}");

    down.store(true, Ordering::Relaxed);
    let never = list(&mut rpc, &mut session)?;
    assert_eq!(as_str(never.member("state"))?, "failed", "no mirrors known yet: {never:?}");
    assert!(!as_str(never.member("error"))?.contains("mirror"), "never={never:?}");
    down.store(false, Ordering::Relaxed);
    assert_eq!(as_str(list(&mut rpc, &mut session)?.member("state"))?, "done");

    down.store(true, Ordering::Relaxed);
    let mirrored = list(&mut rpc, &mut session)?;
    assert_eq!(as_str(mirrored.member("state"))?, "done", "mirrored={mirrored:?}");
    assert_eq!(as_str(mirrored.member("name"))?, "Mine");
    let job = call(&mut rpc, &mut session, "packages.install", &format!(r#"{{"source":"{ADDRESS}","id":"org.example.synth"}}"#))?;
    let installed = poll_job(&mut rpc, &mut session, as_u64(job.member("result").and_then(|r| r.member("job")))?)?;
    assert_eq!(as_str(installed.member("state"))?, "done", "installed={installed:?}");
    assert_eq!(withdrawn(&mut rpc, &mut session)?, None);

    let revoked_build = revocation_list("", &format!(r#"{{"sha256":"{digest}","reason":"bad build","date":"2026-11-12"}}"#));
    write_repo(&repo, &root_key, &index_key, 2, &pkgs, mirrors, &revoked_build)?;
    assert_eq!(as_str(list(&mut rpc, &mut session)?.member("state"))?, "done");
    assert_eq!(withdrawn(&mut rpc, &mut session)?, Some(("Mine".into(), "bad build".into())));

    // The old index key revoked, then a newer root signed with it that says nothing of that.
    let stolen = revocation_list(&format!(r#"{{"key":"{}","reason":"stolen","date":"2026-11-13"}}"#, index_key.public_key()), "");
    write_repo(&repo, &root_key, &new_index_key, 3, &pkgs, mirrors, &stolen)?;
    assert_eq!(as_str(list(&mut rpc, &mut session)?.member("state"))?, "done");
    assert_eq!(withdrawn(&mut rpc, &mut session)?, None);
    write_repo(&repo, &root_key, &index_key, 99, &pkgs, mirrors, &revocation_list("", ""))?;
    let thief = list(&mut rpc, &mut session)?;
    assert_eq!(as_str(thief.member("state"))?, "failed");
    assert!(as_str(thief.member("error"))?.contains("was revoked by this repository (stolen)"), "thief={thief:?}");

    let official = home.path.join("Repositories/6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841/org.oscairn.main.revocations.json");
    write_file(&official, revocation_list(&format!(r#"{{"key":"{}","reason":"bad publisher","date":"2026-11-14"}}"#, pkg_key.public_key()), "").as_bytes())?;
    assert_eq!(withdrawn(&mut rpc, &mut session)?, Some(("Oscairn".into(), "bad publisher".into())));
    oscairn_control::repository::set_transport(None);
    Ok(())
}

/// RFC 0052 (#785) Slices 14–17: model packages with soft `modelsFor`, dormant items,
/// hostile dormant limits, and all install orders in the Rust control layer.
#[test]
fn model_packages_install_orders_and_dormant_limits() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let voicing_type = br#"{"format":"oscairn.type","version":1,"id":"org.oscairn.organ.voicing","name":"Voicing","plural":"Voicings","recognize":{"folder":".ovoicing","document":"voicing.json","format":"org.oscairn.organ.voicing"},"storage":"managed","folder":"Items/org.oscairn.organ.voicing","identity":"id"}"#;
    let b3_doc = br#"{"format":"org.oscairn.organ.voicing","version":1,"info":{"id":"b3-1958","name":"1958 B3","description":"Classic","tags":["vintage"],"color":"","revision":"r1","parent":"","hash":"","origin":null},"drawbars":"888000000"}"#;
    let z = "a".repeat(64);

    let build_packages = |dir: &Path| -> Result<(PathBuf, PathBuf), String> {
        let plugin_src = dir.join("src-organ");
        write_file(&plugin_src.join("Types/org.oscairn.organ/voicing.json"), voicing_type)?;
        let plugin_json = format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"org.oscairn.organ","name":"Organ","release":"1.2.0","license":"MIT","#,
                r#""dependencies":{{"packages":[]}},"plugins":[],"#,
                r#""parts":[{{"kind":"library","role":"required","id":"org.oscairn.organ.init","version":"1.2.0","name":"Organ","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":[]}}]}}"#,
            ),
            z = z,
        );
        let plugin_olib = dir.join("organ.olib");
        let _ = oscairn_package::write::write(&plugin_olib, &Manifest::parse(plugin_json.as_bytes()).map_err(|e| e.to_string())?, &[plugin_src], None)
            .map_err(|e| e.to_string())?;

        let model_src = dir.join("src-hammond");
        write_file(&model_src.join("Items/org.oscairn.organ.voicing/1958 B3.ovoicing/voicing.json"), b3_doc)?;
        let model_json = format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"org.oscairn.organ.hammond","name":"Hammond Models","release":"1.0.0","license":"CC0-1.0","#,
                r#""dependencies":{{"packages":[]}},"modelsFor":{{"id":"org.oscairn.organ","version":"1.2.0"}},"plugins":[],"#,
                r#""parts":[{{"kind":"library","role":"required","id":"org.oscairn.organ.hammond","version":"1.0.0","name":"Hammond Models","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":[{{"kind":"org.oscairn.organ.voicing","id":"b3-1958","name":"1958 B3","path":"Items/org.oscairn.organ.voicing/1958 B3.ovoicing","signatures":[]}}]}}]}}"#,
            ),
            z = z,
        );
        let model_olib = dir.join("hammond.olib");
        let _ = oscairn_package::write::write(&model_olib, &Manifest::parse(model_json.as_bytes()).map_err(|e| e.to_string())?, &[model_src], None)
            .map_err(|e| e.to_string())?;
        Ok((plugin_olib, model_olib))
    };

    // Order 1, 3, 4: model package alone -> dormant & read-only -> plugin arrives -> active -> plugin removed -> dormant again.
    {
        let home = TempHome::new("model-first")?;
        let (plugin_olib, model_olib) = build_packages(&home.path)?;
        let official_key = "6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841";
        write_file(
            &home.path.join("Repositories").join(official_key).join("official.index.json"),
            br#"{"format":"oscairn.repository-index","version":2,"repository":"official","serial":1,"packages":[{"id":"org.oscairn.organ","name":"Organ","versions":[{"version":"1.2.0","channel":"stable"}]}]}"#,
        )?;
        let mut session = Session::new(48_000.0, 64)?;
        let mut rpc = JsonRpc::new();

        // library.contents shows modelsFor warning & trusted repository link.
        let contents = call(&mut rpc, &mut session, "library.contents", &format!(r#"{{"file":{}}}"#, json::quote(&model_olib.to_string_lossy())))?;
        let mf = contents.member("result").and_then(|r| r.member("modelsFor")).ok_or("missing modelsFor in library.contents")?;
        assert_eq!(mf.member("installed"), Some(&Value::Bool(false)));
        assert!(as_str(mf.member("warning"))?.contains("org.oscairn.organ 1.2.0"));
        assert_eq!(as_str(mf.member("repository"))?, "https://packages.oscairn.org");
        assert_eq!(as_str(mf.member("repositoryName"))?, "Oscairn");

        // Install model package alone: succeeds without fetching plugin, emits warning note.
        let inst = call(
            &mut rpc,
            &mut session,
            "library.install",
            &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&model_olib.to_string_lossy())),
        )?;
        let res = inst.member("result").ok_or_else(|| format!("install failed: {inst:?}"))?;
        assert_eq!(as_u64(res.member("added"))?, 1);
        let notes = res.member("notes").and_then(|v| match v { Value::Array(a) => Some(a.as_slice()), _ => None }).unwrap_or_default();
        assert!(notes.iter().any(|n| as_str(Some(n)).is_ok_and(|s| s.contains("org.oscairn.organ"))));

        // Dormant item is listed read-only in library.query, absent from assets.items.
        let q = call(&mut rpc, &mut session, "library.query", "{}")?;
        let items = q.member("result").and_then(|r| r.member("items")).and_then(|v| match v { Value::Array(a) => Some(a.as_slice()), _ => None }).unwrap_or_default();
        let dormant = items.iter().find(|i| as_str(i.member("id")).ok() == Some("b3-1958")).ok_or("dormant item missing from library.query")?;
        assert_eq!(dormant.member("readOnly"), Some(&Value::Bool(true)));
        assert_eq!(as_str(dormant.member("library"))?, "org.oscairn.organ.hammond");
        assert!(session.asset_items("org.oscairn.organ.voicing", 0).is_err(), "dormant item must be absent from pickers");

        // Install plugin package later: dormant item activates with NO reinstall!
        let pi = call(
            &mut rpc,
            &mut session,
            "library.install",
            &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&plugin_olib.to_string_lossy())),
        )?;
        assert!(pi.member("result").is_some(), "plugin install failed: {pi:?}");
        assert!(home.path.join("Libraries/org.oscairn.organ.init").is_dir(), "the Format 4 init part was not installed");
        let types_with_init = session.library_types()?;
        assert!(types_with_init.iter().any(|t| t.id == "org.oscairn.organ.voicing" && !t.read_only), "libraryTypes locks the init part's type");
        let q2 = call(&mut rpc, &mut session, "library.query", "{}")?;
        let items2 = q2.member("result").and_then(|r| r.member("items")).and_then(|v| match v { Value::Array(a) => Some(a.as_slice()), _ => None }).unwrap_or_default();
        let active = items2.iter().find(|i| as_str(i.member("id")).ok() == Some("b3-1958")).ok_or("active item missing")?;
        assert_ne!(active.member("readOnly"), Some(&Value::Bool(true)), "item must activate when declaring package arrives");
        let picked = session.asset_items("org.oscairn.organ.voicing", 0)?;
        assert_eq!(picked.items.len(), 1);
        assert_eq!(picked.items.first().map(|i| i.id.as_str()), Some("b3-1958"));

        // Remove plugin package after both: item becomes read-only again (RFC 0052:179: read-only items stay listed).
        let un = call(&mut rpc, &mut session, "packages.uninstall", r#"{"id":"org.oscairn.organ"}"#)?;
        assert!(un.member("result").is_some(), "uninstall failed: {un:?}");
        assert!(!home.path.join("Libraries/org.oscairn.organ.init").exists(), "uninstall left the Format 4 init part installed");
        let q3 = call(&mut rpc, &mut session, "library.query", "{}")?;
        let items3 = q3.member("result").and_then(|r| r.member("items")).and_then(|v| match v { Value::Array(a) => Some(a.as_slice()), _ => None }).unwrap_or_default();
        let dormant_again = items3.iter().find(|i| as_str(i.member("id")).ok() == Some("b3-1958")).ok_or("dormant item missing after uninstall")?;
        assert_eq!(dormant_again.member("readOnly"), Some(&Value::Bool(true)));
        let types_after = session.library_types()?;
        assert!(
            types_after.iter().any(|t| t.id == "org.oscairn.organ.voicing" && t.read_only),
            "orphaned type stays listed read-only"
        );
    }

    // Order 2: plugin package FIRST, then model package -> no warning, active immediately.
    {
        let home = TempHome::new("plugin-first")?;
        let (plugin_olib, model_olib) = build_packages(&home.path)?;
        let mut session = Session::new(48_000.0, 64)?;
        let mut rpc = JsonRpc::new();
        let pi = call(
            &mut rpc,
            &mut session,
            "library.install",
            &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&plugin_olib.to_string_lossy())),
        )?;
        assert!(pi.member("result").is_some());
        let contents = call(&mut rpc, &mut session, "library.contents", &format!(r#"{{"file":{}}}"#, json::quote(&model_olib.to_string_lossy())))?;
        let mf = contents.member("result").and_then(|r| r.member("modelsFor")).ok_or("missing modelsFor")?;
        assert_eq!(mf.member("installed"), Some(&Value::Bool(true)));
        assert_eq!(as_str(mf.member("warning"))?, "");
        let inst = call(
            &mut rpc,
            &mut session,
            "library.install",
            &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&model_olib.to_string_lossy())),
        )?;
        let res = inst.member("result").ok_or_else(|| format!("install failed: {inst:?}"))?;
        assert_eq!(as_u64(res.member("added"))?, 1);
        let notes = res.member("notes").and_then(|v| match v { Value::Array(a) => Some(a.as_slice()), _ => None }).unwrap_or_default();
        assert!(notes.is_empty(), "expected no warning notes when plugin is installed: {notes:?}");
        let picked = session.asset_items("org.oscairn.organ.voicing", 0)?;
        assert_eq!(picked.items.len(), 1);
        assert_eq!(picked.items.first().map(|i| i.id.as_str()), Some("b3-1958"));

        // A newer release that no longer lists the item sets its Items/<type id>/<name> folder aside (#775).
        let next_src = home.path.join("src-hammond-2");
        write_file(&next_src.join("Items/org.oscairn.organ.voicing/1966 C3.ovoicing/voicing.json"), String::from_utf8_lossy(b3_doc).replace("b3-1958", "c3-1966").replace("1958 B3", "1966 C3").as_bytes())?;
        let next_json = format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"org.oscairn.organ.hammond","name":"Hammond Models","release":"1.0.1","license":"CC0-1.0","#,
                r#""dependencies":{{"packages":[]}},"modelsFor":{{"id":"org.oscairn.organ","version":"1.2.0"}},"plugins":[],"#,
                r#""parts":[{{"kind":"library","role":"required","id":"org.oscairn.organ.hammond","version":"1.0.1","name":"Hammond Models","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":[{{"kind":"org.oscairn.organ.voicing","id":"c3-1966","name":"1966 C3","path":"Items/org.oscairn.organ.voicing/1966 C3.ovoicing","signatures":[]}}]}}]}}"#,
            ),
            z = z,
        );
        let next_olib = home.path.join("hammond-2.olib");
        let _ = oscairn_package::write::write(&next_olib, &Manifest::parse(next_json.as_bytes()).map_err(|e| e.to_string())?, &[next_src], None)
            .map_err(|e| e.to_string())?;
        let up = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&next_olib.to_string_lossy())))?;
        assert!(up.member("result").is_some(), "upgrade failed: {up:?}");
        let item_dir = home.path.join("Libraries/org.oscairn.organ.hammond/Items/org.oscairn.organ.voicing/1958 B3.ovoicing");
        assert!(!item_dir.exists(), "the dropped item's folder stayed after the upgrade");
    }

    // Hostile dormant inputs refused cleanly.
    {
        let home = TempHome::new("hostile-dormant")?;
        let mut session = Session::new(48_000.0, 64)?;
        let mut rpc = JsonRpc::new();
        let make_bad = |name: &str, files: &[(&str, &[u8])]| -> Result<PathBuf, String> {
            let src = home.path.join(format!("src-{name}"));
            for (rel, data) in files {
                write_file(&src.join(rel), data)?;
            }
            let manifest_json = format!(
                concat!(
                    r#"{{"format":"oscairn.package","version":4,"id":"org.example.{name}","name":"{name}","release":"1.0.0","license":"MIT","#,
                    r#""dependencies":{{"packages":[]}},"plugins":[],"#,
                    r#""parts":[{{"kind":"library","role":"required","id":"org.example.{name}","version":"1.0.0","name":"{name}","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":[{{"kind":"org.oscairn.organ.voicing","id":"b3-1958","name":"1958 B3","path":"Items/org.oscairn.organ.voicing/1958 B3.ovoicing","signatures":[]}}]}}]}}"#,
                ),
                name = name,
                z = z,
            );
            let olib = home.path.join(format!("{name}.olib"));
            let _ = oscairn_package::write::write(&olib, &Manifest::parse(manifest_json.as_bytes()).map_err(|e| e.to_string())?, &[src], None)
                .map_err(|e| e.to_string())?;
            Ok(olib)
        };
        for (name, files) in [
            ("badjson", vec![("Items/org.oscairn.organ.voicing/1958 B3.ovoicing/voicing.json", &b"{not json"[..])]),
            ("stray", vec![("Items/org.oscairn.organ.voicing/1958 B3.ovoicing/voicing.json", &b3_doc[..]), ("Items/org.oscairn.organ.voicing/stray.txt", &b"x"[..])]),
            ("deep", vec![("Items/org.oscairn.organ.voicing/1958 B3.ovoicing/voicing.json", &b3_doc[..]), ("Items/org.oscairn.organ.voicing/1958 B3.ovoicing/a/b/c/d/e/f/x.bin", &b"x"[..])]),
            ("reserved", vec![("Items/org.oscairn.organ.voicing/1958 B3.ovoicing/voicing.json", &b3_doc[..]), ("Items/org.oscairn.organ.voicing/1958 B3.ovoicing/CON.txt", &b"x"[..])]),
        ] {
            let olib = match make_bad(name, &files) {
                Err(e) if cfg!(windows) && name == "reserved" && e.contains("CON.txt") => continue, // Windows does not even pack it (#858)
                made => made?,
            };
            let resp = call(
                &mut rpc,
                &mut session,
                "library.install",
                &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&olib.to_string_lossy())),
            )?;
            assert!(resp.member("error").is_some(), "expected refusal for {name}, got {resp:?}");
        }
    }
    Ok(())
}

/// An update that fails later puts the asset library back whole: its folder, its registry entry and its files' hashes; a
/// first install that fails leaves none.
#[test]
fn a_failed_install_puts_the_asset_library_back() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("assets-undo")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let mut install = |version: &str, bytes: &[u8]| -> Result<Value, String> {
        let source = home.path.join(format!("src-{version}"));
        write_file(&source.join("Voicings/a.json"), bytes)?;
        let manifest = Manifest::parse(
            format!(
                concat!(
                    r#"{{"format":"oscairn.package","version":4,"id":"org.example.voicings","name":"Voicings","release":"{v}","license":"MIT","dependencies":{{"packages":[]}},"#,
                    r#""plugins":[],"parts":[{{"kind":"assets","role":"required","id":"org.example.voicings","version":"{v}","name":"Voicings","license":"MIT","listing":{{"sha256":"{z}","size":1}},"installed":1}}]}}"#,
                ),
                v = version,
                z = "1".repeat(64),
            )
            .as_bytes(),
        )
        .map_err(|e| e.to_string())?;
        let olib = home.path.join(format!("{version}.olib"));
        let _ = fs::remove_file(&olib);
        let _ = oscairn_package::write::write(&olib, &manifest, &[source], None).map_err(|e| e.to_string())?;
        call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{}}}"#, json::quote(&olib.to_string_lossy())))
    };
    let registry = || {
        let read = |p: &str| fs::read_to_string(home.path.join("assets").join(p)).unwrap_or_default();
        // A file's size, hash and path: the time between them is the copy's on Linux.
        let files: Vec<String> = read("index/org.example.voicings.tsv").lines().map(|l| l.split('\t').enumerate().filter(|(i, _)| *i != 1).map(|(_, f)| f).collect()).collect();
        (read("libraries.tsv"), files)
    };

    std::env::set_var("OSCAIRN_INSTALL_FAULT", "assets");
    let first = install("1.0.0", b"{}");
    std::env::remove_var("OSCAIRN_INSTALL_FAULT");
    assert!(first?.member("error").is_some(), "the first install fails");
    assert!(!registry().0.contains("org.example.voicings"), "and registers nothing: {:?}", registry());

    let done = install("1.0.0", b"{}")?;
    assert!(done.member("result").is_some(), "{done:?}");
    let before = registry();
    assert!(before.0.contains("1.0.0") && !before.1.is_empty(), "registered: {before:?}");

    std::env::set_var("OSCAIRN_INSTALL_FAULT", "assets");
    let update = install("2.0.0", b"[]"); // as long as the first, so only its hash tells
    std::env::remove_var("OSCAIRN_INSTALL_FAULT");
    assert!(update?.member("error").is_some(), "the update fails");
    assert_eq!(registry(), before, "the library is registered as it was");
    assert!(home.path.join("AssetLibraries/org.example.voicings/1.0.0/Voicings/a.json").is_file());
    Ok(())
}

/// A web host over the repository folder, as the transport the host gives: every blob asked for is logged, and the
/// answers to those past `held_after` stop halfway until released or canceled.
#[derive(Default)]
struct Host {
    state: Mutex<HostState>,
    changed: Condvar,
}

#[derive(Default)]
struct HostState {
    blobs: Vec<String>,
    held_after: Option<usize>,
    waiting: usize,
    most_at_once: usize,
}

const WAIT: Duration = Duration::from_secs(20);

impl Host {
    fn serve(root: &Path) -> Arc<Host> {
        let host = Arc::new(Host::default());
        let (served, root) = (Arc::clone(&host), root.to_path_buf());
        oscairn_control::repository::set_transport(Some(Arc::new(move |url: &str, from: u64, sink: &mut dyn FnMut(i32, &[u8]) -> bool| {
            let path = url.strip_prefix("https://repo.test/").ok_or("not this host")?;
            let Ok(bytes) = fs::read(root.join(path)) else { return Ok(404) };
            let blob = path.strip_prefix("blobs/").and_then(|p| p.split('/').nth(1));
            let status = if from > 0 { 206 } else { 200 };
            let rest = bytes.get(from as usize..).unwrap_or_default();
            let (first, second) = rest.split_at(if blob.is_some() { rest.len() / 2 } else { rest.len() });
            if !sink(status, first) {
                return Ok(status);
            }
            if let Some(sha256) = blob {
                let mut state = served.state.lock().map_err(|e| e.to_string())?;
                state.blobs.push(sha256.to_owned());
                let nth = state.blobs.len();
                state.waiting += 1;
                state.most_at_once = state.most_at_once.max(state.waiting);
                served.changed.notify_all();
                let (mut state, _) = served.changed.wait_timeout_while(state, WAIT, |s| s.held_after.is_some_and(|n| nth > n)).map_err(|e| e.to_string())?;
                state.waiting -= 1;
            }
            let _ = sink(status, second);
            Ok(status)
        })));
        host
    }
    fn release(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.held_after = None;
        }
        self.changed.notify_all();
    }
    /// Holds every blob asked for after the next `n`: said before the install starts, so that none slips by a test that
    /// wakes late (#887).
    fn hold_after(&self, n: usize) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        state.held_after = Some(state.blobs.len() + n);
        Ok(())
    }
    /// Once `n` blobs are halfway here at once.
    fn until_waiting(&self, n: usize) -> Result<(), String> {
        let state = self.state.lock().map_err(|e| e.to_string())?;
        let (state, _) = self.changed.wait_timeout_while(state, WAIT, |s| s.waiting < n).map_err(|e| e.to_string())?;
        if state.waiting < n { Err(format!("{} blobs at once, not {n}", state.waiting)) } else { Ok(()) }
    }
    /// The blobs asked for since the last call.
    fn asked(&self) -> Vec<String> {
        self.state.lock().map(|mut s| std::mem::take(&mut s.blobs)).unwrap_or_default()
    }
}

/// Bytes no two of which files or chunks here share.
fn noise(seed: u8, len: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64 ^ (u64::from(seed) << 32);
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// A package of one asset library, `files` its files, published into `repo`.
fn publish_samples(home: &Path, repo: &Path, id: &str, version: &str, files: &[(&str, &[u8])], key: &Key) -> Result<PublishedPkg, String> {
    let src = home.join(format!("src-{id}-{version}"));
    for (path, bytes) in files {
        write_file(&src.join(path), bytes)?;
    }
    let manifest = Manifest::parse(
        format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"{id}","name":"Samples","release":"{version}","license":"MIT","dependencies":{{"packages":[]}},"plugins":[],"#,
                r#""parts":[{{"kind":"assets","role":"required","id":"{id}.wav","version":"{version}","name":"Samples","license":"MIT","listing":{{"sha256":"{z}","size":1}},"installed":1}}]}}"#,
            ),
            id = id,
            version = version,
            z = "a".repeat(64),
        )
        .as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    let olib = home.join(format!("{id}-{version}.olib"));
    oscairn_package::write::write(&olib, &manifest, &[src], Some(key)).map_err(|e| e.to_string())?;
    publish_olib_to_repo(repo, &olib, key)
}

include!("common/open_folder.rs");

fn start_install(rpc: &mut JsonRpc, session: &mut Session, id: &str) -> Result<u64, String> {
    let reply = call(rpc, session, "packages.install", &format!(r#"{{"source":"https://repo.test/","id":"{id}"}}"#))?;
    as_u64(reply.member("result").and_then(|r| r.member("job"))).map_err(|e| format!("{e}: {reply:?}"))
}

/// Waits for an install's audio pause to end with no `packages.job` asked, servicing the session if `service`.
fn until_unpaused(session: &mut Session, service: bool) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.install_audio_paused() {
        if Instant::now() > deadline {
            return Err("the audio stayed paused".to_owned());
        }
        if service {
            session.service()?;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// #986: an install whose thread fails lets the audio play again at the next service, though nothing polls it.
#[test]
fn a_failed_install_unpauses_without_a_poll() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("unpause-failed")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let at = json::quote(&home.path.join("nowhere").to_string_lossy());
    let reply = call(&mut rpc, &mut session, "packages.install", &format!(r#"{{"source":{at},"id":"org.example.gone"}}"#))?;
    let job = as_u64(reply.member("result").and_then(|r| r.member("job"))).map_err(|e| format!("{e}: {reply:?}"))?;
    assert!(session.install_audio_paused(), "an install pauses the audio");
    until_unpaused(&mut session, true)?;
    let ended = finish(&mut rpc, &mut session, job)?;
    assert_eq!(as_str(ended.member("state"))?, "failed", "{ended:?}");
    assert_eq!(steps_of(&ended)?, ["plan Dependency plan failed"], "{ended:?}");
    Ok(())
}

/// An install job's steps (#986), each "kind label [detail] state".
fn steps_of(job: &Value) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for s in as_array(job.member("steps"))? {
        let detail = as_str(s.member("detail"))?;
        let detail = if detail.is_empty() { String::new() } else { format!(" {detail}") };
        out.push(format!("{} {}{detail} {}", as_str(s.member("kind"))?, as_str(s.member("label"))?, as_str(s.member("state"))?));
    }
    Ok(out)
}

fn finish(rpc: &mut JsonRpc, session: &mut Session, job: u64) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_secs(60); // debug builds hash slowly
    loop {
        let reply = call(rpc, session, "packages.job", &format!(r#"{{"job":{job}}}"#))?;
        let r = reply.member("result").ok_or("no result")?;
        if as_str(r.member("state"))? != "running" {
            return Ok(r.clone());
        }
        if Instant::now() > deadline {
            return Err("the job did not end".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// RFC 0050: a device's profile lowers how many blobs are fetched at once, and never raises it past the source's 4.
#[test]
fn a_device_lowers_how_many_downloads_run_at_once() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("downloads-lowered")?;
    std::env::set_var("OSCAIRN_TIME", "known");
    let (root_key, index_key, key) = (Key::from_seed(&[23u8; 32]), Key::from_seed(&[24u8; 32]), Key::from_seed(&[25u8; 32]));
    let repo = home.path.join("repo");
    let sounds: Vec<Vec<u8>> = (0..12).map(|n| noise(n, (1 << 20) + usize::from(n))).collect();
    let names: Vec<String> = (0..6).map(|n| format!("{n}.wav")).collect();
    let mut published = Vec::new();
    for (id, sounds) in ["org.example.few", "org.example.many"].iter().zip(sounds.chunks(6)) {
        let files: Vec<(&str, &[u8])> = names.iter().map(String::as_str).zip(sounds.iter().map(Vec::as_slice)).collect();
        published.push(publish_samples(&home.path, &repo, id, "1.0.0", &files, &key)?);
    }
    write_repo_index(&repo, &root_key, &index_key, 1, &published)?;
    let host = Host::serve(&repo);
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    call(&mut rpc, &mut session, "trust.set", &format!(r#"{{"key":"{}","name":"Repo","scope":["repositories"],"revoked":false}}"#, root_key.public_key()))?;
    for (id, set, most) in [("org.example.few", 2, 2), ("org.example.many", 9, 4)] {
        session.set_downloads_at_once(set);
        host.asked();
        host.hold_after(3)?; // the manifest, its signature and the listing
        let job = start_install(&mut rpc, &mut session, id)?;
        host.until_waiting(most)?;
        std::thread::sleep(Duration::from_millis(300)); // time for one more, were it allowed
        let at_once = host.state.lock().map_err(|e| e.to_string())?.waiting;
        host.release();
        let ended = finish(&mut rpc, &mut session, job)?;
        assert_eq!((at_once, as_str(ended.member("state"))?), (most, "done"), "set to {set}: {ended:?}");
    }
    Ok(())
}

// RFC 0050's "Download behavior" over the web: up to 4 blobs at once, their bytes counted, chunks and files the device has
// not fetched, and the cache cleared when canceled, damaged, or left by another package, but kept when the session ends.
#[test]
fn downloads_run_at_once_are_counted_reused_canceled_and_resumed() -> Result<(), String> {
    const CHUNK: usize = 16 << 20;
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("downloads")?;
    std::env::set_var("OSCAIRN_TIME", "known");
    let (root_key, index_key, key) = (Key::from_seed(&[20u8; 32]), Key::from_seed(&[21u8; 32]), Key::from_seed(&[22u8; 32]));
    let repo = home.path.join("repo");
    let mib = 1 << 20;
    let [a, b, c, d] = [0u8, 1, 2, 3].map(|n| noise(n, mib + usize::from(n)));
    let mut long = noise(9, CHUNK + 1000);
    let sha = oscairn_package::sha256;
    let first_chunk = sha(long.split_at(CHUNK).0);
    let mut published = Vec::new();
    let files: Vec<(&str, &[u8])> = vec![("a.wav", &a), ("b.wav", &b), ("c.wav", &c), ("long.wav", &long)];
    published.push(publish_samples(&home.path, &repo, "org.example.piano", "1.0.0", &files, &key)?);
    write_repo_index(&repo, &root_key, &index_key, 1, &published)?;
    let host = Host::serve(&repo);
    let downloads = home.path.join(".download");

    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    call(&mut rpc, &mut session, "trust.set", &format!(r#"{{"key":"{}","name":"Repo","scope":["repositories"],"revoked":false}}"#, root_key.public_key()))?;

    // Held halfway, 4 of the 5 blobs are here at once; the job counts half of each.
    host.hold_after(3)?; // the manifest, its signature and the listing
    let job = start_install(&mut rpc, &mut session, "org.example.piano")?;
    host.until_waiting(4)?;
    let running = call(&mut rpc, &mut session, "packages.job", &format!(r#"{{"job":{job}}}"#))?;
    let progress = running.member("result").and_then(|r| r.member("progress")).ok_or("no progress")?.clone();
    // #986: the plan made, the package under way with its bytes so far, and the audio paused while it runs.
    let r = running.member("result").ok_or("no result")?;
    assert_eq!(steps_of(r)?, ["plan Dependency plan 1 package done", "package Samples active"], "{r:?}");
    let got = as_u64(as_array(r.member("steps"))?.get(1).and_then(|s| s.member("doneBytes")))?;
    assert!(got > 0, "the bytes here so far: {r:?}");
    assert_eq!((as_u64(r.member("currentStep"))?, as_u64(r.member("totalSteps"))?), (2, 2));
    assert!(as_u64(r.member("percent"))? >= 50 && as_u64(r.member("percent"))? < 100, "{r:?}");
    assert_eq!(r.member("audioPaused"), Some(&Value::Bool(true)));
    assert!(session.install_audio_paused());
    let (here, total) = (as_u64(progress.member("downloaded"))?, as_u64(progress.member("total"))?);
    let blobs = (3 * mib + 3 + long.len()) as u64;
    assert!(total > blobs && total < blobs + 4096, "every blob and the listing: {total} of {blobs}");
    assert!(here > blobs / 3 && here < total * 2 / 3, "half of each of 4: {here} of {total}");

    // Canceled: nothing installed, nothing kept.
    call(&mut rpc, &mut session, "packages.cancel", &format!(r#"{{"job":{job}}}"#))?;
    host.release();
    // #986: the audio plays again once its thread stops, though nothing asks how the job went.
    until_unpaused(&mut session, false)?;
    let ended = finish(&mut rpc, &mut session, job)?;
    assert_eq!((as_str(ended.member("state"))?, as_str(ended.member("reason"))?), ("failed", "canceled"), "{ended:?}");
    assert!(ended.member("progress").is_none(), "only a running install has progress");
    assert_eq!(steps_of(&ended)?, ["plan Dependency plan 1 package done", "package Samples failed"], "{ended:?}");
    assert_eq!(ended.member("audioPaused"), Some(&Value::Bool(false)));
    assert!(!session.install_audio_paused(), "a canceled install lets the audio play again");
    assert!(!downloads.exists(), "a canceled install's downloads are removed");
    assert_eq!(host.state.lock().map_err(|e| e.to_string())?.most_at_once, 4, "never more than 4");
    assert_eq!(call(&mut rpc, &mut session, "packages.cancel", r#"{"job":99}"#).and_then(|r| err_code(&r).map(String::from))?, "-32602");

    // The session going keeps what is here: the next attempt asks only for the rest of each.
    host.asked();
    host.hold_after(3)?; // the manifest, its signature and the listing
    let _ = start_install(&mut rpc, &mut session, "org.example.piano")?;
    host.until_waiting(4)?;
    let unheld = Arc::clone(&host);
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300)); // the session has begun to go, and so has canceled the download
        unheld.release();
    });
    drop(session);
    release.join().map_err(|_| "the release failed")?;
    let partials = fs::read_dir(&downloads).map_err(|e| e.to_string())?.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".partial")).count();
    assert_eq!(partials, 4, "kept to resume");

    // A damaged blob in the cache refuses the install once, and only once.
    let mut session = Session::new(48000.0, 256)?;
    fs::write(downloads.join(sha(&a)), b"damaged").map_err(|e| e.to_string())?;
    let job = start_install(&mut rpc, &mut session, "org.example.piano")?;
    let ended = finish(&mut rpc, &mut session, job)?;
    assert_eq!(as_str(ended.member("state"))?, "failed", "{ended:?}");
    assert!(!downloads.exists(), "what the reader refused is not kept");
    let job = start_install(&mut rpc, &mut session, "org.example.piano")?;
    let ended = finish(&mut rpc, &mut session, job)?;
    assert_eq!(as_str(ended.member("state"))?, "done", "{ended:?}");
    assert!(!downloads.exists());
    let tree = home.path.join("AssetLibraries/org.example.piano.wav");
    assert!(fs::read(tree.join("1.0.0/long.wav")).is_ok_and(|b| b == long));

    // An update: only the chunk that changed; the first is read from the installed file, `d.wav` from the asset store, and
    // `b.wav`, altered on this device since, is fetched after all.
    if let Some(last) = long.last_mut() {
        *last ^= 1;
    }
    let files: Vec<(&str, &[u8])> = vec![("a.wav", &a), ("b.wav", &b), ("d.wav", &d), ("long.wav", &long)];
    published = vec![publish_samples(&home.path, &repo, "org.example.piano", "1.1.0", &files, &key)?];
    let other: Vec<(&str, &[u8])> = vec![("c.wav", &c)];
    published.push(publish_samples(&home.path, &repo, "org.example.drums", "1.0.0", &other, &key)?);
    write_repo_index(&repo, &root_key, &index_key, 2, &published)?;
    write_file(&home.path.join("assets/store").join(sha(&d)), &d)?;
    let altered = tree.join("1.0.0/b.wav");
    let mut unlocked = fs::metadata(&altered).map_err(|e| e.to_string())?.permissions();
    #[allow(clippy::permissions_set_readonly_false)] // a test's own file, soon gone
    unlocked.set_readonly(false); // an installed library's files are read-only
    fs::set_permissions(&altered, unlocked).map_err(|e| e.to_string())?;
    fs::write(&altered, noise(77, mib + 1)).map_err(|e| e.to_string())?;
    // Left by another package's attempt that failed: gone before this one's.
    write_file(&downloads.join("manifest-other/library.json"), b"{}")?;
    write_file(&downloads.join("f".repeat(64)), b"another's")?;
    host.asked();
    host.hold_after(3)?;
    let job = start_install(&mut rpc, &mut session, "org.example.piano")?;
    host.until_waiting(1)?;
    assert!(!downloads.join("f".repeat(64)).exists(), "the cache holds one package's downloads");
    host.release();
    let ended = finish(&mut rpc, &mut session, job)?;
    assert_eq!(as_str(ended.member("state"))?, "done", "{ended:?}");
    let asked = host.asked();
    assert_eq!(asked.len(), 5, "the manifest, its signature, the listing and two blobs: {asked:?}");
    assert!(asked.contains(&sha(long.split_at(CHUNK).1)) && asked.contains(&sha(&b)), "the changed chunk and the altered file");
    assert!(!asked.contains(&first_chunk) && !asked.contains(&sha(&d)) && !asked.contains(&sha(&a)));
    assert!(fs::read(tree.join("1.1.0/long.wav")).is_ok_and(|b| b == long), "made of both");
    assert!(fs::read(tree.join("1.1.0/d.wav")).is_ok_and(|bytes| bytes == d));

    // Unused for 7 days, a cache goes; a day old, it stays.
    for (days, stays) in [(1u64, true), (8, false)] {
        write_file(&downloads.join("kept"), b"x")?;
        let then = std::time::SystemTime::now() - Duration::from_secs(days * 24 * 3600);
        open_folder(&downloads).and_then(|f| f.set_modified(then)).map_err(|e| e.to_string())?;
        oscairn_control::files::library::remove_stale_staging(&home.path);
        assert_eq!(downloads.exists(), stays, "{days} days");
    }
    oscairn_control::repository::set_transport(None);
    std::env::remove_var("OSCAIRN_TIME");
    Ok(())
}

/// Two plugins, an app, two asset libraries, a setlist naming one of two Performances, that one's Sound and its sample,
/// and an optional part: RFC 0006's "Choosing what to import". `padding`: spaces after a Performance's document.
fn make_choice_pack(home: &Path, name: &str, padding: usize) -> Result<PathBuf, String> {
    make_release(home, name, padding, "1.0.0")
}

/// That package at a release; one past 1.0.0 has another wave and Sound, and declares an item type.
fn make_release(home: &Path, name: &str, padding: usize, release: &str) -> Result<PathBuf, String> {
    let plat = platform();
    let update = release != "1.0.0";
    let key = Key::from_seed(&[1u8; 32]);
    let z = "1".repeat(64);
    let dir = home.join(format!("src-{name}"));
    let lib = dir.join("lib");
    let sample = b"RIFF-a-sample";
    let sha = oscairn_package::sha256(sample);
    let prefix = sha.get(..16).ok_or("short sha256")?;
    write_file(&lib.join("Assets").join(prefix).join("hit.wav"), sample)?;
    let node = |plugin: &str, assets: &str| {
        format!(r#"{{"key":"n1","name":"N","plugin":{{"format":"clap","id":"{plugin}","version":"1.0.0"}},"assets":[{assets}]}}"#)
    };
    let hit = format!(r#"{{"library":"user","path":"{prefix}/hit.wav","sha256":"{sha}"}}"#);
    let wave = format!(r#"{{"library":"org.example.wave","path":"a.wav","sha256":"{}"}}"#, oscairn_package::sha256(b"wave"));
    let info = |id: &str, name: &str| {
        format!(r#"{{"id":"{id}","name":"{name}","description":"","tags":[],"color":"","revision":"r1","parent":"","hash":"","origin":null}}"#)
    };
    // Two model items of a type not installed here; Pad names the first by its content, under an ID it had before.
    let voicing = |id: &str, bars: &str| format!(r#"{{"format":"org.example.voicing","version":1,"info":{},"drawbars":"{bars}"}}"#, info(id, id));
    let models = lib.join("Items/org.example.voicing");
    write_file(&models.join("One.ovoicing/voicing.json"), voicing("v1", "888").as_bytes())?;
    write_file(&models.join("Two.ovoicing/voicing.json"), voicing("v2", "111").as_bytes())?;
    let one = oscairn_control::files::info::managed_content_hash_file(&models.join("One.ovoicing/voicing.json"))?;
    let named = format!(r#"{{"type":"org.example.voicing","id":"was-v1","sha256":"{one}"}}"#);
    let sound = |id: &str, name: &str, node: &str| {
        let info = info(id, name);
        let named = if id == "s2" { named.as_str() } else { "" };
        format!(r#"{{"format":"oscairn.sound","version":9,"info":{info},"dependencies":{{"items":[{named}]}},"nodes":[{node}]}}"#)
    };
    let performance = |id: &str, name: &str, from: &str, node: &str| {
        let info = info(id, name);
        format!(
            r#"{{"format":"oscairn.performance","version":14,"info":{info},"dependencies":{{"items":[]}},"nodes":[{node}],"parts":[{{"id":1,"from":{from}}}]}}"#
        )
    };
    let from = |id: &str| format!(r#"{{"sound":"{id}","revision":"","name":"","modified":false}}"#);
    if update {
        let declared = r#"{"format":"oscairn.type","version":1,"id":"org.example.pack.take","name":"Take","plural":"Takes","recognize":{"extensions":[".wav"]},"storage":"in-place","folder":"Items/org.example.pack.take","identity":"payload","extractor":"audio","fields":[]}"#;
        write_file(&lib.join("Types/org.example.pack/org.example.pack.take.json"), declared.as_bytes())?;
    }
    write_file(&lib.join("Sounds/Lead/sound.json"), sound("s1", if update { "Lead, new" } else { "Lead" }, &node("org.example.synth", &format!("{hit},{wave}"))).as_bytes())?;
    write_file(&lib.join("Sounds/Pad/sound.json"), sound("s2", "Pad", &node("org.example.other", "")).as_bytes())?;
    write_file(&lib.join("Performances/Opening/performance.json"), performance("p1", "Opening", &from("s1"), &node("org.example.synth", "")).as_bytes())?;
    write_file(&lib.join("Performances/Closing/performance.json"), (performance("p2", "Closing", &from("s2"), &node("org.example.other", "")) + &" ".repeat(padding)).as_bytes())?;
    write_file(
        &lib.join("Setlists/Night/setlist.json"),
        br##"{"format":"oscairn.setlist","version":2,"info":{"id":"l1","name":"Night","description":"","tags":[],"color":"","revision":"r1","parent":"","hash":"","origin":null},"display":{"mode":"list","columns":4,"rows":3},"pages":[{"name":"A","slots":[{"id":"p1","name":"Opening","color":"","label":""}]}]}"##,
    )?;
    write_file(&dir.join("extra/Sounds/Bonus/sound.json"), sound("s3", "Bonus", &node("org.example.synth", "")).as_bytes())?;
    write_file(&dir.join("wave/a.wav"), if update { b"new!" } else { b"wave" })?; // as long as the first
    write_file(&dir.join("unused/b.wav"), b"unused")?;
    let mut builds = Vec::new();
    for id in ["org.example.synth", "org.example.other"] {
        let folder = dir.join(id);
        let bundle = format!("{id}.clap");
        write_file(&folder.join(&bundle), id.as_bytes())?;
        let digest = bundle_digest(&folder.join(&bundle)).map_err(|e| e.to_string())?;
        let sig = key.sign(&build_message("clap", id, release, &plat, &digest));
        builds.push(format!(
            r#"{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{z}","size":1}},"installed":1,"builds":[{{"format":"clap","id":"{id}","version":"{release}","path":"{bundle}","sha256":"{digest}","signatures":[{{"key":"{}","signature":"{}"}}]}}]}}"#,
            sig.key, sig.signature
        ));
    }
    let app = dir.join("app");
    write_file(
        &app.join("app.json"),
        format!(r#"{{"format":"oscairn.app","version":1,"id":"com.example.demo","appVersion":"{release}","name":"Demo","entry":"index.html","permissions":["play"],"builds":{{"{plat}":"bin/demo"}}}}"#).as_bytes(),
    )?;
    write_file(&app.join("index.html"), b"<h1>demo</h1>")?;
    write_file(&app.join("bin/demo"), b"#!/bin/sh\nexit 0\n")?;
    let app_digest = bundle_digest(&app).map_err(|e| e.to_string())?;
    let app_sig = key.sign(&app_message("com.example.demo", release, &plat, &app_digest));
    let manifest = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.pack","name":"Demo Pack","release":"{release}","license":"MIT","dependencies":{{"packages":[]}},"#,
            r#""plugins":[{{"format":"clap","id":"org.example.synth","version":"{release}","name":"Demo Synth"}},{{"format":"clap","id":"org.example.other","version":"{release}","name":"Other Synth"}}],"#,
            r#""parts":[{builds},"#,
            r#"{{"kind":"app","role":"required","id":"com.example.demo","version":"{release}","name":"Demo App","platform":"{plat}","listing":{{"sha256":"{z}","size":1}},"installed":1,"sha256":"{app_digest}","signatures":[{{"key":"{ak}","signature":"{asig}"}}]}},"#,
            r#"{{"kind":"assets","role":"required","id":"org.example.wave","version":"{release}","name":"Waves","license":"MIT","listing":{{"sha256":"{z}","size":1}},"installed":1}},"#,
            r#"{{"kind":"assets","role":"required","id":"org.example.unused","version":"{release}","name":"Unused","license":"MIT","listing":{{"sha256":"{z}","size":1}},"installed":1}},"#,
            r#"{{"kind":"library","role":"required","id":"org.example.pack","version":"{release}","name":"Demo Pack","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":["#,
            r#"{{"kind":"setlist","id":"l1","name":"Night","path":"Setlists/Night"}},"#,
            r#"{{"kind":"performance","id":"p1","name":"Opening","path":"Performances/Opening"}},{{"kind":"performance","id":"p2","name":"Closing","path":"Performances/Closing"}},"#,
            r#"{{"kind":"sound","id":"s1","name":"Lead","path":"Sounds/Lead"}},{{"kind":"sound","id":"s2","name":"Pad","path":"Sounds/Pad"}},"#,
            r#"{{"kind":"org.example.voicing","id":"v1","name":"One","path":"Items/org.example.voicing/One.ovoicing","signatures":[]}},"#,
            r#"{{"kind":"org.example.voicing","id":"v2","name":"Two","path":"Items/org.example.voicing/Two.ovoicing","signatures":[]}}]}},"#,
            r#"{{"kind":"library","role":"optional","id":"org.example.extra","version":"{release}","name":"Extra","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":[{{"kind":"sound","id":"s3","name":"Bonus","path":"Sounds/Bonus"}}]}}"#,
            r#"]}}"#,
        ),
        builds = builds.join(","),
        plat = plat,
        release = release,
        z = z,
        app_digest = app_digest,
        ak = app_sig.key,
        asig = app_sig.signature,
    );
    // Each part has its own listing.
    let manifest = (2..9).fold(manifest, |m, n| m.replacen(&z, &n.to_string().repeat(64), 1));
    let manifest = Manifest::parse(manifest.as_bytes()).map_err(|e| e.to_string())?;
    let olib = home.join(format!("{name}.olib"));
    let sources = [dir.join("org.example.synth"), dir.join("org.example.other"), app, dir.join("wave"), dir.join("unused"), lib, dir.join("extra")];
    let _ = oscairn_package::write::write(&olib, &manifest, &sources, None).map_err(|e| e.to_string())?;
    Ok(olib)
}

/// What is installed under a home, each by a short name.
fn installed_there(home: &Path) -> Vec<&'static str> {
    let plugin = |id: &str| home.join("Plugins/clap").join(plugin_folder_name(id, "1.0.0"));
    let library = home.join("Libraries/org.example.pack");
    [
        ("synth", plugin("org.example.synth")),
        ("other", plugin("org.example.other")),
        ("app", home.join("Apps/com.example.demo@1.0.0")),
        ("wave", home.join("AssetLibraries/org.example.wave")),
        ("unused", home.join("AssetLibraries/org.example.unused")),
        ("night", library.join("Setlists/Night")),
        ("opening", library.join("Performances/Opening")),
        ("closing", library.join("Performances/Closing")),
        ("lead", library.join("Sounds/Lead")),
        ("pad", library.join("Sounds/Pad")),
        ("one", library.join("Items/org.example.voicing/One.ovoicing")),
        ("two", library.join("Items/org.example.voicing/Two.ovoicing")),
        ("bonus", home.join("Libraries/org.example.extra/Sounds/Bonus")),
    ]
    .into_iter()
    .filter(|(_, at)| at.exists())
    .map(|(name, _)| name)
    .collect()
}

fn choice_session(label: &str) -> Result<(TempHome, Session, JsonRpc, String), String> {
    let home = TempHome::new(label)?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let trust = format!(r#"{{"key":"{}","name":"Pub","scope":["plugins","apps"],"revoked":false}}"#, Key::from_seed(&[1u8; 32]).public_key());
    assert!(call(&mut rpc, &mut session, "trust.set", &trust)?.member("result").is_some());
    let file = json::quote(&make_choice_pack(&home.path, "choice", 0)?.to_string_lossy());
    Ok((home, session, rpc, file))
}

/// A document packs to nothing and unpacks to any size: past a document's limit it is refused, not read whole.
#[test]
fn a_performance_past_the_document_limit_is_refused() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("huge-document")?;
    let mut session = Session::new(48000.0, 256)?;
    let file = json::quote(&make_choice_pack(&home.path, "huge", 5 << 20)?.to_string_lossy());
    let r = call(&mut JsonRpc::new(), &mut session, "library.install", &format!(r#"{{"file":{file}}}"#))?;
    assert!(as_str(r.member("error").and_then(|e| e.member("message")))?.contains("performance.json is too large"), "{r:?}");
    assert!(installed_there(&home.path).is_empty());
    Ok(())
}

#[test]
fn chosen_items_bring_what_they_need_and_nothing_else() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (home, mut session, mut rpc, file) = choice_session("choose")?;

    let contents = call(&mut rpc, &mut session, "library.contents", &format!(r#"{{"file":{file}}}"#))?;
    let programs: Vec<(String, String)> = as_array(contents.member("result").and_then(|r| r.member("programs")))?
        .iter()
        .map(|x| Ok((as_str(x.member("kind"))?.to_owned(), as_str(x.member("name"))?.to_owned())))
        .collect::<Result<_, String>>()?;
    assert_eq!(programs, [("plugin", "Demo Synth"), ("plugin", "Other Synth"), ("app", "Demo App")].map(|(k, n)| (k.to_owned(), n.to_owned())));

    let optional: Vec<&Value> = as_array(contents.member("result").and_then(|r| r.member("items")))?.iter().filter(|i| i.member("part").is_some()).collect();
    let [bonus] = optional.as_slice() else { return Err(format!("one item is in an optional part: {optional:?}")) };
    assert_eq!((as_str(bonus.member("id"))?, as_str(bonus.member("part"))?), ("s3", "org.example.extra"));

    // The setlist alone: its Performance, that one's Sound, their plugin, sample and asset library. No app, so no grant.
    let r = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{file},"asLibrary":true,"items":["l1"]}}"#))?;
    let ok = r.member("result").ok_or_else(|| format!("{r:?}"))?;
    assert_eq!(installed_there(&home.path), ["synth", "wave", "night", "opening", "lead"]);
    let notes = as_array(ok.member("notes"))?;
    assert_eq!(as_str(notes.first())?, "What you chose needs these, so they came too: Demo Synth, Lead, Opening");
    assert_eq!(notes.len(), 1, "nothing it needs is missing: {notes:?}");
    let sample = oscairn_package::sha256(b"RIFF-a-sample");
    assert!(home.path.join("assets/user").join(sample.get(..16).unwrap_or_default()).join("hit.wav").is_file(), "its sample is the user's now");

    // More later adds, and what is here is neither copied again nor forgotten by the package's record.
    let r = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{file},"asLibrary":true,"items":["l1","s3"]}}"#))?;
    let ok = r.member("result").ok_or_else(|| format!("{r:?}"))?;
    assert_eq!((as_u64(ok.member("added"))?, as_u64(ok.member("skipped"))?), (1, 3), "{ok:?}");
    let r = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{file},"asLibrary":true,"items":[],"programs":["org.example.other"]}}"#))?;
    assert!(r.member("result").is_some(), "{r:?}");
    assert_eq!(installed_there(&home.path), ["synth", "other", "wave", "night", "opening", "lead", "bonus"]);
    let listed = call(&mut rpc, &mut session, "packages.installed", "{}")?;
    let packages = as_array(listed.member("result").and_then(|r| r.member("packages")))?;
    let mut parts: Vec<String> = as_array(packages.first().and_then(|p| p.member("parts")))?
        .iter()
        .map(|p| Ok(format!("{} {}", as_str(p.member("kind"))?, as_str(p.member("id"))?)))
        .collect::<Result<_, String>>()?;
    parts.sort();
    assert_eq!(packages.len(), 1);
    assert_eq!(parts, ["assets org.example.wave", "build ", "build ", "library org.example.extra", "library org.example.pack"]);
    let r = call(&mut rpc, &mut session, "packages.uninstall", r#"{"id":"org.example.pack"}"#)?;
    assert!(r.member("result").is_some(), "{r:?}");
    let left = installed_there(&home.path);
    assert!(!left.iter().any(|x| ["night", "lead", "bonus"].contains(x)), "one uninstall takes every import: {left:?}");

    // A Sound brings the model item it names, by its content (RFC 0052), and not the other.
    let r = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{file},"asLibrary":true,"items":["s2"]}}"#))?;
    assert!(r.member("result").is_some(), "{r:?}");
    let now = installed_there(&home.path);
    assert!(["pad", "one"].iter().all(|x| now.contains(x)) && !now.contains(&"two") && !now.contains(&"lead"), "{now:?}");
    Ok(())
}

#[test]
fn chosen_items_go_to_the_users_own_storage_with_what_they_need() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (home, mut session, mut rpc, file) = choice_session("choose-own")?;
    for (added, skipped) in [(3, 0), (0, 2)] { // the asset library's file is counted as added
        let r = call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{file},"items":["p1"]}}"#))?;
        let ok = r.member("result").ok_or_else(|| format!("{r:?}"))?;
        assert_eq!((as_u64(ok.member("added"))?, as_u64(ok.member("skipped"))?), (added, skipped), "{ok:?}");
    }
    assert_eq!(installed_there(&home.path), ["synth", "wave"], "nothing locked");
    let q = call(&mut rpc, &mut session, "library.query", "{}")?;
    let mut names: Vec<&str> = as_array(q.member("result").and_then(|r| r.member("items")))?.iter().map(|i| as_str(i.member("name"))).collect::<Result<_, _>>()?;
    names.sort_unstable();
    assert_eq!(names, ["Lead", "Opening"]);
    Ok(())
}

#[test]
fn a_chosen_plugin_or_app_adds_no_items() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (home, mut session, mut rpc, file) = choice_session("choose-programs")?;
    let mut install = |rest: &str| call(&mut rpc, &mut session, "library.install", &format!(r#"{{"file":{file},"asLibrary":true,{rest}}}"#));

    // Refused whole: nothing chosen, an unknown ID, an ID of the wrong type.
    assert_eq!(err_code(&install(r#""items":[],"programs":[]"#)?)?, "-32602");
    assert_eq!(err_msg(&install(r#""programs":["org.example.nothing"]"#)?)?, "refused: no plugin or app org.example.nothing in that package");
    assert_eq!(err_msg(&install(r#""items":["../s1"],"programs":["org.example.synth"]"#)?)?, "refused: no item ../s1 in that package");
    assert!(install(r#""programs":[7]"#)?.member("error").is_some());
    assert!(installed_there(&home.path).is_empty());

    let r = install(r#""items":[],"programs":["org.example.other"]"#)?;
    assert!(r.member("result").is_some(), "{r:?}");
    assert_eq!(installed_there(&home.path), ["other"]);
    // A chosen app still waits for its permissions.
    assert_eq!(err_reason(&install(r#""programs":["com.example.demo"]"#)?)?, "permissions");
    let grant = format!(r#""grant":{{"com.example.demo":{{"version":"1.0.0","key":"{}","permissions":["play"]}}}}"#, Key::from_seed(&[1u8; 32]).public_key());
    let r = install(&format!(r#""items":["s2"],"programs":["com.example.demo"],{grant}"#))?;
    assert!(r.member("result").is_some(), "{r:?}");
    assert_eq!(installed_there(&home.path), ["other", "app", "pad", "one"]);
    Ok(())
}

/// The last release of a repository: nothing behind it to fetch, its index entry as given.
fn listed(id: &str, version: &str, publisher: &Key, plugins: &[String]) -> PublishedPkg {
    PublishedPkg {
        id: id.to_owned(),
        name: id.to_owned(),
        version: version.to_owned(),
        publisher_key_id: key_id(&publisher.public_key()),
        manifest_sha: "a".repeat(64),
        manifest_size: 1,
        sig_sha: "b".repeat(64),
        sig_size: 1,
        parts_json: "[]".to_owned(),
        plugins_json: plugins.join(","),
        yanked: String::new(),
        needs: String::new(),
    }
}

/// A device that knows one repository, a folder, its root key trusted for repositories; the official one is off.
struct Shelf {
    home: TempHome,
    session: Session,
    rpc: JsonRpc,
    repo: PathBuf,
    root: Key,
    index: Key,
}

impl Shelf {
    fn new(label: &str) -> Result<Self, String> {
        let home = TempHome::new(label)?;
        let repo = home.path.join("repo");
        let mut s = Shelf { session: Session::new(48000.0, 256)?, rpc: JsonRpc::new(), repo, root: Key::from_seed(&[30u8; 32]), index: Key::from_seed(&[31u8; 32]), home };
        let (at, key) = (json::quote(&s.repo.to_string_lossy()), s.root.public_key());
        for (method, params) in [
            ("packages.addRepository", format!(r#"{{"address":{at},"key":"{key}","name":"Shelf"}}"#)),
            ("packages.enableRepository", r#"{"address":"https://packages.oscairn.org","enabled":false}"#.to_owned()),
        ] {
            let r = s.call(method, &params)?;
            assert!(r.member("result").is_some(), "{r:?}");
        }
        Ok(s)
    }

    fn publish(&self, serial: u64, pkgs: &[PublishedPkg]) -> Result<(), String> {
        write_repo_index(&self.repo, &self.root, &self.index, serial, pkgs)
    }

    fn call(&mut self, method: &str, params: &str) -> Result<Value, String> {
        call(&mut self.rpc, &mut self.session, method, params)
    }

    /// A job run to its end.
    fn job(&mut self, method: &str, params: &str) -> Result<Value, String> {
        let r = self.call(method, params)?;
        let id = as_u64(r.member("result").and_then(|r| r.member("job"))).map_err(|e| format!("{e}: {r:?}"))?;
        poll_job(&mut self.rpc, &mut self.session, id)
    }

    /// What a lookup says of each plugin, "status reason detail package@version:checked ...", with the reply.
    fn lookup(&mut self, params: &str) -> Result<(Vec<String>, Value), String> {
        let done = self.job("packages.lookup", params)?;
        assert_eq!(as_str(done.member("state"))?, "done", "{done:?}");
        let l = done.member("lookup").ok_or("no lookup")?.clone();
        let mut out = Vec::new();
        for p in as_array(l.member("plugins"))? {
            let mut words: Vec<String> = Vec::new();
            for k in ["status", "reason", "detail"] {
                words.push(as_str(p.member(k))?.to_owned());
            }
            for c in as_array(p.member("candidates"))? {
                words.push(format!("{}@{}:{}", as_str(c.member("package"))?, as_str(c.member("version"))?, as_str(c.member("checked"))?));
            }
            words.retain(|w| !w.is_empty());
            out.push(words.join(" "));
        }
        Ok((out, l))
    }
}

/// `packages.lookup`'s plugins, each (id, version, locked).
fn wanted(list: &[(&str, &str, &str)], rest: &str) -> String {
    let one = |(id, version, sha): &(&str, &str, &str)| {
        let sha = if sha.is_empty() { String::new() } else { format!(r#","sha256":"{sha}""#) };
        format!(r#"{{"format":"clap","id":"{id}","version":"{version}"{sha}}}"#)
    };
    format!(r#"{{"plugins":[{}]{rest}}}"#, list.iter().map(one).collect::<Vec<_>>().join(","))
}

#[test]
fn a_missing_plugin_is_found_by_its_exact_id_and_offered_only_when_it_can_be_shown() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("lookup-rules")?;
    let (publisher, here, sha) = (Key::from_seed(&[32u8; 32]), platform(), "c".repeat(64));
    let elsewhere = if here == "linux-arm64" { "macos-arm64" } else { "linux-arm64" };
    let of = |ids: &[&str], platform: &str| -> Vec<String> { ids.iter().map(|id| offer("clap", id, "1.0.0", platform)).collect() };
    let mut yanked = listed("org.example.duo", "2.1.0", &publisher, &of(&["org.example.a", "org.example.b"], &here));
    yanked.yanked = "clicks".to_owned();
    let mut again = listed("org.example.duo", "2.2.0", &publisher, &of(&["org.example.a", "org.example.b"], &here));
    again.yanked = "clicks still".to_owned();
    let mut old = listed("org.example.old", "1.0.0", &publisher, &of(&["org.example.old"], &here));
    old.yanked = "loses its patch".to_owned();
    let mut system = listed("org.example.system", "1.0.0", &publisher, &of(&["org.example.system"], &here));
    system.needs = "999.0".to_owned();
    s.publish(
        1,
        &[
            yanked,
            listed("org.example.duo", "1.0.0", &publisher, &of(&["org.example.a", "org.example.b"], &here)),
            listed("org.example.duo", "2.0.0", &publisher, &of(&["org.example.a", "org.example.b"], &here)),
            again,
            old,
            system,
            listed("org.example.far", "1.0.0", &publisher, &of(&["org.example.far"], elsewhere)),
            listed("org.example.next", "1.0.0", &publisher, &[offer("clap", "org.example.next", "3.0.0", &here), offer("clap", "org.example.next", "0.9.0", &here)]),
        ],
    )?;

    // Never read: said so, not "not found"; and nothing was read to say it.
    let ask = [("org.example.b", "1.0.0", sha.as_str())];
    let (said, l) = s.lookup(&wanted(&ask, ""))?;
    assert_eq!(said, ["notRead"], "{l:?}");
    assert!(!s.home.path.join("Repositories").exists());

    // Read once; then found with the repository gone: a lookup itself reads no network.
    let (said, _) = s.lookup(&wanted(&ask, r#","refresh":true"#))?;
    assert_eq!(said, ["available org.example.duo@2.0.0:digest"], "a two-plugin package by its second plugin's ID, its newest release not yanked");
    let gone = s.home.path.join("gone");
    fs::rename(&s.repo, &gone).map_err(|e| e.to_string())?;
    let (said, l) = s.lookup(&wanted(
        &[
            ("org.example.b", "1.0.0", &sha),
            ("org.example.b", "1.0.0", ""),
            ("ORG.example.b", "1.0.0", &sha),
            ("org.example.b", "1.0", &sha),
            ("org.example", "1.0.0", &sha),
            ("org.example.old", "1.0.0", &sha),
            ("org.example.system", "1.0.0", &sha),
            ("org.example.far", "1.0.0", &sha),
            ("org.example.next", "1.0.0", &sha),
            ("org.example.next", "4.0.0", &sha),
        ],
        "",
    ))?;
    assert_eq!(
        said,
        [
            "available org.example.duo@2.0.0:digest",
            "unavailable publisher Shelf", // no locked build and no installed copy: nothing shows it is the same plugin
            "notFound",
            "notFound", // the same number written another way is another version
            "notFound",
            "available org.example.old@1.0.0:digest",
            "unavailable system 999.0",
            "unavailable platform",
            "newer 3.0.0",
            "notFound",
        ],
        "{l:?}"
    );
    let old = as_array(l.member("plugins"))?.get(5).and_then(|p| as_array(p.member("candidates")).ok()?.first().cloned()).ok_or("no candidate")?;
    assert_eq!(as_str(old.member("yanked"))?, "loses its patch");
    assert_eq!(as_str(old.member("repositoryName"))?, "Shelf");

    // A refresh that fails says why and looks in what was read before.
    let (said, l) = s.lookup(&wanted(&ask, r#","refresh":true"#))?;
    assert_eq!(said, ["available org.example.duo@2.0.0:digest"]);
    let looked = as_array(l.member("repositories"))?.first().ok_or("no repository")?;
    assert!(!as_str(looked.member("error"))?.is_empty() && looked.member("read") == Some(&Value::Bool(true)), "{looked:?}");

    // Off, or its key no longer trusted: not looked in.
    let at = json::quote(&s.repo.to_string_lossy());
    let _ = s.call("packages.enableRepository", &format!(r#"{{"address":{at},"enabled":false}}"#))?;
    assert_eq!(s.lookup(&wanted(&ask, ""))?.0, ["notFound"]);
    let _ = s.call("packages.enableRepository", &format!(r#"{{"address":{at},"enabled":true}}"#))?;
    let revoke = format!(r#"{{"key":"{}","name":"T","scope":["repositories"],"revoked":true}}"#, s.root.public_key());
    let _ = s.call("trust.set", &revoke)?;
    assert_eq!(s.lookup(&wanted(&ask, ""))?.0, ["notRead"]);
    Ok(())
}

#[test]
fn a_withdrawn_release_is_never_offered() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("lookup-withdrawn")?;
    let (publisher, sha) = (Key::from_seed(&[32u8; 32]), "c".repeat(64));
    s.publish(1, &[listed("org.example.a", "1.0.0", &publisher, &[offer("clap", "org.example.a", "1.0.0", &platform())])])?;
    let ask = wanted(&[("org.example.a", "1.0.0", &sha)], "");
    let _ = s.lookup(&ask.replace("]}", r#"],"refresh":true}"#))?;
    assert_eq!(s.lookup(&ask)?.0, ["available org.example.a@1.0.0:digest"]);
    let kept = s.home.path.join("Repositories").join(s.root.public_key()).join("org.example.repo.revocations.json");
    let list = |versions: &str, builds: &str| format!(r#"{{"format":"oscairn.repository-revocations","version":1,"keys":[],"versions":[{versions}],"builds":[{builds}]}}"#);
    write_file(&kept, list(r#"{"id":"org.example.a","version":"1.0.0","reason":"malware","date":"2026-01-01"}"#, "").as_bytes())?;
    assert_eq!(s.lookup(&ask)?.0, ["unavailable withdrawn malware"]);
    write_file(&kept, list("", &format!(r#"{{"sha256":"{sha}","reason":"bad build","date":"2026-01-01"}}"#)).as_bytes())?;
    assert_eq!(s.lookup(&ask)?.0, ["unavailable withdrawn bad build"], "its locked build is the withdrawn one");
    write_file(&kept, list("", "").as_bytes())?;
    let revoke = format!(r#"{{"key":"{}","name":"T","scope":["plugins"],"revoked":true}}"#, publisher.public_key());
    let _ = s.call("trust.set", &revoke)?;
    assert_eq!(s.lookup(&ask)?.0, ["unavailable withdrawn its publisher's key is revoked on this device"]);
    Ok(())
}

#[test]
fn a_hostile_lookup_or_index_is_refused_or_left_out() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("lookup-hostile")?;
    let sha = "c".repeat(64);
    for bad in [
        r#"{"plugins":7}"#.to_owned(),
        r#"{"plugins":[7]}"#.to_owned(),
        r#"{"plugins":[{"format":"clap","id":"a"}]}"#.to_owned(),
        r#"{"plugins":[{"format":"vst3","id":"a","version":"1"}]}"#.to_owned(),
        r#"{"plugins":[],"look":true}"#.to_owned(),
        r#"{"plugins":[],"refresh":1}"#.to_owned(),
        wanted(&[("", "1", "")], ""),
        wanted(&[("a b", "1", "")], ""),
        wanted(&[("a", "", "")], ""),
        wanted(&[(&"a".repeat(257), "1", "")], ""),
        wanted(&[("a", "1", "abc")], ""),
        wanted(&[("a", "1", &"C".repeat(64))], ""),
        format!(r#"{{"plugins":[{}]}}"#, vec!["{}"; 4097].join(",")),
    ] {
        assert_eq!(err_code(&s.call("packages.lookup", &bad)?)?, "-32602", "{}", bad.get(..80).unwrap_or(&bad));
    }
    // `locked` always names a build.
    let at = json::quote(&s.repo.to_string_lossy());
    for locked in [r#"[{"format":"clap","id":"a","version":"1"}]"#, r#"[{"format":"clap","id":"a","version":"1","sha256":""}]"#, "7"] {
        assert_eq!(err_code(&s.call("packages.install", &format!(r#"{{"source":{at},"id":"p","locked":{locked}}}"#))?)?, "-32602", "{locked}");
    }

    // Entries that are no plugin are left out; the ones beside them are found, and the Catalog still reads.
    let good = offer("clap", "org.example.a", "1.0.0", &platform());
    let odd = [
        "7".to_owned(),
        "null".to_owned(),
        r#"{"format":"clap","id":7,"version":"1.0.0","platforms":[]}"#.to_owned(),
        r#"{"format":"vst3","id":"org.example.v","version":"1.0.0","platforms":[]}"#.to_owned(),
        r#"{"format":"clap","id":"org.example.s p","version":"1.0.0","platforms":7}"#.to_owned(),
        good,
        r#"{"format":"clap","id":"org.example.n","version":"1.0.0","platforms":{"a":1}}"#.to_owned(),
    ];
    s.publish(5, &[listed("org.example.odd", "1.0.0", &Key::from_seed(&[32u8; 32]), &odd)])?;
    let ask = wanted(&[("org.example.a", "1.0.0", &sha), ("org.example.n", "1.0.0", &sha)], "");
    let found = ["available org.example.odd@1.0.0:digest", "unavailable platform"];
    assert_eq!(s.lookup(&ask.replace("]}", r#"],"refresh":true}"#))?.0, found);
    let listing = s.job("packages.list", &format!(r#"{{"source":{at}}}"#))?;
    assert_eq!(as_str(listing.member("state"))?, "done", "{listing:?}");
    assert!(listing.member("lookup").is_none(), "only a lookup's job answers with one");

    // A kept index that is damaged, older than one seen, or one of two under the key is not looked in.
    let folder = s.home.path.join("Repositories").join(s.root.public_key());
    let kept = folder.join("org.example.repo.index.json");
    let whole = fs::read_to_string(&kept).map_err(|e| e.to_string())?;
    write_file(&kept, whole.replace(r#""serial":5"#, r#""serial":4"#).as_bytes())?;
    assert_eq!(s.lookup(&ask)?.0, ["notRead", "notRead"]);
    write_file(&kept, whole.get(..whole.len() / 2).unwrap_or_default().as_bytes())?;
    let (said, l) = s.lookup(&ask)?;
    assert_eq!(said, ["notRead", "notRead"]);
    assert!(!as_str(as_array(l.member("repositories"))?.first().and_then(|r| r.member("error")))?.is_empty());
    write_file(&kept, whole.as_bytes())?;
    assert_eq!(s.lookup(&ask)?.0, found);
    write_file(&folder.join("org.example.second.index.json"), whole.as_bytes())?;
    assert_eq!(s.lookup(&ask)?.0, ["notRead", "notRead"]);
    Ok(())
}

/// One package whose build of a plugin is `bytes`, published by `key`.
fn one_plugin(s: &Shelf, package: &str, plugin: &str, version: &str, bytes: &[u8], key: &Key) -> Result<(PublishedPkg, String), String> {
    let build = s.home.path.join(format!("src-{package}-{version}"));
    write_file(&build.join("synth.clap"), bytes)?;
    let digest = bundle_digest(&build.join("synth.clap")).map_err(|e| e.to_string())?;
    let sig = key.sign(&build_message("clap", plugin, version, &platform(), &digest));
    let manifest = Manifest::parse(
        format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"{package}","name":"Synth","release":"{version}","license":"MIT","dependencies":{{"packages":[]}},"#,
                r#""plugins":[{{"format":"clap","id":"{plugin}","version":"{version}","name":"Synth"}}],"#,
                r#""parts":[{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{z}","size":1}},"installed":1,"builds":[{{"format":"clap","id":"{plugin}","version":"{version}","path":"synth.clap","sha256":"{digest}","signatures":[{{"key":"{k}","signature":"{sig}"}}]}}]}}]}}"#,
            ),
            package = package,
            plugin = plugin,
            version = version,
            plat = platform(),
            z = "1".repeat(64),
            digest = digest,
            k = sig.key,
            sig = sig.signature,
        )
        .as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    let olib = s.home.path.join(format!("{package}-{version}.olib"));
    let _ = oscairn_package::write::write(&olib, &manifest, std::slice::from_ref(&build), Some(key)).map_err(|e| e.to_string())?;
    Ok((publish_olib_to_repo(&s.repo, &olib, key)?, digest))
}

#[test]
fn a_locked_install_takes_only_the_build_it_was_saved_with() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("lookup-locked")?;
    let (publisher, other) = (Key::from_seed(&[32u8; 32]), Key::from_seed(&[33u8; 32]));
    let plugin = "org.example.synth";
    let (first, digest) = one_plugin(&s, "org.example.pack", plugin, "1.0.0", b"saved with this", &publisher)?;
    let (second, _) = one_plugin(&s, "org.example.pack", plugin, "2.0.0", b"the next one", &publisher)?;
    let (twin, _) = one_plugin(&s, "org.example.twin", plugin, "2.0.0", b"somebody else's", &other)?;
    s.publish(1, &[first, second, twin])?;
    for key in [&publisher, &other] {
        let _ = s.call("trust.set", &format!(r#"{{"key":"{}","name":"T","scope":["plugins"],"revoked":false}}"#, key.public_key()))?;
    }
    let at = json::quote(&s.repo.to_string_lossy());
    let install = |s: &mut Shelf, locked: &str| s.job("packages.install", &format!(r#"{{"source":{at},"id":"org.example.pack","version":"1.0.0","locked":[{locked}]}}"#));
    let lock = |id: &str, sha: &str| format!(r#"{{"format":"clap","id":"{id}","version":"1.0.0","sha256":"{sha}"}}"#);
    let store = s.home.path.join("Plugins/clap");

    let r = install(&mut s, &format!("{},{}", lock(plugin, &"d".repeat(64)), lock("org.example.absent", &digest)))?;
    assert_eq!((as_str(r.member("state"))?, as_str(r.member("reason"))?), ("failed", "other-build"), "{r:?}");
    assert_eq!(as_str(r.member("error"))?, "refused: not the build this was saved with: org.example.synth 1.0.0, org.example.absent 1.0.0");
    assert!(!store.join(plugin_folder_name(plugin, "1.0.0")).exists(), "nothing was installed");
    let r = install(&mut s, &lock(plugin, &digest))?;
    assert_eq!(as_str(r.member("state"))?, "done", "{r:?}");
    assert!(store.join(plugin_folder_name(plugin, "1.0.0")).join(platform()).join("synth.clap").is_file());

    // With a copy here, its publisher's other version needs no locked build; another publisher's of the same ID still does.
    let (said, _) = s.lookup(&wanted(&[(plugin, "1.0.0", ""), (plugin, "2.0.0", "")], ""))?;
    assert_eq!(said, ["installed", "available org.example.pack@2.0.0:publisher"]);

    // A second repository with the same package: the one the installed copy came from is offered first, whatever the order.
    let (mirror, root) = (s.home.path.join("mirror"), Key::from_seed(&[34u8; 32]));
    let ids = [offer("clap", plugin, "2.0.0", &platform())];
    write_repo_index(&mirror, &root, &s.index, 1, &[listed("org.example.pack", "2.0.0", &publisher, &ids)])?;
    let (mirror, recorded) = (mirror.to_string_lossy().into_owned(), s.home.path.join("packages.json"));
    let _ = s.call("packages.addRepository", &format!(r#"{{"address":{},"key":"{}","name":"Mirror"}}"#, json::quote(&mirror), root.public_key()))?;
    let ask = wanted(&[(plugin, "2.0.0", "")], r#","refresh":true"#);
    let names = |l: &Value| -> Result<Vec<String>, String> {
        let first = as_array(l.member("plugins"))?.first().ok_or("no plugin")?;
        as_array(first.member("candidates"))?.iter().map(|c| as_str(c.member("repositoryName")).map(str::to_owned)).collect()
    };
    assert_eq!(names(&s.lookup(&ask)?.1)?, ["Shelf", "Mirror"]);
    let record = fs::read_to_string(&recorded).map_err(|e| e.to_string())?;
    let from = json::quote(&s.repo.to_string_lossy());
    assert!(record.contains(&from), "{record}");
    write_file(&recorded, record.replace(&from, &json::quote(&mirror)).as_bytes())?;
    assert_eq!(names(&s.lookup(&ask)?.1)?, ["Mirror", "Shelf"]);

    // A record of another build than the one here vouches for no publisher.
    let other_build = record.replacen(r#""signers":"#, r#""otherBuild":true,"signers":"#, 1).replacen(r#""otherBuild":false,"#, "", 1);
    write_file(&recorded, other_build.as_bytes())?;
    assert_eq!(s.lookup(&wanted(&[(plugin, "2.0.0", "")], ""))?.0, ["unavailable publisher Shelf"]);
    Ok(())
}

#[test]
fn with_no_plugins_named_the_open_performances_missing_ones_are_looked_up() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("lookup-open")?;
    let (plugin, here, sha) = ("org.example.gone", platform(), "c".repeat(64));
    s.publish(1, &[listed("org.example.pack", "1.0.0", &Key::from_seed(&[32u8; 32]), &[offer("clap", plugin, "1.0.0", &here)])])?;
    assert_eq!(s.lookup(r#"{"refresh":true}"#)?.0, Vec::<String>::new(), "an empty Performance misses nothing");

    let node = |n: u32| {
        format!(
            r#"{{"key":"node-00000{n}","name":"Synth {n}","plugin":{{"format":"clap","id":"{plugin}","version":"1.0.0","pathHint":"/nonexistent/gone.clap"}},"engine":"node-00000{n}","inputs":[],"outputs":[{{"id":0,"channels":2,"flags":0}}],"noteInputs":0,"noteOutputs":0,"assets":[],"enabled":true,"sound":null}}"#
        )
    };
    let lock = |platform: &str, sha: &str| format!(r#"{{"format":"clap","id":"{plugin}","version":"1.0.0","platform":"{platform}","sha256":"{sha}"}}"#);
    let elsewhere = if here == "linux-arm64" { "macos-arm64" } else { "linux-arm64" };
    let bank = format!("[{}]", vec![r#"{"note":36,"channel":-1,"velocity":0,"pressure":"none"}"#; 16].join(","));
    let banks = format!("[{}]", vec![bank; 8].join(","));
    let doc = format!(
        concat!(
            r#"{{"format":"oscairn.performance","version":14,"info":{{"id":"0123456789abcdef","name":"Gone","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null}},"#,
            r#""libraries":[],"dependencies":{{"items":[]}},"transport":{{"tempo":120,"clockSource":"internal"}},"audioInputs":[],"audioOutputs":[{{"id":0,"channels":2,"flags":0}}],"#,
            r#""nodes":[{},{}],"wires":[],"parts":[],"mappings":[],"pads":{{"bank":0,"banks":{banks}}},"key":{{"root":0,"scale":[0,2,4,5,7,9,11]}},"master":{{"level":1,"pan":0}},"#,
            r#""scenes":[],"sceneUntouched":[],"scene":0,"controls":[],"assignments":[],"lock":{{"plugins":[{},{}]}}}}"#,
        ),
        node(1),
        node(2),
        lock(elsewhere, &"d".repeat(64)),
        lock(&here, &sha),
        banks = banks,
    );
    let dir = s.home.path.join("Gone.oscairn");
    write_file(&dir.join("performance.json"), doc.as_bytes())?;
    for n in 1..=2 {
        write_file(&dir.join(format!("nodes/node-00000{n}/snapshot")), b"")?;
    }
    let loaded = s.call("performance.load", &format!(r#"{{"directory":{}}}"#, json::quote(&dir.to_string_lossy())))?;
    assert!(loaded.member("result").is_some(), "{loaded:?}");
    assert_eq!(s.session.session_status().failures.len(), 2, "both stand in");

    let (said, l) = s.lookup("{}")?;
    assert_eq!(said, ["available org.example.pack@1.0.0:digest"], "once, by this platform's locked build");
    assert_eq!(as_str(as_array(l.member("plugins"))?.first().and_then(|p| p.member("sha256")))?, sha);
    assert!(!s.home.path.join("Plugins").exists(), "a lookup installs nothing");
    Ok(())
}

/// What the installs under a home left that the player can see: every file but the caches and the stores that only grow, by
/// its bytes; of the asset index the time of a file is left out, as a copy has its own.
fn everything(home: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut out = BTreeMap::new();
    let mut folders = vec![home.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).map_err(|e| e.to_string())?.flatten() {
            let path = entry.path();
            let name = path.strip_prefix(home).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            let left_out = ["src-", "library", "Parts", ".download", "assets/store", "assets/user", "assets/samples", "assets/waveforms", "assets/index/user"];
            if name.ends_with(".olib") || name.ends_with(".lock") || left_out.iter().any(|l| name.starts_with(l)) {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let bytes = fs::read(&path).map_err(|e| format!("{name}: {e}"))?;
            let bytes = if name.starts_with("assets/index/") {
                let lines = String::from_utf8_lossy(&bytes).lines().map(|l| l.split('\t').enumerate().filter(|(i, _)| *i != 1).map(|(_, f)| f).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>();
                lines.join("\n").into_bytes()
            } else if name == "assets/libraries.tsv" {
                let lines = String::from_utf8_lossy(&bytes).lines().filter(|l| !l.starts_with("user\t")).map(str::to_owned).collect::<Vec<_>>();
                lines.join("\n").into_bytes()
            } else {
                bytes
            };
            if !(bytes.is_empty() && name.starts_with("assets/")) {
                out.insert(name, bytes); // a registry of nothing is none
            }
        }
    }
    Ok(out)
}

/// library.install's parameters for that package, its app confirmed: locked and whole, or a choice into the user's own
/// storage (which takes no item of a type not known here).
fn install_params(file: &Path, release: &str, as_library: bool) -> String {
    let (file, key) = (json::quote(&file.to_string_lossy()), Key::from_seed(&[1u8; 32]).public_key());
    let choice = if as_library { "" } else { r#""items":["l1","s3"],"programs":["com.example.demo"],"# };
    format!(r#"{{"file":{file},"asLibrary":{as_library},{choice}"grant":{{"com.example.demo":{{"version":"{release}","key":"{key}","permissions":["play"]}}}}}}"#)
}

/// `cut_child` in a process of its own that ends at `point`: an install by its parameters, or a start alone (none).
fn cut_at(home: &TempHome, point: &str, install: &str) -> Result<Option<i32>, String> {
    let mut child = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    child.args(["--exact", "cut_child"]).env("OSCAIRN_DATA_HOME", &home.path).env("OSCAIRN_INSTALL_FAULT", format!("cut {point}"));
    child.env("OSCAIRN_TEST_CUT", install);
    let ended = child.output().map_err(|e| e.to_string())?;
    if ended.status.code() != Some(86) {
        eprintln!("{}", String::from_utf8_lossy(&ended.stdout));
    }
    Ok(ended.status.code())
}

/// Nothing by itself: cut_at runs it.
#[test]
fn cut_child() -> Result<(), String> {
    let Ok(install) = std::env::var("OSCAIRN_TEST_CUT") else { return Ok(()) };
    let mut session = Session::new(48000.0, 256)?;
    if !install.is_empty() {
        let r = call(&mut JsonRpc::new(), &mut session, "library.install", &install)?;
        assert!(r.member("result").is_some(), "{r:?}");
    }
    Ok(())
}

/// The undo lists of installs that are not whole.
fn undo_lists(home: &Path) -> Vec<PathBuf> {
    let folders = fs::read_dir(home).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".install-"));
    folders.map(|e| e.path().join("undo.jsonl")).filter(|f| f.exists()).collect()
}

/// #877: the power goes at each point of an install, the first one or an update, locked or into the user's own storage: the
/// next start has all of what was there before, also when it is cut itself, and after the last point all of the new.
#[test]
fn an_install_cut_short_is_taken_back_whole_at_the_next_start() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for (as_library, update) in [(true, false), (true, true), (false, false), (false, true)] {
        let (home, mut session, mut rpc, _) = choice_session("cut")?;
        let release = if update { "2.0.0" } else { "1.0.0" };
        if update {
            let r = call(&mut rpc, &mut session, "library.install", &install_params(&home.path.join("choice.olib"), "1.0.0", as_library))?;
            assert!(r.member("result").is_some(), "{r:?}");
        }
        drop(session);
        let install = install_params(&make_release(&home.path, "next", 0, release)?, release, as_library);
        let before = everything(&home.path)?;
        for point in ["assets", "builds", "libraries", "apps", "record"] {
            let what = format!("cut after the {point}, as library: {as_library}, update: {update}");
            assert_eq!(cut_at(&home, point, &install)?, Some(86), "{what}");
            assert_ne!(everything(&home.path)?, before, "{what}: it was in the middle");
            let lists = undo_lists(&home.path);
            let [list] = lists.as_slice() else { return Err(format!("{what}: one undo list: {lists:?}")) };
            oscairn_control::files::library::remove_stale_staging(&home.path);
            assert_eq!(undo_lists(&home.path), lists, "{what}: the copies are still needed");
            // A list held is of an install still running, in this process or another.
            let held = fs::OpenOptions::new().read(true).append(true).open(list).map_err(|e| e.to_string())?;
            held.try_lock().map_err(|e| e.to_string())?;
            drop(Session::new(48000.0, 256)?);
            assert_eq!(undo_lists(&home.path), lists, "{what}: a running install is left alone");
            drop(held);
            // The start that takes it back is cut too.
            assert_eq!(cut_at(&home, "undo", "")?, Some(86), "{what}, then in the start");
            // And the last line it was writing is only half there.
            fs::OpenOptions::new().append(true).open(list).and_then(|mut f| std::io::Write::write_all(&mut f, br#"["folder","Libra"#)).map_err(|e| e.to_string())?;
            drop(Session::new(48000.0, 256)?);
            let after = everything(&home.path)?;
            let differ: Vec<&String> = before.keys().chain(after.keys()).filter(|k| before.get(*k) != after.get(*k)).collect();
            assert!(differ.is_empty(), "{what}: not as before: {differ:?}");
        }
        assert_eq!(cut_at(&home, "commit", &install)?, Some(86));
        assert!(undo_lists(&home.path).is_empty(), "the install is whole");
        let mut session = Session::new(48000.0, 256)?;
        let after = everything(&home.path)?;
        for made in ["Apps/com.example.demo@", "AssetLibraries/org.example.wave/", "Plugins/clap/org.example.synth@"] {
            assert!(after.keys().any(|k| k.starts_with(&format!("{made}{release}"))), "{made}{release} stays");
        }
        let listed = call(&mut rpc, &mut session, "packages.installed", "{}")?;
        let packages = as_array(listed.member("result").and_then(|r| r.member("packages")))?;
        assert_eq!(as_str(packages.first().and_then(|p| p.member("version")))?, release);
    }
    Ok(())
}

/// A list that names a place outside the data folder is not followed, and its folder stays.
#[test]
fn an_undo_list_never_reaches_outside_the_data_folder() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("undo-outside")?;
    let mine = home.path.join("data/mine.txt");
    write_file(&mine, b"mine")?;
    let data = home.path.join("data/home");
    std::env::set_var("OSCAIRN_DATA_HOME", &data);
    for (n, line) in [r#"["file","../mine.txt","",""]"#.to_owned(), format!(r#"["file",{},"",""]"#, json::quote(&mine.to_string_lossy())), "no list".to_owned()].iter().enumerate() {
        let list = data.join(format!(".install-1-{n}/undo.jsonl"));
        write_file(&list, format!("{line}\n").as_bytes())?;
        drop(Session::new(48000.0, 256)?);
        assert!(mine.is_file() && list.is_file(), "{line}");
    }
    Ok(())
}

/// A signed library package at `<id>-<version>.olib`: `files` as its part's, `items` as the manifest's JSON, needing `needs`.
fn library_file(s: &Shelf, id: &str, version: &str, needs: &[(&str, &str)], files: &[(&str, &[u8])], items: &str, key: &Key) -> Result<PathBuf, String> {
    let src = s.home.path.join(format!("src-{id}-{version}"));
    for (path, bytes) in files {
        write_file(&src.join(path), bytes)?;
    }
    let needs: Vec<String> = needs.iter().map(|(id, v)| format!(r#"{{"id":"{id}","version":"{v}"}}"#)).collect();
    let manifest = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"{id}","name":"{id}","release":"{v}","license":"MIT","dependencies":{{"packages":[{needs}]}},"plugins":[],"#,
            r#""parts":[{{"kind":"library","role":"required","id":"{id}","version":"{v}","name":"{id}","listing":{{"sha256":"{z}","size":1}},"installed":1,"items":[{items}]}}]}}"#,
        ),
        id = id,
        v = version,
        needs = needs.join(","),
        z = "1".repeat(64),
        items = items,
    );
    let olib = s.home.path.join(format!("{id}-{version}.olib"));
    let _ = oscairn_package::write::write(&olib, &Manifest::parse(manifest.as_bytes()).map_err(|e| e.to_string())?, &[src], Some(key)).map_err(|e| e.to_string())?;
    Ok(olib)
}

/// A library package that holds one Sound named after it.
fn sound_file(s: &Shelf, id: &str, version: &str, needs: &[(&str, &str)], key: &Key) -> Result<PathBuf, String> {
    let doc = format!(
        r#"{{"format":"oscairn.sound","version":9,"info":{{"id":"{id}","name":"{id}","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null}},"dependencies":{{"items":[]}},"nodes":[]}}"#
    );
    let item = format!(r#"{{"kind":"sound","id":"{id}","name":"{id}","path":"Sounds/{id}","signatures":[]}}"#);
    library_file(s, id, version, needs, &[(&format!("Sounds/{id}/sound.json"), doc.as_bytes())], &item, key)
}

/// A waveform as `org.oscairn.sample-types` keeps it: its path in a package, and its bytes.
fn a_waveform(seed: u8) -> Result<(String, Vec<u8>), String> {
    use samplepack::waveform::{build, KeyBank, Waveform};
    let bank = KeyBank { key_lo: 0, key_hi: 127, vel_lo: 1, vel_hi: 127, root: 60, sample: 0, ..KeyBank::default() };
    let mut out = vec![0u8; 8192];
    let len = build(&[bank], &[[seed; 32]], &mut out).map_err(|e| format!("{e:?}"))?;
    out.truncate(len);
    let id: String = Waveform::parse(&out).map_err(|e| format!("{e:?}"))?.id().iter().map(|b| format!("{b:02x}")).collect();
    Ok((format!("Items/org.oscairn.sample-types.waveform/{id}.owf"), out))
}

const FACTORY: &str = "org.example.factory";

/// The packages of #892's fresh unit, published: the sample types, a synth, its model pack (which needs both) and a second
/// synth. Returns the factory library's file, not published: it needs the model pack and the second synth, and holds a
/// waveform, whose type only the sample types declare.
fn fresh_unit(s: &mut Shelf, key: &Key) -> Result<PathBuf, String> {
    let types = Path::new(env!("CARGO_MANIFEST_DIR")).join("../types/org.oscairn.sample-types");
    let read = |f: &str| fs::read(types.join(f)).map_err(|e| e.to_string());
    let (sample, waveform) = (read("sample.json")?, read("waveform.json")?);
    let declared: [(&str, &[u8]); 2] = [("Types/org.oscairn.sample-types/sample.json", &sample), ("Types/org.oscairn.sample-types/waveform.json", &waveform)];
    let types = library_file(s, "org.oscairn.sample-types", "1.0.0", &[], &declared, "", key)?;
    let (model, model_bytes) = a_waveform(1)?;
    let model = library_file(s, "org.example.fm.yamaha", "1.0.0", &[("org.oscairn.sample-types", "1.0.0"), ("org.example.fm", "0.4.0")], &[(&model, &model_bytes)], "", key)?;
    let pkgs = [
        publish_olib_to_repo(&s.repo, &types, key)?,
        one_plugin(s, "org.example.fm", "org.example.fm", "0.4.1", b"an FM synth", key)?.0,
        publish_olib_to_repo(&s.repo, &model, key)?,
        one_plugin(s, "org.example.arp", "org.example.arp", "0.3.2", b"an arpeggiator", key)?.0,
    ];
    let (own, own_bytes) = a_waveform(2)?;
    let factory = library_file(s, FACTORY, "0.2.0", &[("org.example.fm.yamaha", "1.0.0"), ("org.example.arp", "0.3.2")], &[(&own, &own_bytes)], "", key)?;
    let mut all = pkgs.into_iter().collect::<Vec<_>>();
    all.push(publish_olib_to_repo(&s.repo, &factory, key)?);
    s.publish(1, &all)?;
    trust_plugins(s, key)?;
    Ok(factory)
}

fn trust_plugins(s: &mut Shelf, key: &Key) -> Result<(), String> {
    let r = s.call("trust.set", &format!(r#"{{"key":"{}","name":"T","scope":["plugins"],"revoked":false}}"#, key.public_key()))?;
    assert!(r.member("result").is_some(), "{r:?}");
    Ok(())
}

impl Shelf {
    /// Each package installed, `id version`, sorted.
    fn installed(&mut self) -> Result<Vec<String>, String> {
        let r = self.call("packages.installed", "{}")?;
        let mut out = Vec::new();
        for p in as_array(r.member("result").and_then(|r| r.member("packages")))? {
            out.push(format!("{} {}", as_str(p.member("id"))?, as_str(p.member("version"))?));
        }
        out.sort();
        Ok(out)
    }

    fn install_file(&mut self, file: &Path, rest: &str) -> Result<Value, String> {
        self.job("library.install", &format!(r#"{{"file":{},"asLibrary":true{rest}}}"#, json::quote(&file.to_string_lossy())))
    }
}

/// The packages a finished job says it installed first, in order, and its notes as one text.
fn first_and_notes(job: &Value) -> Result<(Vec<String>, String), String> {
    let i = job.member("installed").ok_or_else(|| format!("no installed: {job:?}"))?;
    let mut first = Vec::new();
    for d in as_array(i.member("dependencies"))? {
        first.push(format!("{} {}", as_str(d.member("id"))?, as_str(d.member("version"))?));
    }
    let notes: Result<Vec<&str>, String> = as_array(i.member("notes"))?.iter().map(|n| as_str(Some(n))).collect();
    Ok((first, notes?.join("\n")))
}

const FRESH: [&str; 5] = ["org.example.arp 0.3.2", "org.example.factory 0.2.0", "org.example.fm 0.4.1", "org.example.fm.yamaha 1.0.0", "org.oscairn.sample-types 1.0.0"];
const FIRST: [&str; 4] = ["org.oscairn.sample-types 1.0.0", "org.example.fm 0.4.1", "org.example.fm.yamaha 1.0.0", "org.example.arp 0.3.2"];

/// #892: on a blank device a package whose files are of a type only a package it needs declares installs, after that one.
#[test]
fn a_package_brings_what_it_needs_to_a_blank_device() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("fresh-package")?;
    fresh_unit(&mut s, &Key::from_seed(&[32u8; 32]))?;
    let at = json::quote(&s.repo.to_string_lossy());
    let done = s.job("packages.install", &format!(r#"{{"source":{at},"id":"{FACTORY}"}}"#))?;
    assert_eq!(as_str(done.member("state"))?, "done", "{done:?}");
    assert_eq!(first_and_notes(&done)?, (FIRST.map(str::to_owned).to_vec(), String::new()));
    assert_eq!(s.installed()?, FRESH);
    assert_eq!(fs::read_dir(s.home.path.join("assets/waveforms")).map_err(|e| e.to_string())?.count(), 2, "both waveforms are kept");
    Ok(())
}

/// #892: so does an archive installed from a file, from the repositories the device knows; again, there is nothing to fetch.
#[test]
fn an_archive_brings_what_it_needs_from_the_repositories() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("fresh-archive")?;
    let factory = fresh_unit(&mut s, &Key::from_seed(&[32u8; 32]))?;
    let done = s.install_file(&factory, "")?;
    assert_eq!(as_str(done.member("state"))?, "done", "{done:?}");
    assert_eq!((as_str(done.member("package"))?, as_str(done.member("version"))?), (FACTORY, "0.2.0"));
    // #986: the plan, each package in the order fetched, and the archive's import, all done. This index names no package's
    // needs, so the two the model pack's manifest names join the plan as they are fetched.
    let ids: Vec<String> = as_array(done.member("steps"))?.iter().map(|x| as_str(x.member("id")).map(str::to_owned)).collect::<Result<_, _>>()?;
    assert_eq!(ids, ["", "org.example.fm.yamaha", "org.oscairn.sample-types", "org.example.fm", "org.example.arp", ""], "{done:?}");
    let steps = steps_of(&done)?;
    assert_eq!((steps.first().map(String::as_str), steps.last().map(String::as_str)), (Some("plan Dependency plan 4 packages done"), Some("import Library contents done")), "{steps:?}");
    assert!(steps.iter().all(|x| x.ends_with(" done")), "{steps:?}");
    assert_eq!((as_u64(done.member("percent"))?, as_u64(done.member("currentStep"))?, as_u64(done.member("totalSteps"))?), (100, 6, 6));
    assert_eq!(as_str(done.member("title"))?, factory.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    assert_eq!(done.member("audioPaused"), Some(&Value::Bool(false)));
    assert!(!s.session.install_audio_paused(), "the audio plays again once it is in");
    assert_eq!(first_and_notes(&done)?, (FIRST.map(str::to_owned).to_vec(), String::new()));
    assert_eq!(s.installed()?, FRESH);
    let record = fs::read_to_string(s.home.path.join("packages.json")).map_err(|e| e.to_string())?;
    assert_eq!(record.matches(&json::quote(&s.repo.to_string_lossy())).count(), 4, "each package fetched is recorded from its repository: {record}");

    let again = s.call("library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&factory.to_string_lossy())))?;
    assert!(again.member("result").is_some_and(|r| r.member("job").is_none() && r.member("added").is_some()), "answered at once: {again:?}");
    Ok(())
}

/// An older one here is updated; what two packages need at different versions is refused when the repository has none new enough.
#[test]
fn an_archives_older_packages_are_updated_and_too_new_a_need_is_named() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("need-versions")?;
    let key = Key::from_seed(&[32u8; 32]);
    let olds = sound_file(&s, "org.example.base", "1.9.0", &[], &key)?;
    let news = sound_file(&s, "org.example.base", "1.10.0", &[], &key)?;
    // It needs a base newer than the one the archive's first need already planned.
    let greedy = sound_file(&s, "org.example.greedy", "1.0.0", &[("org.example.base", "2.0.0")], &key)?;
    let pkgs = [publish_olib_to_repo(&s.repo, &olds, &key)?, publish_olib_to_repo(&s.repo, &news, &key)?, publish_olib_to_repo(&s.repo, &greedy, &key)?];
    s.publish(1, &pkgs)?;
    let r = s.call("library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&olds.to_string_lossy())))?;
    assert!(r.member("result").is_some(), "{r:?}");

    let mine = sound_file(&s, "org.example.mine", "1.0.0", &[("org.example.base", "1.10.0"), ("org.example.greedy", "1.0.0")], &key)?;
    let done = s.install_file(&mine, "")?;
    assert_eq!(as_str(done.member("state"))?, "done", "{done:?}");
    let (first, notes) = first_and_notes(&done)?;
    assert_eq!(first, ["org.example.base 1.10.0"], "1.9.0 is older than 1.10.0");
    assert!(notes.contains("org.example.greedy 1.0.0 or later, which is not installed") && notes.contains("org.example.base 2.0.0 or later, which Shelf does not have"), "{notes}");
    assert_eq!(s.installed()?, ["org.example.base 1.10.0", "org.example.mine 1.0.0"]);

    let at = json::quote(&s.repo.to_string_lossy());
    let both = sound_file(&s, "org.example.both", "1.0.0", &[("org.example.base", "1.0.0"), ("org.example.greedy", "1.0.0")], &key)?;
    let mut pkgs = pkgs.into_iter().collect::<Vec<_>>();
    pkgs.push(publish_olib_to_repo(&s.repo, &both, &key)?);
    s.publish(2, &pkgs)?;
    let _ = s.call("packages.uninstall", r#"{"id":"org.example.base","evenIfUsed":true}"#)?;
    let refused = s.job("packages.install", &format!(r#"{{"source":{at},"id":"org.example.both"}}"#))?;
    assert_eq!(as_str(refused.member("state"))?, "failed", "{refused:?}");
    assert!(as_str(refused.member("error"))?.contains("org.example.base 2.0.0 or later"), "{refused:?}");
    Ok(())
}

/// Offline, an archive installs as before, its notes naming what it needs and why it was not fetched; one that cannot go in
/// without a type it lacks is refused, naming the same. With no repository on, that is said at once.
#[test]
fn an_archive_installs_without_its_repositories_and_says_what_it_needs() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("need-offline")?;
    let key = Key::from_seed(&[32u8; 32]);
    let factory = fresh_unit(&mut s, &key)?;
    let mine = sound_file(&s, "org.example.mine", "1.0.0", &[("org.example.fm", "0.4.0"), ("org.example.arp", "0.3.2")], &key)?;
    fs::rename(&s.repo, s.home.path.join("away")).map_err(|e| e.to_string())?;

    let done = s.install_file(&mine, "")?;
    assert_eq!(as_str(done.member("state"))?, "done", "{done:?}");
    let (first, notes) = first_and_notes(&done)?;
    assert!(first.is_empty(), "{first:?}");
    for said in ["org.example.fm 0.4.0 or later, which is not installed", "org.example.arp 0.3.2 or later, which is not installed", "Shelf could not be read"] {
        assert!(notes.contains(said), "no {said:?}: {notes}");
    }
    let refused = s.install_file(&factory, "")?;
    assert_eq!(as_str(refused.member("state"))?, "failed", "{refused:?}");
    assert_eq!(steps_of(&refused)?, ["plan Dependency plan No extra packages done", "import Library contents failed"], "#986: {refused:?}");
    assert!(!s.session.install_audio_paused(), "a failed install lets the audio play again");
    let error = as_str(refused.member("error"))?;
    assert!(error.contains("org.example.fm.yamaha 1.0.0 or later, org.example.arp 0.3.2 or later") && error.contains("Shelf could not be read"), "{error}");
    assert_eq!(s.installed()?, ["org.example.mine 1.0.0"]);

    let off = format!(r#"{{"address":{},"enabled":false}}"#, json::quote(&s.repo.to_string_lossy()));
    let _ = s.call("packages.enableRepository", &off)?;
    let _ = s.call("packages.uninstall", r#"{"id":"org.example.mine"}"#)?;
    let at_once = s.call("library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&mine.to_string_lossy())))?;
    let r = at_once.member("result").ok_or_else(|| format!("{at_once:?}"))?;
    assert_eq!(as_array(r.member("notes"))?.len(), 2, "each package it needs: {r:?}");
    Ok(())
}

/// Packages that need each other, or the archive itself, and a chain too deep end the search: named, none of them installed.
#[test]
fn a_cycle_or_too_deep_a_chain_of_needs_is_named_and_not_installed() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("need-cycle")?;
    let key = Key::from_seed(&[32u8; 32]);
    let deep = |n: usize| format!("org.example.deep-{n}");
    let mut files = vec![
        sound_file(&s, "org.example.loop-a", "1.0.0", &[("org.example.loop-b", "1.0.0")], &key)?,
        sound_file(&s, "org.example.loop-b", "1.0.0", &[("org.example.loop-a", "1.0.0")], &key)?,
        sound_file(&s, "org.example.back", "1.0.0", &[("org.example.mine", "1.0.0")], &key)?,
        sound_file(&s, "org.example.good", "1.0.0", &[], &key)?,
    ];
    for n in 0..20 {
        files.push(sound_file(&s, &deep(n), "1.0.0", &[(&deep(n + 1), "1.0.0")], &key)?);
    }
    files.push(sound_file(&s, &deep(20), "1.0.0", &[], &key)?);
    let pkgs = files.iter().map(|f| publish_olib_to_repo(&s.repo, f, &key)).collect::<Result<Vec<_>, _>>()?;
    s.publish(1, &pkgs)?;
    let needs = [("org.example.loop-a", "1.0.0"), ("org.example.back", "1.0.0"), ("org.example.deep-0", "1.0.0"), ("org.example.good", "1.0.0")];
    let mine = sound_file(&s, "org.example.mine", "1.0.0", &needs, &key)?;
    let done = s.install_file(&mine, "")?;
    assert_eq!(as_str(done.member("state"))?, "done", "{done:?}");
    let (first, notes) = first_and_notes(&done)?;
    assert_eq!(first, ["org.example.good 1.0.0"], "the one that can be is installed");
    for said in ["org.example.loop-a -> org.example.loop-b -> org.example.loop-a", "org.example.mine -> org.example.back -> org.example.mine", "nested deeper than 16"] {
        assert!(notes.contains(said), "no {said:?}: {notes}");
    }
    assert_eq!(s.installed()?, ["org.example.good 1.0.0", "org.example.mine 1.0.0"]);
    let left: Vec<_> = fs::read_dir(&s.home.path).map_err(|e| e.to_string())?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".install-")).collect();
    assert!(left.is_empty(), "nothing staged is left: {left:?}");
    Ok(())
}

/// The yes to an archive's own code is not one to a package's nobody was shown: that one and what needs it stay out.
#[test]
fn an_archives_yes_does_not_cover_the_code_of_the_packages_it_needs() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("need-code")?;
    let (key, stranger) = (Key::from_seed(&[32u8; 32]), Key::from_seed(&[33u8; 32]));
    trust_plugins(&mut s, &key)?;
    let models = sound_file(&s, "org.example.models", "1.0.0", &[("org.example.odd", "1.0.0")], &key)?;
    let pkgs = [
        one_plugin(&s, "org.example.odd", "org.example.odd", "1.0.0", b"a stranger's", &stranger)?.0,
        publish_olib_to_repo(&s.repo, &models, &key)?,
        one_plugin(&s, "org.example.arp", "org.example.arp", "0.3.2", b"an arpeggiator", &key)?.0,
    ];
    s.publish(1, &pkgs)?;
    let mine = sound_file(&s, "org.example.mine", "1.0.0", &[("org.example.models", "1.0.0"), ("org.example.arp", "0.3.2")], &key)?;
    let done = s.install_file(&mine, r#","acceptUnsignedCode":true"#)?;
    assert_eq!(as_str(done.member("state"))?, "done", "{done:?}");
    let (first, notes) = first_and_notes(&done)?;
    assert_eq!(first, ["org.example.arp 0.3.2"]);
    assert!(notes.contains("org.example.odd 1.0.0") && notes.contains("unknown key"), "{notes}");
    assert_eq!(s.installed()?, ["org.example.arp 0.3.2", "org.example.mine 1.0.0"]);
    Ok(())
}

/// A canceled one installs neither the archive nor what it needs, and a refused archive brings nothing with it.
#[test]
fn a_canceled_or_refused_archive_brings_nothing() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("need-cancel")?;
    let (key, stranger) = (Key::from_seed(&[32u8; 32]), Key::from_seed(&[33u8; 32]));
    let factory = fresh_unit(&mut s, &key)?;
    let r = s.call("library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&factory.to_string_lossy())))?;
    let job = as_u64(r.member("result").and_then(|r| r.member("job"))).map_err(|e| format!("{e}: {r:?}"))?;
    let _ = s.call("packages.cancel", &format!(r#"{{"job":{job}}}"#))?;
    let ended = poll_job(&mut s.rpc, &mut s.session, job)?;
    assert_eq!((as_str(ended.member("state"))?, as_str(ended.member("reason"))?), ("failed", "canceled"), "{ended:?}");
    assert_eq!(s.installed()?, Vec::<String>::new());

    // Its own plugin is a stranger's, and nobody said yes.
    let _ = one_plugin(&s, "org.example.odd", "org.example.odd", "1.0.0", b"a stranger's", &stranger)?;
    let odd = s.home.path.join("org.example.odd-1.0.0.olib");
    let container = oscairn_package::container::Container::open(&odd).map_err(|e| e.to_string())?;
    let mut manifest = Manifest::parse(container.manifest()).map_err(|e| e.to_string())?;
    manifest.dependencies.push(oscairn_package::manifest::Dependency { id: "org.example.arp".into(), version: "0.3.2".into(), max_version: String::new(), repository: String::new() });
    let needy = s.home.path.join("odd-needy.olib");
    let _ = oscairn_package::write::write(&needy, &manifest, &[s.home.path.join("src-org.example.odd-1.0.0")], Some(&stranger)).map_err(|e| e.to_string())?;
    let refused = s.install_file(&needy, "")?;
    assert_eq!((as_str(refused.member("state"))?, as_str(refused.member("reason"))?), ("failed", "unknown-source"), "{refused:?}");
    assert_eq!(as_array(refused.member("installed").and_then(|i| i.member("code")))?.len(), 1, "its signer, to ask about: {refused:?}");
    assert_eq!(s.installed()?, Vec::<String>::new());
    Ok(())
}

/// A need comes from the repository its entry names when that one is on here; another named is never asked, and the first
/// repository that has the package is.
#[test]
fn a_need_comes_from_the_repository_it_names_else_the_first_that_has_it() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("need-named")?;
    let key = Key::from_seed(&[32u8; 32]);
    const NAMED: &str = "https://named.example/r";
    let r = s.call("packages.addRepository", &format!(r#"{{"address":"{NAMED}","key":"{}","name":"Named"}}"#, Key::from_seed(&[34u8; 32]).public_key()))?;
    assert!(r.member("result").is_some(), "{r:?}");
    let base = sound_file(&s, "org.example.base", "1.0.0", &[], &key)?;
    s.publish(1, &[publish_olib_to_repo(&s.repo, &base, &key)?])?;
    let mine = sound_file(&s, "org.example.mine", "1.0.0", &[("org.example.base", "1.0.0")], &key)?;
    let container = oscairn_package::container::Container::open(&mine).map_err(|e| e.to_string())?;
    let mut manifest = Manifest::parse(container.manifest()).map_err(|e| e.to_string())?;
    let mut naming = |at: &str, file: &str| -> Result<PathBuf, String> {
        manifest.dependencies.iter_mut().for_each(|d| d.repository = at.to_owned());
        let olib = s.home.path.join(file);
        let _ = oscairn_package::write::write(&olib, &manifest, &[s.home.path.join("src-org.example.mine-1.0.0")], Some(&key)).map_err(|e| e.to_string())?;
        Ok(olib)
    };
    let (named, unknown) = (naming(NAMED, "named.olib")?, naming("https://unknown.example/r", "unknown.olib")?);

    // Nothing answers at the named one's address: Shelf has the package too, but it is not the publisher's repository.
    let done = s.install_file(&named, "")?;
    let (first, notes) = first_and_notes(&done)?;
    assert!(first.is_empty() && notes.contains("Named could not be read") && !notes.contains("Shelf"), "{done:?}");
    let done = s.install_file(&unknown, "")?;
    assert_eq!(first_and_notes(&done)?, (vec!["org.example.base 1.0.0".to_owned()], String::new()));
    Ok(())
}

/// A package of one asset library `part` holding one file, signed by `key` or by no one.
fn asset_olib(home: &Path, name: &str, id: &str, part: &str, version: &str, key: Option<&Key>) -> Result<String, String> {
    let src = home.join(format!("src-{name}"));
    write_file(&src.join("a.wav"), name.as_bytes())?;
    let manifest = Manifest::parse(
        format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"{id}","name":"Samples","release":"{version}","license":"MIT","dependencies":{{"packages":[]}},"plugins":[],"#,
                r#""parts":[{{"kind":"assets","role":"required","id":"{part}","version":"{version}","name":"Samples","license":"MIT","listing":{{"sha256":"{z}","size":1}},"installed":1}}]}}"#,
            ),
            id = id,
            part = part,
            version = version,
            z = "a".repeat(64),
        )
        .as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    let olib = home.join(format!("{name}.olib"));
    oscairn_package::write::write(&olib, &manifest, &[src], key).map_err(|e| e.to_string())?;
    Ok(format!(r#"{{"file":{}}}"#, json::quote(&olib.to_string_lossy())))
}

/// The installed package `id` as `packages.installed` gives it, and the key IDs that signed it.
fn recorded(rpc: &mut JsonRpc, session: &mut Session, id: &str) -> Result<(String, Vec<String>), String> {
    let listed = call(rpc, session, "packages.installed", "{}")?;
    let packages = as_array(listed.member("result").and_then(|r| r.member("packages")))?;
    let Some(p) = packages.iter().find(|p| as_str(p.member("id")) == Ok(id)) else { return Ok((String::new(), Vec::new())) };
    let signers = as_array(p.member("signers"))?.iter().map(|s| as_str(Some(s)).map(str::to_owned)).collect::<Result<_, _>>()?;
    Ok((format!("{p:?}"), signers))
}

// #854: the record of an installed package says who signed it and where it came from. A file with its ID from another
// key, or from no one, does not take the record over; its own publisher's file updates it, and removing it frees the ID.
#[test]
fn a_strangers_file_does_not_take_over_a_repositorys_package() -> Result<(), String> {
    const ID: &str = "org.example.piano";
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("takeover")?;
    let (root_key, index_key, key, stranger) = (Key::from_seed(&[30u8; 32]), Key::from_seed(&[31u8; 32]), Key::from_seed(&[32u8; 32]), Key::from_seed(&[33u8; 32]));
    let (mine, theirs) = (oscairn_package::signing::key_id(&key.public_key()), oscairn_package::signing::key_id(&stranger.public_key()));
    let repo = home.path.join("repo");
    let published = [publish_samples(&home.path, &repo, ID, "1.0.0", &[("a.wav", b"the publisher's")], &key)?];
    write_repo_index(&repo, &root_key, &index_key, 1, &published)?;
    let _host = Host::serve(&repo);
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    call(&mut rpc, &mut session, "trust.set", &format!(r#"{{"key":"{}","name":"Repo","scope":["repositories"],"revoked":false}}"#, root_key.public_key()))?;
    let job = start_install(&mut rpc, &mut session, ID)?;
    let done = finish(&mut rpc, &mut session, job)?;
    assert_eq!(as_str(done.member("state"))?, "done", "{done:?}");
    let before = recorded(&mut rpc, &mut session, ID)?;
    assert_eq!(before.1, std::slice::from_ref(&mine), "the repository's package is recorded under its publisher's key: {}", before.0);
    assert!(before.0.contains("https://repo.test"), "and under its repository: {}", before.0);

    // Each stranger's file carries an asset library of its own, so only the package's ID is contested.
    for (name, part, by, says) in [("taken", "org.example.taken.wav", Some(&stranger), "another publisher"), ("bare", "org.example.bare.wav", None, "this package is unsigned")] {
        let file = asset_olib(&home.path, name, ID, part, "2.0.0", by)?;
        let refused = call(&mut rpc, &mut session, "library.install", &file)?;
        let why = err_msg(&refused).map_err(|e| format!("{name} was not refused: {e}: {refused:?}"))?;
        assert!(why.contains(says) && why.contains(&mine) && why.contains("Remove the installed package first"), "{name}: {why}");
        assert_eq!(recorded(&mut rpc, &mut session, ID)?, before, "{name}: the record is as it was");
        assert!(!home.path.join("AssetLibraries").join(part).exists(), "{name}: nothing of it is installed");
    }

    // Its own publisher's file is an update like any other.
    let update = call(&mut rpc, &mut session, "library.install", &asset_olib(&home.path, "own", ID, "org.example.piano.wav", "1.1.0", Some(&key))?)?;
    assert!(update.member("result").is_some(), "{update:?}");
    let updated = recorded(&mut rpc, &mut session, ID)?;
    assert!(updated.1 == std::slice::from_ref(&mine) && updated.0.contains("1.1.0"), "{}", updated.0);
    assert!(updated.0.contains("https://repo.test"), "and it is still its repository's: {}", updated.0);
    let again = call(&mut rpc, &mut session, "library.install", &asset_olib(&home.path, "later", ID, "org.example.later.wav", "3.0.0", Some(&stranger))?)?;
    assert!(err_msg(&again)?.contains("another publisher"), "so a stranger's file is refused after it as before: {again:?}");

    // Removed, the ID is free: the other key's file installs and the record names that key.
    let removed = call(&mut rpc, &mut session, "packages.uninstall", &format!(r#"{{"id":"{ID}"}}"#))?;
    assert!(removed.member("result").is_some(), "{removed:?}");
    let taken = call(&mut rpc, &mut session, "library.install", &asset_olib(&home.path, "freed", ID, "org.example.taken.wav", "2.0.0", Some(&stranger))?)?;
    assert!(taken.member("result").is_some(), "{taken:?}");
    assert_eq!(recorded(&mut rpc, &mut session, ID)?.1, [theirs]);
    oscairn_control::repository::set_transport(None);
    Ok(())
}

// #854: a file's record holds no one to its signer. An export has the same ID whoever exports and signs it, and
// users share freely: unsigned, signed and another key's file of one ID each install over the last.
#[test]
fn a_files_package_is_replaced_by_a_file_from_anyone() -> Result<(), String> {
    const ID: &str = "org.example.shared";
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("shared")?;
    let (one, two) = (Key::from_seed(&[34u8; 32]), Key::from_seed(&[35u8; 32]));
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    for (version, key) in [("0.1.0", None), ("0.2.0", Some(&one)), ("0.3.0", Some(&two)), ("0.4.0", None)] {
        // An asset library each: a library's own owner rule is not what is tried here.
        let file = asset_olib(&home.path, version, ID, &format!("org.example.shared.{version}"), version, key)?;
        let done = call(&mut rpc, &mut session, "library.install", &file)?;
        assert!(done.member("result").is_some(), "{version}: {done:?}");
        let now = recorded(&mut rpc, &mut session, ID)?;
        let signer: Vec<String> = key.iter().map(|k| oscairn_package::signing::key_id(&k.public_key())).collect();
        assert!(now.0.contains(version) && now.1 == signer, "{version}: {}", now.0);
    }
    Ok(())
}

/// A type carried under another package's ID never replaces the one its owner installed (#967).
#[test]
fn a_package_never_replaces_another_packages_item_type() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("foreign-type")?;
    let key = Key::from_seed(&[32u8; 32]);
    let sample = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../types/org.oscairn.sample-types/sample.json")).map_err(|e| e.to_string())?;
    let owner = library_file(&s, "org.oscairn.sample-types", "1.0.0", &[], &[("Types/org.oscairn.sample-types/sample.json", &sample)], "", &key)?;
    let install = |s: &mut Shelf, file: &Path| s.call("library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&file.to_string_lossy())));
    let r = install(&mut s, &owner)?;
    assert!(r.member("result").is_some(), "{r:?}");
    let before = everything(&s.home.path.join("Types"))?;
    let changed = String::from_utf8_lossy(&sample).replacen("\"Sample\"", "\"Taken\"", 1);
    assert_ne!(changed.as_bytes(), sample.as_slice());
    let thief = library_file(&s, "org.example.thief", "1.0.0", &[], &[("Types/org.oscairn.sample-types/sample.json", changed.as_bytes())], "", &key)?;
    let _ = install(&mut s, &thief)?;
    assert_eq!(everything(&s.home.path.join("Types"))?, before, "the owner's type is as it installed it");
    Ok(())
}

/// A repository install judges every package's code before any goes in, and its yes to unknown code covers only the
/// package asked for, never one it needs (#967).
#[test]
fn a_repository_installs_yes_does_not_cover_the_code_of_the_packages_it_needs() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("repo-need-code")?;
    let (key, stranger) = (Key::from_seed(&[32u8; 32]), Key::from_seed(&[33u8; 32]));
    trust_plugins(&mut s, &key)?;
    let top = sound_file(&s, "org.example.top", "1.0.0", &[("org.example.odd", "1.0.0")], &key)?;
    let pkgs = [one_plugin(&s, "org.example.odd", "org.example.odd", "1.0.0", b"a stranger's", &stranger)?.0, publish_olib_to_repo(&s.repo, &top, &key)?];
    s.publish(1, &pkgs)?;
    let at = json::quote(&s.repo.to_string_lossy());
    let done = s.job("packages.install", &format!(r#"{{"source":{at},"id":"org.example.top","acceptUnsignedCode":true}}"#))?;
    assert_eq!(as_str(done.member("state"))?, "failed", "{done:?}");
    assert!(s.installed()?.is_empty(), "nothing goes in before every package's code is judged");
    Ok(())
}

/// An app part is code: a revoked app digest or app signer withdraws the release from a repository install and from a
/// file's install alike, as a revoked build does (#967).
#[test]
fn a_revoked_app_part_is_refused() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("revoked-app")?;
    let (key, app_key) = (Key::from_seed(&[32u8; 32]), Key::from_seed(&[34u8; 32]));
    trust_plugins(&mut s, &key)?;
    let (olib, _) = make_signed_pack(&s.home.path, &key, &app_key, &key)?;
    let app_digest = bundle_digest(&s.home.path.join("src-app")).map_err(|e| e.to_string())?;
    let pkgs = [publish_olib_to_repo(&s.repo, &olib, &key)?];
    let at = json::quote(&s.repo.to_string_lossy());
    for (n, revoked) in [
        revocation_list("", &format!(r#"{{"sha256":"{app_digest}","reason":"bad app","date":"2026-12-27"}}"#)),
        revocation_list(&format!(r#"{{"key":"{}","reason":"bad app","date":"2026-12-27"}}"#, app_key.public_key()), ""),
    ]
    .iter()
    .enumerate()
    {
        write_repo(&s.repo, &s.root, &s.index, 2 + n as u64, &pkgs, "", revoked)?;
        let done = s.job("packages.install", &format!(r#"{{"source":{at},"id":"org.example.pack","acceptUnsignedCode":true}}"#))?;
        assert_eq!(as_str(done.member("state"))?, "failed", "{done:?}");
        assert!(as_str(done.member("error"))?.contains("bad app"), "{done:?}");
        let r = s.call("library.install", &format!(r#"{{"file":{},"asLibrary":true,"acceptUnsignedCode":true}}"#, json::quote(&olib.to_string_lossy())))?;
        assert!(err_msg(&r)?.contains("bad app"), "{r:?}");
        assert!(s.installed()?.is_empty());
    }
    Ok(())
}

/// `file`, a package from `sound_file`, written again as `out` after `edit`.
fn rewritten(s: &Shelf, file: &Path, out: &str, key: &Key, edit: impl FnOnce(&mut Manifest)) -> Result<PathBuf, String> {
    let container = oscairn_package::container::Container::open(file).map_err(|e| e.to_string())?;
    let mut manifest = Manifest::parse(container.manifest()).map_err(|e| e.to_string())?;
    let src = s.home.path.join(format!("src-{}-{}", manifest.id, manifest.release));
    edit(&mut manifest);
    let olib = s.home.path.join(out);
    let _ = oscairn_package::write::write(&olib, &manifest, &[src], Some(key)).map_err(|e| e.to_string())?;
    Ok(olib)
}

/// #976: a package made for newer or older Oscairn versions is refused before anything goes in, and one whose range
/// holds this Oscairn installs.
#[test]
fn a_package_outside_its_oscairn_range_is_refused_up_front() -> Result<(), String> {
    use oscairn_package::manifest::OscairnRange;
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("host-range")?;
    let key = Key::from_seed(&[32u8; 32]);
    let plain = sound_file(&s, "org.example.ranged", "1.0.0", &[], &key)?;
    let range = |min: &str, max: &str| Some(OscairnRange { min: min.into(), max: max.into() });
    let newer = rewritten(&s, &plain, "newer.olib", &key, |m| m.requires_oscairn = range("999999999.0.0", ""))?;
    let older = rewritten(&s, &plain, "older.olib", &key, |m| m.requires_oscairn = range("0.0.0", "0.0.0"))?;
    let fits = rewritten(&s, &plain, "fits.olib", &key, |m| m.requires_oscairn = range("0.0.0", "999999999.0.0"))?;
    let install = |s: &mut Shelf, f: &Path| s.call("library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&f.to_string_lossy())));

    let r = install(&mut s, &newer)?;
    assert!(err_msg(&r)?.contains("org.example.ranged 1.0.0: it requires Oscairn 999999999.0.0 or newer; update Oscairn first"), "{r:?}");
    let r = install(&mut s, &older)?;
    assert!(err_msg(&r)?.contains("org.example.ranged 1.0.0: it was made for Oscairn up to 0.0.0; this Oscairn is "), "{r:?}");
    assert_eq!(s.installed()?, Vec::<String>::new());
    let r = install(&mut s, &fits)?;
    assert!(r.member("result").is_some(), "{r:?}");
    assert_eq!(s.installed()?, ["org.example.ranged 1.0.0"]);
    Ok(())
}

/// #976: a need with a newest version takes the newest the repository has within it, and one installed past it does not
/// count, so the need is named as the repository not having it.
#[test]
fn a_need_with_a_newest_version_is_held_to_it() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Shelf::new("need-newest")?;
    let key = Key::from_seed(&[32u8; 32]);
    let (one, two) = (sound_file(&s, "org.example.base", "1.4.0", &[], &key)?, sound_file(&s, "org.example.base", "2.0.0", &[], &key)?);
    s.publish(1, &[publish_olib_to_repo(&s.repo, &one, &key)?, publish_olib_to_repo(&s.repo, &two, &key)?])?;
    let needing = sound_file(&s, "org.example.mine", "1.0.0", &[("org.example.base", "1.0.0")], &key)?;
    let mine = rewritten(&s, &needing, "mine.olib", &key, |m| m.dependencies.iter_mut().for_each(|d| d.max_version = "1.5.0".into()))?;
    let done = s.install_file(&mine, "")?;
    assert_eq!(first_and_notes(&done)?, (vec!["org.example.base 1.4.0".to_owned()], String::new()), "{done:?}");

    // Base 2.0.0 here and only it in the repository: past the newest, so not what this one needs.
    let _ = s.call("packages.uninstall", r#"{"id":"org.example.mine","evenIfUsed":true}"#)?;
    let _ = s.call("packages.uninstall", r#"{"id":"org.example.base","evenIfUsed":true}"#)?;
    s.publish(2, &[publish_olib_to_repo(&s.repo, &two, &key)?])?;
    let r = s.call("library.install", &format!(r#"{{"file":{},"asLibrary":true}}"#, json::quote(&two.to_string_lossy())))?;
    assert!(r.member("result").is_some(), "{r:?}");
    let done = s.install_file(&mine, "")?;
    let (first, notes) = first_and_notes(&done)?;
    assert!(first.is_empty(), "{done:?}");
    assert!(
        notes.contains("org.example.base 1.0.0 to 1.5.0, which Shelf does not have") && notes.contains("needs the package org.example.base 1.0.0 to 1.5.0, which is not installed"),
        "{notes}"
    );
    Ok(())
}
