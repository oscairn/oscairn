// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for RFC 0049 Stage 4 Section 6 slice 3 (`assets.*` and `packages.*` repository config).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempHome {
    _guard: MutexGuard<'static, ()>,
    path: PathBuf,
    prev: Option<std::ffi::OsString>,
}

impl TempHome {
    fn new(tag: &str) -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = std::env::temp_dir().join(format!("oscairn-s6-repos-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        let prev = std::env::var_os("OSCAIRN_DATA_HOME");
        std::env::set_var("OSCAIRN_DATA_HOME", &path);
        Self { _guard: guard, path, prev }
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("OSCAIRN_DATA_HOME", v),
            None => std::env::remove_var("OSCAIRN_DATA_HOME"),
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn call(session: &mut Session, rpc: &mut JsonRpc, method: &str, params: &str) -> Value {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    let reply = rpc.dispatch(session, req.as_bytes()).expect("request must produce a response");
    json::parse(reply.as_bytes()).expect("response must be valid JSON")
}

fn result(v: &Value) -> &Value {
    v.member("result").unwrap_or_else(|| panic!("expected result, got error: {v:?}"))
}

fn error(v: &Value) -> (i64, String) {
    let e = v.member("error").unwrap_or_else(|| panic!("expected error, got result: {v:?}"));
    let code = match e.member("code") {
        Some(Value::Number(n)) => n.parse::<i64>().unwrap(),
        other => panic!("unexpected code: {other:?}"),
    };
    let msg = match e.member("message") {
        Some(Value::String(s)) => s.clone(),
        other => panic!("unexpected message: {other:?}"),
    };
    (code, msg)
}

fn as_str(v: Option<&Value>) -> &str {
    match v {
        Some(Value::String(s)) => s.as_str(),
        other => panic!("expected string, got {other:?}"),
    }
}

fn as_array(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a.as_slice(),
        other => panic!("expected array, got {other:?}"),
    }
}

fn as_bool(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        other => panic!("expected bool, got {other:?}"),
    }
}

fn as_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.parse::<u64>().unwrap(),
        other => panic!("expected number, got {other:?}"),
    }
}

const KEY_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const KEY_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const KEY_C: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OFFICIAL_URL: &str = "https://packages.oscairn.org";

/// repositories.json is read as packages.addRepository takes an address: a relative path, a bare scheme or a control
/// character is no repository's (#967).
#[test]
fn a_kept_repository_address_is_checked_as_one_added() {
    let home = TempHome::new("repo-kept-checked");
    let added: Vec<String> = ["relative/folder", "https://", "https://a\\u0001b", "https://kept.example/r"]
        .iter()
        .map(|a| format!(r#"{{"address":"{a}","name":"R","key":"{KEY_A}"}}"#))
        .collect();
    std::fs::write(home.path.join("repositories.json"), format!(r#"{{"format":"oscairn.repositories","version":2,"seen":{{}},"added":[{}]}}"#, added.join(","))).unwrap();
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();
    let r = call(&mut session, &mut rpc, "packages.repositories", "{}");
    let listed: Vec<&str> = as_array(result(&r).member("repositories")).iter().map(|r| as_str(r.member("address"))).collect();
    assert_eq!(listed, [OFFICIAL_URL, "https://kept.example/r"]);
}

#[test]
fn repository_round_trip_persistence_and_trust() {
    let home = TempHome::new("repo-rt");
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();

    // Initially only the official repository, enabled.
    let r = call(&mut session, &mut rpc, "packages.repositories", "{}");
    let list = as_array(result(&r).member("repositories"));
    assert_eq!(list.len(), 1);
    assert_eq!(as_str(list[0].member("address")), OFFICIAL_URL);
    assert_eq!(as_str(list[0].member("origin")), "official");
    assert!(as_bool(list[0].member("enabled")));

    // Add with trailing slash and omitted name -> stripped slash, default name "Repository <keyId>", trusts key.
    let r = call(
        &mut session,
        &mut rpc,
        "packages.addRepository",
        &format!(r#"{{"address":"https://repo.example.com///","key":"{KEY_A}"}}"#),
    );
    assert!(as_bool(result(&r).member("accepted")));

    let r = call(&mut session, &mut rpc, "packages.repositories", "{}");
    let list = as_array(result(&r).member("repositories"));
    assert_eq!(list.len(), 2);
    assert_eq!(as_str(list[1].member("address")), "https://repo.example.com");
    assert_eq!(as_str(list[1].member("origin")), "user");
    assert!(as_str(list[1].member("name")).starts_with("Repository "));
    assert!(as_bool(list[1].member("enabled")));

    // trust.json now contains KEY_A with scope ["repositories"].
    let trust_text = std::fs::read_to_string(home.path.join("trust.json")).unwrap();
    assert!(trust_text.contains(KEY_A));
    assert!(trust_text.contains("\"repositories\""));

    // Disable official and user repo, then verify persistence across a fresh Session.
    call(&mut session, &mut rpc, "packages.enableRepository", &format!(r#"{{"address":"{OFFICIAL_URL}/","enabled":false}}"#));
    call(&mut session, &mut rpc, "packages.enableRepository", r#"{"address":"https://repo.example.com","enabled":false}"#);

    let mut session2 = Session::new(48000.0, 512).unwrap();
    let mut rpc2 = JsonRpc::new();
    let r = call(&mut session2, &mut rpc2, "packages.repositories", "{}");
    let list = as_array(result(&r).member("repositories"));
    assert_eq!(list.len(), 2);
    assert!(!as_bool(list[0].member("enabled")));
    assert!(!as_bool(list[1].member("enabled")));

    // Add a second repo sharing KEY_A and remove the first -> KEY_A stays trusted because still shared.
    call(
        &mut session2,
        &mut rpc2,
        "packages.addRepository",
        &format!(r#"{{"address":"https://mirror.example.com","key":"{KEY_A}","name":"Mirror"}}"#),
    );
    call(&mut session2, &mut rpc2, "packages.removeRepository", r#"{"address":"https://repo.example.com/"}"#);
    let trust_text = std::fs::read_to_string(home.path.join("trust.json")).unwrap();
    assert!(trust_text.contains(KEY_A));

    // Remove the second repo -> KEY_A is dropped from trust.json.
    call(&mut session2, &mut rpc2, "packages.removeRepository", r#"{"address":"https://mirror.example.com"}"#);
    let trust_text = std::fs::read_to_string(home.path.join("trust.json")).unwrap();
    assert!(!trust_text.contains(KEY_A));
}

#[test]
fn repository_disambiguation_and_device_repositories() {
    let _home = TempHome::new("repo-disambig");
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();

    // Device repository with hideOfficial=true.
    let r = call(
        &mut session,
        &mut rpc,
        "packages.setDeviceRepositories",
        &format!(r#"{{"repositories":[{{"address":"https://vendor.example.com/","key":"{KEY_A}","name":"Vendor"}}],"hideOfficial":true}}"#),
    );
    assert!(as_bool(result(&r).member("accepted")));

    // Add a user repo named "  oscairn " (collides with Oscairn, different key) -> disambiguated by key.
    call(
        &mut session,
        &mut rpc,
        "packages.addRepository",
        &format!(r#"{{"address":"https://fake.example.com","key":"{KEY_B}","name":"  oscairn "}}"#),
    );
    // Add another user repo with same name "Vendor" and same key KEY_A -> disambiguated by address.
    call(
        &mut session,
        &mut rpc,
        "packages.addRepository",
        &format!(r#"{{"address":"https://vendor2.example.com","key":"{KEY_A}","name":"Vendor"}}"#),
    );

    let r = call(&mut session, &mut rpc, "packages.repositories", "{}");
    let list = as_array(result(&r).member("repositories"));
    assert_eq!(list.len(), 4);
    assert!(!as_bool(list[0].member("enabled"))); // hidden by default
    assert_eq!(as_str(list[1].member("origin")), "device");
    assert!(as_str(list[2].member("name")).contains("(key "));
    assert_eq!(as_str(list[3].member("name")), "Vendor (https://vendor2.example.com)");

    // Cannot remove device or official repo.
    let (code, msg) = error(&call(&mut session, &mut rpc, "packages.removeRepository", &format!(r#"{{"address":"{OFFICIAL_URL}"}}"#)));
    assert_eq!(code, -32602);
    assert!(msg.contains("official repository"));
    let (code, msg) = error(&call(&mut session, &mut rpc, "packages.removeRepository", r#"{"address":"https://vendor.example.com"}"#));
    assert_eq!(code, -32602);
    assert!(msg.contains("device ships"));
}

#[test]
fn repository_hostile_and_revoked_inputs() {
    let home = TempHome::new("repo-hostile");
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();

    // Relative path rejected.
    let (code, _) = error(&call(&mut session, &mut rpc, "packages.addRepository", &format!(r#"{{"address":"relative/path","key":"{KEY_A}"}}"#)));
    assert_eq!(code, -32602);
    // Control char in address rejected.
    let (code, _) = error(&call(&mut session, &mut rpc, "packages.addRepository", &format!(r#"{{"address":"https://a.com/\n","key":"{KEY_A}"}}"#)));
    assert_eq!(code, -32602);
    // Bare scheme rejected.
    let (code, _) = error(&call(&mut session, &mut rpc, "packages.addRepository", &format!(r#"{{"address":"https://","key":"{KEY_A}"}}"#)));
    assert_eq!(code, -32602);
    // Bad key (uppercase hex) rejected.
    let (code, _) = error(&call(
        &mut session,
        &mut rpc,
        "packages.addRepository",
        r#"{"address":"https://a.com","key":"0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef"}"#,
    ));
    assert_eq!(code, -32602);
    // Name > 256 bytes rejected.
    let long_name = "x".repeat(257);
    let (code, _) = error(&call(&mut session, &mut rpc, "packages.addRepository", &format!(r#"{{"address":"https://a.com","key":"{KEY_A}","name":"{long_name}"}}"#)));
    assert_eq!(code, -32602);
    // Duplicate official in setDeviceRepositories rejected.
    let (code, _) = error(&call(
        &mut session,
        &mut rpc,
        "packages.setDeviceRepositories",
        &format!(r#"{{"repositories":[{{"address":"{OFFICIAL_URL}","key":"{KEY_A}"}}],"hideOfficial":false}}"#),
    ));
    assert_eq!(code, -32602);

    // Revoked key in trust.json cannot be added as a repository.
    std::fs::write(
        home.path.join("trust.json"),
        format!("{{\"format\":\"oscairn.trust\",\"version\":1,\"keys\":[\n  {{\"key\":\"{KEY_C}\",\"name\":\"Bad\",\"scope\":[],\"revoked\":true}}\n]}}\n"),
    )
    .unwrap();
    let (code, msg) = error(&call(&mut session, &mut rpc, "packages.addRepository", &format!(r#"{{"address":"https://revoked.example.com","key":"{KEY_C}"}}"#)));
    assert_eq!(code, -32602);
    assert!(msg.contains("revoked"));
}

#[test]
fn assets_register_import_libraries_and_symlinks() {
    let home = TempHome::new("assets-rt");
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();

    // Initially empty.
    let r = call(&mut session, &mut rpc, "assets.libraries", "{}");
    assert_eq!(as_array(result(&r).member("libraries")).len(), 0);

    // Create a sample folder with a file, a nested file, and (on unix) a symlink.
    let pack = home.path.join("pack");
    let sub = pack.join("kicks");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(pack.join("a.wav"), b"hello-a").unwrap();
    std::fs::write(sub.join("b.wav"), b"hello-b").unwrap();
    #[cfg(unix)]
    {
        let outside = home.path.join("outside.wav");
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, pack.join("link.wav")).unwrap();
    }

    // Register folder.
    let r = call(&mut session, &mut rpc, "assets.register", &format!(r#"{{"folder":{}}}"#, json::quote(&pack.to_string_lossy())));
    let lib_id = as_str(result(&r).member("library")).to_owned();
    assert_eq!(lib_id.len(), 16);
    assert_eq!(as_str(result(&r).member("directory")), "");

    // Re-registering a subdirectory locates it inside the existing library.
    let r = call(&mut session, &mut rpc, "assets.register", &format!(r#"{{"folder":{}}}"#, json::quote(&sub.to_string_lossy())));
    assert_eq!(as_str(result(&r).member("library")), lib_id);
    assert_eq!(as_str(result(&r).member("directory")), "kicks");

    // assets.libraries shows 2 files (symlink skipped).
    let r = call(&mut session, &mut rpc, "assets.libraries", "{}");
    let libs = as_array(result(&r).member("libraries"));
    assert_eq!(libs.len(), 1);
    assert_eq!(as_str(libs[0].member("id")), lib_id);
    assert_eq!(as_str(libs[0].member("name")), "pack");
    assert_eq!(as_u64(libs[0].member("files")), 2);

    // Import a file into the user library.
    let src = home.path.join("snare.wav");
    std::fs::write(&src, b"snare-bytes").unwrap();
    let r = call(&mut session, &mut rpc, "assets.import", &format!(r#"{{"file":{}}}"#, json::quote(&src.to_string_lossy())));
    let res = result(&r);
    assert_eq!(as_str(res.member("library")), "user");
    let rel = as_str(res.member("path"));
    let sha = as_str(res.member("sha256"));
    assert_eq!(sha.len(), 64);
    assert!(rel.ends_with("/snare.wav"));
    assert!(home.path.join("assets").join("user").join(rel).is_file());

    // Importing a missing file or directory fails with -32005.
    let (code, msg) = error(&call(&mut session, &mut rpc, "assets.import", &format!(r#"{{"file":{}}}"#, json::quote(&pack.to_string_lossy()))));
    assert_eq!(code, -32005);
    assert!(msg.starts_with("file not found:"));

    // Registering a missing folder fails with -32005.
    let (code, msg) = error(&call(&mut session, &mut rpc, "assets.register", r#"{"folder":"/nonexistent/oscairn/path"}"#));
    assert_eq!(code, -32005);
    assert!(msg.starts_with("folder not found:"));

    // Hostile uninstall IDs (path traversal) are rejected without deleting anything.
    let (code, _) = error(&call(&mut session, &mut rpc, "assets.uninstall", r#"{"library":"../pack"}"#));
    assert_eq!(code, -32005);
    assert!(pack.is_dir());
}

fn install_fake_asset_package(home: &Path, id: &str, version: &str, dependency: bool, blob: &[u8]) {
    let store = home.join("assets").join("store");
    std::fs::create_dir_all(&store).unwrap();
    let blob_path = store.join(format!("{id}-blob"));
    std::fs::write(&blob_path, blob).unwrap();
    let tree = home.join("AssetLibraries").join(id).join(version);
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::hard_link(&blob_path, tree.join("tone.wav")).unwrap();
    std::fs::write(home.join("AssetLibraries").join(id).join(".terms"), format!("MIT\t{}\n", if dependency { "1" } else { "0" })).unwrap();
}

#[test]
fn assets_uninstall_and_collect_respect_users_and_dependency() {
    let home = TempHome::new("assets-gc");
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();

    install_fake_asset_package(&home.path, "org.test.dep", "1.0.0", true, b"12345678");
    install_fake_asset_package(&home.path, "org.test.manual", "1.0.0", false, b"abcdefgh");
    // Unlinked orphan blob and partial file in store.
    std::fs::write(home.path.join("assets").join("store").join("orphan"), b"xyz").unwrap();
    std::fs::write(home.path.join("assets").join("store").join(".tmp.partial"), b"12").unwrap();

    // Mark org.test.manual as used by a saved Performance root.
    let perf_dir = home.path.join("ext-perf");
    std::fs::create_dir_all(&perf_dir).unwrap();
    std::fs::write(
        perf_dir.join("performance.json"),
        r#"{"nodes":[{"assets":[{"library":"org.test.manual","path":"tone.wav","sha256":"0000"}]}]}"#,
    )
    .unwrap();
    std::fs::write(home.path.join("assets").join("roots.tsv"), format!("{}\torg.test.manual\t0000\ttone.wav\n", perf_dir.display())).unwrap();

    // Uninstall of used library is refused.
    let (code, msg) = error(&call(&mut session, &mut rpc, "assets.uninstall", r#"{"library":"org.test.manual"}"#));
    assert_eq!(code, -32005);
    assert!(msg.contains("is used by"));

    // Dry-run collect finds org.test.dep (1 file, 8 bytes) + orphan (3 bytes) + partial (2 bytes).
    let r = call(&mut session, &mut rpc, "assets.collect", r#"{"remove":false}"#);
    let res = result(&r);
    assert_eq!(as_array(res.member("libraries")).len(), 1);
    assert_eq!(as_str(as_array(res.member("libraries")).first()), "org.test.dep");
    assert_eq!(as_u64(res.member("files")), 3);
    assert_eq!(as_u64(res.member("bytes")), 13);

    // Real collect removes org.test.dep, orphan, and partial, plus org.test.dep's now-unlinked blob.
    let r = call(&mut session, &mut rpc, "assets.collect", r#"{"remove":true}"#);
    let res = result(&r);
    assert_eq!(as_array(res.member("libraries")).len(), 1);
    assert!(!home.path.join("AssetLibraries").join("org.test.dep").exists());
    assert!(home.path.join("AssetLibraries").join("org.test.manual").exists());
    assert!(!home.path.join("assets").join("store").join("orphan").exists());
    assert!(!home.path.join("assets").join("store").join(".tmp.partial").exists());

    // Remove usage and uninstall org.test.manual.
    std::fs::remove_file(home.path.join("assets").join("roots.tsv")).unwrap();
    let r = call(&mut session, &mut rpc, "assets.uninstall", r#"{"library":"org.test.manual"}"#);
    assert!(as_bool(result(&r).member("accepted")));
    assert!(!home.path.join("AssetLibraries").join("org.test.manual").exists());
}
