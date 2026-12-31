// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for RFC 0049 Stage 4 Section 6 (`versions.*` RPCs).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_control::files::library::LibraryQuery;
use oscairn_control::files::signing::make_key;
use oscairn_control::files::versions::{write_journal, Journal, JournalItem, MovesLock, PluginVersion};
use oscairn_control::session::{ChainPlace, PartInput, TrustedKey};
use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};
use oscairn_package::rules::{platform, plugin_folder_name};
use oscairn_package::write::bundle_digest;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempHome {
    _guard: MutexGuard<'static, ()>,
    path: PathBuf,
    prev: Option<std::ffi::OsString>,
}

impl TempHome {
    fn new(tag: &str) -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = std::env::temp_dir().join(format!("oscairn-s6-versions-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        let prev = std::env::var_os("OSCAIRN_DATA_HOME");
        std::env::set_var("OSCAIRN_DATA_HOME", &path);
        Self { _guard: guard, path, prev }
    }

    fn fake_worker(&self) -> String {
        let w = self.path.join("fake-worker");
        std::fs::write(&w, b"").unwrap();
        w.to_string_lossy().into_owned()
    }

    fn install_dummy_plugin(&self, format: &str, id: &str, version: &str) -> PathBuf {
        let dir = self.path.join("Plugins").join(format).join(plugin_folder_name(id, version)).join(platform());
        std::fs::create_dir_all(&dir).unwrap();
        let ext = if format == "lv2" { "lv2" } else { "clap" };
        let bundle = dir.join(format!("dummy.{ext}"));
        std::fs::write(&bundle, format!("dummy-{id}-{version}")).unwrap();
        bundle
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

fn str_of(v: Option<&Value>) -> &str {
    match v {
        Some(Value::String(s)) => s.as_str(),
        other => panic!("expected string, got {other:?}"),
    }
}

fn bool_of(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        other => panic!("expected bool, got {other:?}"),
    }
}

fn u64_of(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.parse::<u64>().unwrap(),
        other => panic!("expected number, got {other:?}"),
    }
}

fn poll_until_done(session: &mut Session, rpc: &mut JsonRpc, job: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let resp = call(session, rpc, "versions.job", &format!(r#"{{"job":{job}}}"#));
        let r = result(&resp);
        if str_of(r.member("state")) != "running" {
            return r.clone();
        }
        assert!(Instant::now() < deadline, "job {job} timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn write_perf(folder: &Path, id: &str, name: &str, revision: &str, version: &str, shared_follower: bool) {
    std::fs::create_dir_all(folder).unwrap();
    let extra = if shared_follower { r#","sound":"s1","engine":"other""# } else { "" };
    let doc = format!(
        r#"{{"format":"oscairn.performance","version":14,"info":{{"id":"{id}","name":"{name}","description":"","tags":[],"color":"","revision":"{revision}","parent":"","hash":"","origin":null}},"dependencies":{{"items":[]}},"nodes":[{{"key":"n1","name":"Synth","plugin":{{"format":"clap","id":"org.test.synth","version":"{version}"}}{extra}}}],"lock":{{"plugins":[{{"format":"clap","id":"org.test.synth","version":"{version}","platform":"{}","sha256":"old"}}]}}}}"#,
        platform()
    );
    std::fs::write(folder.join("performance.json"), doc).unwrap();
}
const MODEL_PLUGIN: &str = "org.kick.test.stepped";
const MODEL_TYPE: &str = "org.kick.test.model";
const MODEL_LAYOUT: &str = r#"{"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"p","elements":[{"element":"item-picker","id":"primary","type":"org.kick.test.model","maxVersion":1}]}]}"#;
const MODEL_MANIFEST: &str = r#"{"format":"oscairn.type","version":1,"id":"org.kick.test.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.kick.test.model"},"storage":"managed","folder":"Items/org.kick.test.model","identity":"id"}"#;

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

fn model_document(scale: &str) -> String {
    let mut out = String::from(r#"{"format":"org.kick.test.model","version":1,"info":{"id":"one","name":"One","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"scale":"#);
    out.push_str(scale);
    out.push_str("}\n");
    out
}

fn run_sign(sign: &str, args: &[String]) -> Result<(), String> {
    let status = Command::new(sign).args(args).status().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("oscairn-sign failed: {status}"))
    }
}

#[allow(clippy::too_many_arguments)]
fn install_model_plugin(
    session: &mut Session,
    home: &TempHome,
    sign: &str,
    fixture: &str,
    version: &str,
    claim: bool,
    layouts: &Path,
    library: &Path,
) -> Result<(), String> {
    let folder = home.path.join(format!("model-build-{version}"));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let build = folder.join("Synth.clap");
    std::fs::copy(fixture, &build).map_err(|e| e.to_string())?;
    let key = home.path.join("author.key");
    run_sign(
        sign,
        &[
            "build".into(),
            key.to_string_lossy().into_owned(),
            "clap".into(),
            MODEL_PLUGIN.into(),
            version.into(),
            platform(),
            build.to_string_lossy().into_owned(),
        ],
    )?;
    let archive = folder.join("Stepped.olib");
    let mut args = vec![
        "package".into(),
        "--license".into(),
        "MIT".into(),
        "--key".into(),
        key.to_string_lossy().into_owned(),
        "--id".into(),
        "org.kick.test".into(),
        "--name".into(),
        "Models".into(),
        "--release".into(),
        version.into(),
        "--plugin".into(),
        format!("{MODEL_PLUGIN}@{version}"),
        "Stepped".into(),
        "--build".into(),
        format!("{}={}", platform(), build.to_string_lossy()),
        "--layouts".into(),
        layouts.to_string_lossy().into_owned(),
        "--library".into(),
        "org.kick.test".into(),
        version.into(),
        "Types".into(),
        library.to_string_lossy().into_owned(),
    ];
    if claim {
        args.extend(["--opens-state-from".into(), MODEL_PLUGIN.into(), "1".into()]);
    }
    args.push(archive.to_string_lossy().into_owned());
    run_sign(sign, &args)?;
    session.install_archive(&archive.to_string_lossy(), true, &[], true, None).map_err(|e| format!("{e:?}"))?;
    if claim {
        for p in session.installed_plugins()? {
            if p.id == MODEL_PLUGIN && p.version == version && !p.claim_key.is_empty() {
                session
                    .set_trusted_key(TrustedKey {
                        id: String::new(),
                        key: p.claim_key,
                        name: "Author".into(),
                        scope: vec!["plugins".into()],
                        revoked: false,
                    })
                    .map_err(|e| format!("{e:?}"))?;
            }
        }
    }
    session.library_rescan()?;
    Ok(())
}

fn save_model(home: &TempHome, name: &str) -> Result<String, String> {
    let mut t = Session::new(48_000.0, 512)?;
    let build = home
        .path
        .join("Plugins")
        .join("clap")
        .join(plugin_folder_name(MODEL_PLUGIN, "1"))
        .join(platform())
        .join("Synth.clap");
    let node = t.add("synth", build.to_string_lossy().as_ref(), MODEL_PLUGIN)?;
    let part = t.add_part(name, PartInput::default(), None)?;
    t.insert_into_part(part, 0, node, ChainPlace::default())?;
    t.commit()?;
    t.set_parameter(node, 7, 0.8)?;
    t.service()?;
    t.save_performance_to_library(name, true)
}

#[test]
fn plan_move_undo_forget_round_trip() {
    let home = TempHome::new("roundtrip");
    home.install_dummy_plugin("clap", "org.test.synth", "1.0");
    home.install_dummy_plugin("clap", "org.test.synth", "2.0");

    let perf_dir = home.path.join("Performances").join("Lead.oscairn");
    write_perf(&perf_dir, "perf000000000001", "Lead", "rev1", "1.0", true);

    let mut session = Session::new(48_000.0, 512).unwrap();
    session.set_version_worker(home.fake_worker());
    let mut rpc = JsonRpc::new();

    // Plan finds the item (noClaim because there is no signed claim).
    let plan_resp = call(
        &mut session,
        &mut rpc,
        "versions.plan",
        r#"{"plugin":{"format":"clap","id":"org.test.synth","version":"1.0"},"to":"2.0","scope":{"all":true}}"#,
    );
    let plan_id = u64_of(result(&plan_resp).member("job"));
    let plan = poll_until_done(&mut session, &mut rpc, plan_id);
    assert_eq!(str_of(plan.member("state")), "done");
    assert_eq!(u64_of(plan.member("total")), 1);
    assert_eq!(u64_of(plan.member("checked")), 1);
    let Value::Array(items) = plan.member("items").unwrap() else { panic!("items array") };
    assert_eq!(items.len(), 1);
    assert_eq!(str_of(items[0].member("status")), "noClaim");

    // Moving without `withoutClaim: true` is refused.
    let refused = call(
        &mut session,
        &mut rpc,
        "versions.move",
        r#"{"plugin":{"format":"clap","id":"org.test.synth","version":"1.0"},"to":"2.0","items":["perf000000000001"]}"#,
    );
    let (code, msg) = error(&refused);
    assert_eq!(code, -32602);
    assert!(msg.contains("without the claim"), "{msg}");

    // Moving two items without a claim is also refused.
    let refused_two = call(
        &mut session,
        &mut rpc,
        "versions.move",
        r#"{"plugin":{"format":"clap","id":"org.test.synth","version":"1.0"},"to":"2.0","items":["perf000000000001","missing"],"withoutClaim":true}"#,
    );
    assert_eq!(error(&refused_two).0, -32602);

    // Move one item with `withoutClaim: true`.
    let move_resp = call(
        &mut session,
        &mut rpc,
        "versions.move",
        r#"{"plugin":{"format":"clap","id":"org.test.synth","version":"1.0"},"to":"2.0","items":["perf000000000001"],"withoutClaim":true}"#,
    );
    let move_job_id = u64_of(result(&move_resp).member("job"));
    let moved = poll_until_done(&mut session, &mut rpc, move_job_id);
    assert_eq!(str_of(moved.member("state")), "done", "{moved:?}");
    let move_id = str_of(moved.member("move")).to_owned();
    assert!(!move_id.is_empty());

    // Rewritten document points to 2.0 and has a new revision.
    let doc_after = std::fs::read_to_string(perf_dir.join("performance.json")).unwrap();
    assert!(doc_after.contains(r#""version":"2.0""#), "{doc_after}");
    assert!(!doc_after.contains(r#""sha256":"old""#), "{doc_after}");

    // versions.moves lists the kept move as undoable.
    let list = call(&mut session, &mut rpc, "versions.moves", "{}");
    let Value::Array(moves) = result(&list).member("moves").unwrap() else { panic!("moves array") };
    assert_eq!(moves.len(), 1);
    assert_eq!(str_of(moves[0].member("move")), move_id);
    assert!(bool_of(moves[0].member("undoable")));

    // Undo restores the 1.0 document and removes the kept move.
    let undo = call(&mut session, &mut rpc, "versions.undo", &format!(r#"{{"move":"{move_id}"}}"#));
    let Value::Array(undone) = result(&undo).member("items").unwrap() else { panic!("items") };
    assert_eq!(undone.len(), 1);
    assert_eq!(str_of(undone[0].member("id")), "perf000000000001");
    assert!(!bool_of(undone[0].member("savedSince")));

    let doc_restored = std::fs::read_to_string(perf_dir.join("performance.json")).unwrap();
    assert!(doc_restored.contains(r#""version":"1.0""#), "{doc_restored}");
    assert!(!home.path.join("Moves").join(&move_id).exists());

    // Move again, then forget it.
    let move2 = call(
        &mut session,
        &mut rpc,
        "versions.move",
        r#"{"plugin":{"format":"clap","id":"org.test.synth","version":"1.0"},"to":"2.0","items":["perf000000000001"],"withoutClaim":true}"#,
    );
    let moved2 = poll_until_done(&mut session, &mut rpc, u64_of(result(&move2).member("job")));
    let move2_id = str_of(moved2.member("move")).to_owned();
    let forget = call(&mut session, &mut rpc, "versions.forget", &format!(r#"{{"move":"{move2_id}"}}"#));
    assert!(bool_of(result(&forget).member("accepted")));
    assert!(!home.path.join("Moves").join(&move2_id).exists());
}

#[test]
fn moves_sorted_newest_first_and_saved_since() {
    let home = TempHome::new("sort-saved-since");
    let perf_dir = home.path.join("Performances").join("Pad.oscairn");
    write_perf(&perf_dir, "perf000000000002", "Pad", "rev_current", "2.0", true);

    for (id, date, rev) in [
        ("2026-01-01-aaaaaaaa", "2026-01-01T00:00:00Z", "rev_old"),
        ("2026-03-01-cccccccc", "2026-03-01T00:00:00Z", "rev_stale"),
        ("2026-02-01-bbbbbbbb", "2026-02-01T00:00:00Z", "rev_current"),
    ] {
        std::fs::create_dir_all(home.path.join("Moves").join(id).join("perf000000000002")).unwrap();
        write_journal(&Journal {
            move_id: id.into(),
            date: date.into(),
            state: "done".into(),
            plugin: PluginVersion { format: "clap".into(), id: "org.test.synth".into(), version: "1.0".into() },
            to: "2.0".into(),
            items: vec![JournalItem {
                id: "perf000000000002".into(),
                kind: "performance".into(),
                revision: rev.into(),
                path: "Performances/Pad.oscairn".into(),
            }],
            undoing: Vec::new(),
        })
        .unwrap();
    }

    let mut session = Session::new(48_000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();
    let list = call(&mut session, &mut rpc, "versions.moves", "{}");
    let Value::Array(moves) = result(&list).member("moves").unwrap() else { panic!("moves") };
    assert_eq!(moves.len(), 3);
    assert_eq!(str_of(moves[0].member("move")), "2026-03-01-cccccccc");
    assert!(!bool_of(moves[0].member("undoable")));
    assert_eq!(str_of(moves[1].member("move")), "2026-02-01-bbbbbbbb");
    assert!(bool_of(moves[1].member("undoable")));
    assert_eq!(str_of(moves[2].member("move")), "2026-01-01-aaaaaaaa");
    assert!(!bool_of(moves[2].member("undoable")));

    // Undoing a stale move reports savedSince: true and keeps the folder untouched.
    let undo = call(&mut session, &mut rpc, "versions.undo", r#"{"move":"2026-03-01-cccccccc"}"#);
    let Value::Array(items) = result(&undo).member("items").unwrap() else { panic!("items") };
    assert_eq!(items.len(), 1);
    assert!(bool_of(items[0].member("savedSince")));
}

#[test]
fn hostile_journals_and_recovery_and_unknown_items() {
    let home = TempHome::new("hostile");
    // Unsettled journal with bad path traversal -> undo/forget report -32005.
    let bad_dir = home.path.join("Moves").join("bad-move");
    std::fs::create_dir_all(&bad_dir).unwrap();
    std::fs::write(
        bad_dir.join("move.json"),
        r#"{"plugin":{"format":"clap","id":"x","version":"1"},"to":"2","date":"2026-01-01T00:00:00Z","state":"done","items":[{"id":"i1","kind":"performance","revision":"r1","path":"../escape"}],"undoing":[]}"#,
    )
    .unwrap();

    // Unsettled "preparing" move with a staged .new copy and no library folder is recovered on Session::new.
    let rec_dir = home.path.join("Moves").join("rec-move");
    std::fs::create_dir_all(rec_dir.join("perf_rec.new")).unwrap();
    std::fs::write(rec_dir.join("perf_rec.new").join("performance.json"), "{}").unwrap();
    std::fs::create_dir_all(home.path.join("Performances")).unwrap();
    write_journal(&Journal {
        move_id: "rec-move".into(),
        date: "2026-01-01T00:00:00Z".into(),
        state: "swapping".into(),
        plugin: PluginVersion { format: "clap".into(), id: "x".into(), version: "1".into() },
        to: "2".into(),
        items: vec![JournalItem {
            id: "perf_rec".into(),
            kind: "performance".into(),
            revision: "r2".into(),
            path: "Performances/Rec.oscairn".into(),
        }],
        undoing: Vec::new(),
    })
    .unwrap();

    let mut session = Session::new(48_000.0, 512).unwrap();
    assert!(home.path.join("Performances/Rec.oscairn/performance.json").exists());

    let mut rpc = JsonRpc::new();
    let (code, msg) = error(&call(&mut session, &mut rpc, "versions.undo", r#"{"move":"bad-move"}"#));
    assert_eq!(code, -32005);
    assert!(msg.contains("cannot keep"), "{msg}");
    let (code2, _) = error(&call(&mut session, &mut rpc, "versions.forget", r#"{"move":"bad-move"}"#));
    assert_eq!(code2, -32005);

    // Path traversal move IDs are -32602 "no move ...".
    for hostile in ["", ".", "..", "../bad-move", "a/b", ".hidden"] {
        let (c, m) = error(&call(&mut session, &mut rpc, "versions.undo", &format!(r#"{{"move":"{hostile}"}}"#)));
        assert_eq!(c, -32602, "hostile={hostile}");
        assert_eq!(m, format!("no move {hostile}"));
    }
    // And those that reach outside the moves folder on Windows: a backslash or a drive (#967). Elsewhere they are plain
    // names, so a settled move is put under each and the ID alone refuses it.
    for (sent, hostile) in [(r"a\\b", r"a\b"), (r"..\\bad-move", r"..\bad-move"), ("C:bad-move", "C:bad-move")] {
        if cfg!(unix) {
            let planted = home.path.join("Moves").join(hostile);
            std::fs::create_dir_all(&planted).unwrap();
            std::fs::write(planted.join("move.json"), r#"{"plugin":{"format":"clap","id":"x","version":"1"},"to":"2","date":"2026-01-01T00:00:00Z","state":"done","items":[],"undoing":[]}"#).unwrap();
        }
        let (c, m) = error(&call(&mut session, &mut rpc, "versions.forget", &format!(r#"{{"move":"{sent}"}}"#)));
        assert_eq!((c, m), (-32602, format!("no move {hostile}")), "hostile={hostile}");
    }

    // Missing worker returns -32005.
    session.set_version_worker("");
    if option_env!("OSCAIRN_VERSIONS_WORKER").is_none_or(|s| s.is_empty() || !Path::new(s).is_file()) {
        let (c, m) = error(&call(
            &mut session,
            &mut rpc,
            "versions.plan",
            r#"{"plugin":{"format":"clap","id":"x","version":"1"},"to":"2","scope":{"all":true}}"#,
        ));
        assert_eq!(c, -32005);
        assert!(m.contains("no plugin worker program"), "{m}");
    }

    // Unknown item in plan is returned as refused "not in the library".
    home.install_dummy_plugin("clap", "x", "2");
    session.set_version_worker(home.fake_worker());
    let plan = call(
        &mut session,
        &mut rpc,
        "versions.plan",
        r#"{"plugin":{"format":"clap","id":"x","version":"1"},"to":"2","scope":{"items":["ghost"]}}"#,
    );
    let done = poll_until_done(&mut session, &mut rpc, u64_of(result(&plan).member("job")));
    let Value::Array(items) = done.member("items").unwrap() else { panic!("items") };
    assert_eq!(items.len(), 1);
    assert_eq!(str_of(items[0].member("id")), "ghost");
    assert_eq!(str_of(items[0].member("status")), "refused");
    assert_eq!(str_of(items[0].member("reason")), "not in the library");

    // MovesLock sanity check.
    let lock = MovesLock::new().unwrap();
    assert!(lock.held());
}

fn job_item<'a>(job: &'a Value, id: &str) -> &'a Value {
    let Value::Array(items) = job.member("items").unwrap() else { panic!("items array") };
    items.iter().find(|item| str_of(item.member("id")) == id).unwrap()
}

fn set_fixture_env(name: &std::ffi::CStr, name_str: &str, value: Option<&str>) {
    #[cfg(windows)]
    #[allow(unsafe_code)]
    {
        extern "C" {
            fn _putenv_s(name: *const std::ffi::c_char, value: *const std::ffi::c_char) -> i32;
        }
        if let Ok(val) = std::ffi::CString::new(value.unwrap_or("")) {
            assert_eq!(unsafe { _putenv_s(name.as_ptr(), val.as_ptr()) }, 0);
        }
    }
    #[cfg(not(windows))]
    let _ = name;
    match value {
        Some(v) => std::env::set_var(name_str, v),
        None => std::env::remove_var(name_str),
    }
}

#[test]
fn version_moves_report_named_models() -> Result<(), String> {
    if let Some(value) = std::env::var_os("OSCAIRN_TEST_SIGN") {
        assert!(!value.is_empty(), "OSCAIRN_TEST_SIGN is empty in control-rust");
    }
    let var = |name: &str| std::env::var(name).ok().filter(|p| !p.is_empty());
    let (Some(v1), Some(v2), Some(sign), Some(worker)) =
        (var("OSCAIRN_TEST_FIXTURE_V1"), var("OSCAIRN_TEST_FIXTURE_V2"), var("OSCAIRN_TEST_SIGN"), var("OSCAIRN_VERSIONS_WORKER"))
    else {
        eprintln!("version-move fixtures or signer not set: skipped");
        return Ok(());
    };
    let home = TempHome::new("model-moves");
    make_key(&home.path.join("author.key")).map_err(|e| e.to_string())?;
    let layouts = home.path.join("model-layouts");
    let library = home.path.join("model-library");
    write_file(&layouts.join("main.json"), MODEL_LAYOUT)?;
    write_file(&library.join("Types/org.kick.test/model.json"), MODEL_MANIFEST)?;
    let mut session = Session::new(48_000.0, 512)?;
    session.set_version_worker(worker);
    install_model_plugin(&mut session, &home, &sign, &v1, "1", false, &layouts, &library)?;
    install_model_plugin(&mut session, &home, &sign, &v2, "2", true, &layouts, &library)?;
    let model_root = home.path.join("Libraries/org.kick.test.models");
    write_file(
        &model_root.join("library.json"),
        r#"{"id":"org.kick.test.models","name":"Models","items":[{"kind":"org.kick.test.model","id":"one","name":"One","path":"Items/org.kick.test.model/One.omodel","signatures":[]}]}"#,
    )?;
    let model_path = model_root.join("Items/org.kick.test.model/One.omodel/model.json");
    write_file(&model_path, &model_document("0.5"))?;
    session.library_rescan()?;
    let listed = session.asset_items(MODEL_TYPE, 0)?;
    assert_eq!(listed.items.len(), 1, "the model is listed");
    let original_hash = listed.items[0].hash.clone();
    let original_path = PathBuf::from(&listed.items[0].path);
    let pick = format!("primary:{MODEL_TYPE}:one:{original_hash}");
    set_fixture_env(c"KICK_FIXTURE_PICK_ON_INIT", "KICK_FIXTURE_PICK_ON_INIT", Some(&pick));
    let id = save_model(&home, "Model")?;
    set_fixture_env(c"KICK_FIXTURE_PICK_ON_INIT", "KICK_FIXTURE_PICK_ON_INIT", None);
    session.library_rescan()?;
    let mut rpc = JsonRpc::new();
    let plan = |session: &mut Session, rpc: &mut JsonRpc, method: &str| {
        call(
            session,
            rpc,
            method,
            &format!(r#"{{"plugin":{{"format":"clap","id":"{MODEL_PLUGIN}","version":"1"}},"to":"2","scope":{{"items":["{id}"]}}}}"#),
        )
    };
    let plan_id = u64_of(result(&plan(&mut session, &mut rpc, "versions.plan")).member("job"));
    let unchanged = poll_until_done(&mut session, &mut rpc, plan_id);
    let same = job_item(&unchanged, &id);
    assert_eq!(str_of(same.member("status")), "movable");
    assert!(matches!(same.member("models"), Some(Value::Array(models)) if models.is_empty()));

    write_file(&original_path, &model_document("1.5"))?;
    session.library_rescan()?;
    let changed_listed = session.asset_items(MODEL_TYPE, 0)?;
    assert_eq!(changed_listed.items.len(), 1);
    assert_ne!(changed_listed.items[0].hash, original_hash);
    let changed_hash = changed_listed.items[0].hash.clone();
    let plan_id = u64_of(result(&plan(&mut session, &mut rpc, "versions.plan")).member("job"));
    let changed = poll_until_done(&mut session, &mut rpc, plan_id);
    let different = job_item(&changed, &id);
    assert_eq!(str_of(different.member("status")), "changed");
    let Value::Array(models) = different.member("models").unwrap() else { panic!("models array") };
    assert_eq!(models.len(), 1);
    let model = &models[0];
    assert_eq!(str_of(model.member("node")), "node-1");
    assert_eq!(str_of(model.member("picker")), "primary");
    assert_eq!(str_of(model.member("type")), MODEL_TYPE);
    assert_eq!(str_of(model.member("id")), "one");
    assert_eq!(str_of(model.member("before")), original_hash.as_str());
    assert_eq!(str_of(model.member("after")), changed_hash.as_str());

    let move_response = call(
        &mut session,
        &mut rpc,
        "versions.move",
        &format!(r#"{{"plugin":{{"format":"clap","id":"{MODEL_PLUGIN}","version":"1"}},"to":"2","items":["{id}"]}}"#),
    );
    let move_id = u64_of(result(&move_response).member("job"));
    let moved = poll_until_done(&mut session, &mut rpc, move_id);
    let moved_item = job_item(&moved, &id);
    assert_eq!(str_of(moved_item.member("status")), "moved");
    let Value::Array(models) = moved_item.member("models").unwrap() else { panic!("models array") };
    assert_eq!(models.len(), 1);
    assert_eq!(str_of(models[0].member("after")), changed_hash.as_str());
    Ok(())
}

// version_moves.cpp's open Performance: one of two nodes moved is a mix, the versions in order; both moved is none.
#[test]
fn session_status_says_which_plugins_play_at_mixed_versions() -> Result<(), String> {
    let var = |name: &str| std::env::var(name).ok().filter(|p| !p.is_empty());
    let (Some(v1), Some(v2), Some(sign)) = (var("OSCAIRN_TEST_FIXTURE_V1"), var("OSCAIRN_TEST_FIXTURE_V2"), var("OSCAIRN_TEST_SIGN")) else {
        eprintln!("version-move fixtures or signer not set: skipped");
        return Ok(());
    };
    let home = TempHome::new("mixed");
    make_key(&home.path.join("author.key")).map_err(|e| e.to_string())?;
    let layouts = home.path.join("model-layouts");
    let library = home.path.join("model-library");
    write_file(&layouts.join("main.json"), MODEL_LAYOUT)?;
    write_file(&library.join("Types/org.kick.test/model.json"), MODEL_MANIFEST)?;
    let mut session = Session::new(48_000.0, 512)?;
    install_model_plugin(&mut session, &home, &sign, &v1, "1", false, &layouts, &library)?;
    install_model_plugin(&mut session, &home, &sign, &v2, "2", true, &layouts, &library)?;
    let build = home.path.join("Plugins/clap").join(plugin_folder_name(MODEL_PLUGIN, "1")).join(platform()).join("Synth.clap");
    let mut add = |name: &str| -> Result<u32, String> {
        let node = session.add(name, &build.to_string_lossy(), MODEL_PLUGIN)?;
        let part = session.add_part(name, PartInput::default(), None)?;
        session.insert_into_part(part, 0, node, ChainPlace::default())?;
        Ok(node)
    };
    let first = add("one")?;
    add("two")?;
    session.commit()?;
    let mut rpc = JsonRpc::new();
    let mixed = |session: &mut Session, rpc: &mut JsonRpc| {
        let reply = rpc.dispatch(session, br#"{"jsonrpc":"2.0","id":1,"method":"session.status"}"#).unwrap();
        let (_, rest) = reply.split_once(r#""mixedVersions":"#).unwrap();
        rest.split_once(r#","ringOut""#).unwrap().0.to_owned()
    };
    let use_version = |session: &mut Session, rpc: &mut JsonRpc, nodes: &str| {
        let params = format!(r#"{{"plugin":{{"format":"clap","id":"{MODEL_PLUGIN}","version":"1"}},"to":"2"{nodes}}}"#);
        result(&call(session, rpc, "parts.useVersion", &params));
    };
    assert_eq!(mixed(&mut session, &mut rpc), "[]", "one version");
    use_version(&mut session, &mut rpc, &format!(r#","nodes":[{first}]"#));
    let both = format!(r#"[{{"format":"clap","id":"{MODEL_PLUGIN}","name":"Stepped","versions":["1","2"],"claimed":true,"soundChanges":null}}]"#);
    assert_eq!(mixed(&mut session, &mut rpc), both, "one node moved");
    use_version(&mut session, &mut rpc, "");
    assert_eq!(mixed(&mut session, &mut rpc), "[]", "both moved");
    Ok(())
}

// A picker only one build's layout has, with nothing chosen, changes no model: no {before: null, after: null} entry.
#[test]
fn version_moves_skip_unselected_added_and_removed_pickers() -> Result<(), String> {
    let var = |name: &str| std::env::var(name).ok().filter(|p| !p.is_empty());
    let (Some(v1), Some(v2), Some(sign), Some(worker)) =
        (var("OSCAIRN_TEST_FIXTURE_V1"), var("OSCAIRN_TEST_FIXTURE_V2"), var("OSCAIRN_TEST_SIGN"), var("OSCAIRN_VERSIONS_WORKER"))
    else {
        eprintln!("version-move fixtures or signer not set: skipped");
        return Ok(());
    };
    let home = TempHome::new("model-unselected");
    make_key(&home.path.join("author.key")).map_err(|e| e.to_string())?;
    let with_picker = |extra: &str| {
        let at = MODEL_LAYOUT.rfind("]}]}").unwrap_or(MODEL_LAYOUT.len());
        format!(r#"{},{{"element":"item-picker","id":"{extra}","type":"org.kick.test.model","maxVersion":1}}{}"#, &MODEL_LAYOUT[..at], &MODEL_LAYOUT[at..])
    };
    let (layouts1, layouts2, library) = (home.path.join("layouts-1"), home.path.join("layouts-2"), home.path.join("model-library"));
    write_file(&layouts1.join("main.json"), &with_picker("gone"))?;
    write_file(&layouts2.join("main.json"), &with_picker("extra"))?;
    write_file(&library.join("Types/org.kick.test/model.json"), MODEL_MANIFEST)?;
    let mut session = Session::new(48_000.0, 512)?;
    session.set_version_worker(worker);
    install_model_plugin(&mut session, &home, &sign, &v1, "1", false, &layouts1, &library)?;
    install_model_plugin(&mut session, &home, &sign, &v2, "2", true, &layouts2, &library)?;
    let id = save_model(&home, "Unselected")?;
    session.library_rescan()?;
    let mut rpc = JsonRpc::new();
    let params = format!(r#"{{"plugin":{{"format":"clap","id":"{MODEL_PLUGIN}","version":"1"}},"to":"2","scope":{{"items":["{id}"]}}}}"#);
    let plan_id = u64_of(result(&call(&mut session, &mut rpc, "versions.plan", &params)).member("job"));
    let plan = poll_until_done(&mut session, &mut rpc, plan_id);
    let got = job_item(&plan, &id);
    assert_eq!(str_of(got.member("status")), "movable");
    assert!(matches!(got.member("models"), Some(Value::Array(models)) if models.is_empty()), "no model entries: {:?}", got.member("models"));
    Ok(())
}

/// moves_review.cpp's crashes: the process ends at each step of a move, then of its undo (OSCAIRN_MOVE_CRASH_AT), and
/// the next start finds the item whole, at one version or the other, and the kept move settled with the old one in it.
#[test]
fn a_crash_at_any_step_of_a_move_or_its_undo_loses_nothing() {
    const ITEM: &str = "perf000000000001";
    let home = TempHome::new("crash");
    let start = |stage: &str| {
        let _ = std::fs::remove_dir_all(&home.path);
        home.install_dummy_plugin("clap", "org.test.synth", "1.0");
        home.install_dummy_plugin("clap", "org.test.synth", "2.0");
        write_perf(&home.path.join("Performances/Lead.oscairn"), ITEM, "Lead", "rev1", "1.0", true);
        if stage == "undo" {
            assert_eq!(crash_child(&home, "move", 0), Some(0), "a whole move");
        }
    };
    for stage in ["move", "undo"] {
        let mut step = 1;
        loop {
            start(stage);
            let code = crash_child(&home, stage, step);
            let what = format!("{stage}, step {step}");
            assert!(matches!(code, Some(0 | 86)), "{what}: the child ends with {code:?}");

            let mut session = Session::new(48_000.0, 512).unwrap();
            let listed = session.library_query(&LibraryQuery { id: ITEM.into(), ..LibraryQuery::default() }).unwrap().items;
            assert_eq!(listed.len(), 1, "{what}: the item is in the library once");
            let document = std::fs::read_to_string(Path::new(&listed[0].item.path).join("performance.json")).unwrap();
            let (old, new) = (document.contains(r#""version":"1.0""#), document.contains(r#""version":"2.0""#));
            assert!(old != new, "{what}: the item is whole, at one version: {document}");
            let moves = call(&mut session, &mut JsonRpc::new(), "versions.moves", "{}");
            let Some(Value::Array(moves)) = result(&moves).member("moves") else { panic!("moves array") };
            assert!(moves.len() <= 1, "{what}");
            if new {
                assert_eq!(moves.len(), 1, "{what}: a moved item's move is kept");
                assert!(bool_of(moves[0].member("undoable")), "{what}: and can be undone");
                let kept = home.path.join("Moves").join(str_of(moves[0].member("move"))).join(ITEM).join("performance.json");
                assert!(std::fs::read_to_string(&kept).unwrap().contains(r#""version":"1.0""#), "{what}: the old one is kept");
            }
            for folder in std::fs::read_dir(home.path.join("Moves")).into_iter().flatten() {
                for file in std::fs::read_dir(folder.unwrap().path()).unwrap() {
                    let name = file.unwrap().file_name();
                    assert!(!name.to_string_lossy().ends_with(".new"), "{what}: a copy left behind: {name:?}");
                }
            }
            if code == Some(0) {
                assert_eq!(new, stage == "move", "{what}: with no crash it is done");
                break;
            }
            step += 1;
        }
        assert!(step > 3, "the {stage} was cut at {} steps only", step - 1);
    }
}

/// `stage` in a process of its own that ends at journal step `step` (0: never), and its exit code.
fn crash_child(home: &TempHome, stage: &str, step: u32) -> Option<i32> {
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "crash_child_of_a_move"]).env("OSCAIRN_DATA_HOME", &home.path).env("OSCAIRN_TEST_CRASH_STAGE", stage);
    child.env("OSCAIRN_MOVE_CRASH_AT", step.to_string()).env("OSCAIRN_TEST_CRASH_WORKER", home.fake_worker());
    child.output().unwrap().status.code()
}

/// Nothing by itself: crash_child runs it.
#[test]
fn crash_child_of_a_move() {
    let Ok(stage) = std::env::var("OSCAIRN_TEST_CRASH_STAGE") else { return };
    let (mut session, mut rpc) = (Session::new(48_000.0, 512).unwrap(), JsonRpc::new());
    session.set_version_worker(std::env::var("OSCAIRN_TEST_CRASH_WORKER").unwrap());
    if stage == "undo" {
        let moves = call(&mut session, &mut rpc, "versions.moves", "{}");
        let Some(Value::Array(moves)) = result(&moves).member("moves") else { panic!("moves array") };
        let undo = format!(r#"{{"move":"{}"}}"#, str_of(moves[0].member("move")));
        result(&call(&mut session, &mut rpc, "versions.undo", &undo));
        return;
    }
    let moving = r#"{"plugin":{"format":"clap","id":"org.test.synth","version":"1.0"},"to":"2.0","items":["perf000000000001"],"withoutClaim":true}"#;
    let started = call(&mut session, &mut rpc, "versions.move", moving);
    let job = u64_of(result(&started).member("job"));
    assert_eq!(str_of(poll_until_done(&mut session, &mut rpc, job).member("state")), "done");
}

// ---- The independent review's cases (core/control/tests/moves_review.cpp), on the kick fixture at versions 1 and 2 ----

const SYNTH: &str = "org.kick.test.synth";

/// The fixtures at versions 1 and 2, the signer and the versions worker, or None where CMake did not build them.
fn real() -> Option<[String; 4]> {
    let var = |name: &str| std::env::var(name).ok().filter(|p| !p.is_empty());
    let found = (var("OSCAIRN_TEST_FIXTURE_V1"), var("OSCAIRN_TEST_FIXTURE_V2"), var("OSCAIRN_TEST_SIGN"), var("OSCAIRN_VERSIONS_WORKER"));
    let (Some(v1), Some(v2), Some(sign), Some(worker)) = found else {
        eprintln!("version-move fixtures, signer or worker not set: skipped");
        return None;
    };
    Some([v1, v2, sign, worker])
}

fn v1() -> PluginVersion {
    PluginVersion { format: "clap".into(), id: SYNTH.into(), version: "1".into() }
}

/// A build of the synth at `version`, signed by `key`, packed with or without the claim to open version 1's state, installed.
fn install_synth(s: &mut Session, home: &TempHome, paths: [&str; 2], key: &str, version: &str, claim: bool, trust: bool) {
    install_synth_saying(s, home, paths, key, version, claim, trust, "");
}

/// `install_synth`, its claim saying what may sound different (`changes`, empty for the same sound).
#[allow(clippy::too_many_arguments)]
fn install_synth_saying(s: &mut Session, home: &TempHome, paths: [&str; 2], key: &str, version: &str, claim: bool, trust: bool, changes: &str) {
    install_synth_from(s, home, paths, key, version, claim.then_some("1"), trust, changes);
}

/// `install_synth_saying`, its claim to open state from version `floor` on.
#[allow(clippy::too_many_arguments)]
fn install_synth_from(s: &mut Session, home: &TempHome, [sign, fixture]: [&str; 2], key: &str, version: &str, floor: Option<&str>, trust: bool, changes: &str) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let folder = home.path.join(format!("build-{version}-{}", N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    std::fs::create_dir_all(&folder).unwrap();
    let (build, archive) = (folder.join("Synth.clap"), folder.join("Synth.olib"));
    std::fs::copy(fixture, &build).unwrap();
    let (key_file, build_file) = (home.path.join(key).to_string_lossy().into_owned(), build.to_string_lossy().into_owned());
    run_sign(sign, &["build".into(), key_file.clone(), "clap".into(), SYNTH.into(), version.into(), platform(), build_file.clone()]).unwrap();
    let mut args: Vec<String> = ["plugin-package", "--license", "MIT", "--key"].map(String::from).into();
    args.push(key_file);
    if let Some(floor) = floor {
        args.extend(["--opens-state-from".into(), SYNTH.into(), floor.into()]);
    }
    if !changes.is_empty() {
        args.extend(["--sound-changes".into(), SYNTH.into(), changes.into()]);
    }
    args.extend([archive.to_string_lossy().into_owned(), "clap".into(), SYNTH.into(), version.into(), "Synth".into(), format!("{}={build_file}", platform())]);
    run_sign(sign, &args).unwrap();
    s.install_archive(&archive.to_string_lossy(), false, &[], true, None).unwrap();
    if trust {
        for p in s.installed_plugins().unwrap() {
            if p.version == version && !p.claim_key.is_empty() {
                s.set_trusted_key(TrustedKey { id: String::new(), key: p.claim_key, name: "Author".into(), scope: vec!["plugins".into()], revoked: false }).unwrap();
            }
        }
    }
}

/// A part playing version 1 at gain .8, saved as a Performance of the library.
fn save_synth(s: &mut Session, name: &str) -> String {
    save_synth_at(s, name, "1")
}

/// `save_synth` at the installed `version`.
fn save_synth_at(s: &mut Session, name: &str, version: &str) -> String {
    let build = stored_build(version);
    let mut t = Session::new(48_000.0, 128).unwrap();
    let node = t.add("synth", build.to_str().unwrap(), SYNTH).unwrap();
    let part = t.add_part(name, PartInput::default(), None).unwrap();
    t.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    t.commit().unwrap();
    t.set_parameter(node, 7, 0.8).unwrap();
    t.service().unwrap();
    let id = t.save_performance_to_library(name, true).unwrap();
    drop(t);
    s.library_rescan().unwrap();
    id
}

fn wait(s: &mut Session, job: u64) -> oscairn_control::session::VersionJob {
    for _ in 0..5000 {
        let j = s.version_job(job).unwrap();
        if j.state != "running" {
            return j;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the job ends");
}

fn all() -> oscairn_control::session::VersionScope {
    oscairn_control::session::VersionScope { all: true, ..Default::default() }
}

fn status(j: &oscairn_control::session::VersionJob, id: &str) -> String {
    j.items.iter().find(|i| i.id == id).map_or("absent".into(), |i| if i.reason.is_empty() { i.status.clone() } else { format!("{} ({})", i.status, i.reason) })
}

fn item_path(s: &mut Session, id: &str) -> PathBuf {
    PathBuf::from(&s.library_query(&LibraryQuery { id: id.into(), ..LibraryQuery::default() }).unwrap().items[0].item.path)
}

fn version_of(s: &mut Session, item: &str) -> &'static str {
    let doc = std::fs::read_to_string(item_path(s, item).join("performance.json")).unwrap();
    if doc.contains(r#""version":"2","pathHint""#) {
        "2"
    } else if doc.contains(r#""version":"1","pathHint""#) {
        "1"
    } else {
        "?"
    }
}

fn two_builds(tag: &str) -> Option<(TempHome, Session, [String; 4])> {
    let [v1, v2, sign, worker] = real()?;
    let home = TempHome::new(tag);
    make_key(&home.path.join("author.key")).unwrap();
    make_key(&home.path.join("other.key")).unwrap();
    let mut s = Session::new(48_000.0, 128).unwrap();
    s.set_version_worker(worker.clone());
    install_synth(&mut s, &home, [&sign, &v1], "author.key", "1", false, false);
    Some((home, s, [v1, v2, sign, worker]))
}

#[test]
fn a_claim_under_a_revoked_or_untrusted_key_is_not_honored() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("review-d1") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let key = s.installed_plugins().unwrap().into_iter().find(|p| p.version == "2").unwrap().claim_key;
    assert!(!key.is_empty(), "the claim is kept");
    let plan = |s: &mut Session| {
        let job = s.plan_version_move(v1(), "2".into(), all()).unwrap();
        wait(s, job)
    };
    assert!(plan(&mut s).claim.is_some(), "a claim under a trusted key is honored");
    let trust = |s: &mut Session, scope: &str, revoked: bool| {
        s.set_trusted_key(TrustedKey { id: String::new(), key: key.clone(), name: "author".into(), scope: vec![scope.into()], revoked }).unwrap();
    };
    trust(&mut s, "plugins", true);
    assert!(plan(&mut s).claim.is_none(), "a claim signed by a revoked key is not honored");
    trust(&mut s, "content", false);
    assert!(plan(&mut s).claim.is_none(), "nor one whose key is not trusted for plugins");
    let (b, c) = (save_synth(&mut s, "Beta"), save_synth(&mut s, "Gamma"));
    let why = format!("{:?}", s.move_versions(v1(), "2".into(), vec![b, c], false).unwrap_err());
    assert!(why.contains("does not say it opens"), "without a trusted claim, two items are refused: {why}");
}

#[test]
fn another_keys_archive_of_a_build_does_not_replace_the_claim() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("review-d2") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, false);
    // Another key signs the same build bytes and says nothing of version 1's state.
    let folder = home.path.join("other-build");
    std::fs::create_dir_all(&folder).unwrap();
    let build = folder.join("Synth.clap");
    std::fs::copy(&v2, &build).unwrap();
    let (key, build_file, archive) = (home.path.join("other.key").to_string_lossy().into_owned(), build.to_string_lossy().into_owned(), folder.join("O.olib").to_string_lossy().into_owned());
    run_sign(&sign, &["build".into(), key.clone(), "clap".into(), SYNTH.into(), "2".into(), platform(), build_file.clone()]).unwrap();
    let args = ["plugin-package", "--license", "MIT", "--key", &key, "--opens-state-from", SYNTH, "0", &archive, "clap", SYNTH, "2", "Synth", &format!("{}={build_file}", platform())];
    run_sign(&sign, &args.map(String::from)).unwrap();
    s.install_archive(&archive, false, &[], true, None).unwrap();
    let shown = |s: &mut Session| s.installed_plugins().unwrap().into_iter().find(|p| p.version == "2").unwrap();
    assert_eq!(shown(&mut s).opens_state_from, "1", "another publisher's archive must not replace the recorded claim");
    // A claim whose key signed no stored build (plugin.json edited, or its builds replaced since) is shown as none.
    let json = home.path.join("Plugins/clap").join(plugin_folder_name(SYNTH, "2")).join("plugin.json");
    std::fs::write(json, format!(r#"{{"format":"clap","id":"{SYNTH}","version":"2","name":"Synth","license":"MIT","opensStateFrom":"1","claimKey":"{}"}}"#, "a".repeat(64))).unwrap();
    let p = shown(&mut s);
    assert!(p.opens_state_from.is_empty() && p.claim_key.is_empty(), "plugins.list shows no claim under a key that signed no stored build: {}", p.claim_key);
}

/// The C++ ~VersionWork: a Session that goes while a move runs cancels it, waits for it and leaves nothing of it.
#[test]
fn a_session_that_goes_while_a_move_runs_waits_for_it_and_removes_its_copies() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("move-dropped") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let a = save_synth(&mut s, "Alpha");
    let job = s.move_versions(v1(), "2".into(), vec![a], false).unwrap();
    let staged = || std::fs::read_dir(&home.path).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".move-")).count();
    assert!(s.version_job(job).unwrap().state == "running" && staged() == 1, "the move runs, with a folder for its copies");
    drop(s);
    assert_eq!(staged(), 0, "its copies are gone with the Session");
}

#[test]
fn a_move_that_cannot_record_itself_fails_and_a_later_job_can_start() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("review-d3") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let a = save_synth(&mut s, "Alpha");
    let before = std::fs::read_to_string(item_path(&mut s, &a).join("performance.json")).unwrap();
    std::fs::write(home.path.join("Moves"), "x").unwrap(); // Moves is a file, as a full disk would leave it
    let started = s.move_versions(v1(), "2".into(), vec![a.clone()], false).unwrap();
    let job = wait(&mut s, started);
    assert!(job.state == "failed" && !job.error.is_empty(), "the job ends failed, saying why: {}", job.state);
    assert!(std::fs::read_to_string(item_path(&mut s, &a).join("performance.json")).unwrap() == before && status(&job, &a).starts_with("refused"), "the item is as it was: {}", status(&job, &a));
    std::fs::remove_file(home.path.join("Moves")).unwrap();
    let planned = s.plan_version_move(v1(), "2".into(), all());
    assert!(planned.is_ok(), "a later job can start: {:?}", planned.as_ref().err());
    wait(&mut s, planned.unwrap());
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The move (or undo) of the one kept move, in `at` in a process of its own, ended at step `crash` of its journal (0: never) or held there
/// `pause` (OSCAIRN_MOVE_PAUSE_AT); the child, not yet waited for.
fn real_child(at: &Path, stage: &str, crash: u32, pause: u32) -> std::process::Child {
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "crash_child_of_a_real_move"]).env("OSCAIRN_DATA_HOME", at).env("OSCAIRN_TEST_CRASH_STAGE", stage);
    child.env("OSCAIRN_MOVE_CRASH_AT", crash.to_string()).env("OSCAIRN_MOVE_PAUSE_AT", pause.to_string());
    child.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap()
}

/// Nothing by itself: real_child runs it.
#[test]
fn crash_child_of_a_real_move() {
    let Ok(stage) = std::env::var("OSCAIRN_TEST_CRASH_STAGE") else { return };
    let mut s = Session::new(48_000.0, 128).unwrap();
    s.set_version_worker(std::env::var("OSCAIRN_VERSIONS_WORKER").unwrap());
    if stage == "undo" {
        let id = s.version_moves()[0].move_id.clone();
        s.undo_version_move(&id).unwrap();
        return;
    }
    let items: Vec<String> = s.library_query(&LibraryQuery::default()).unwrap().items.into_iter().map(|i| i.item.id).collect();
    let job = s.move_versions(v1(), "2".into(), items, false).unwrap();
    wait(&mut s, job);
}

/// After a crash: every item in the library, at one version or the other, opening without a stand-in; each at version 2 named by the kept
/// move, its old folder there; no copy or journal left half done.
fn recovered(at: &Path, items: &[String], what: &str) {
    std::env::set_var("OSCAIRN_DATA_HOME", at);
    let mut s = Session::new(48_000.0, 128).unwrap();
    let moves = s.version_moves();
    for e in std::fs::read_dir(at.join("Moves")).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(e.path()).unwrap().flatten() {
            assert!(!f.file_name().to_string_lossy().ends_with(".new"), "{what}: a copy left beside the journal: {:?}", f.file_name());
        }
    }
    for item in items {
        let v = version_of(&mut s, item);
        assert!(v == "1" || v == "2", "{what}: {item} is in the library at a version ({v})");
        if v == "2" {
            assert!(!moves.is_empty() && moves[0].items.contains(item) && at.join("Moves").join(&moves[0].move_id).join(item).is_dir(), "{what}: {item} moved and kept for undo");
        }
        s.load_performance_from_library(item, false).unwrap();
        assert!(s.session_status().failures.is_empty(), "{what}: {item} opens");
    }
    if let Some(m) = moves.first() {
        let journal = std::fs::read_to_string(at.join("Moves").join(&m.move_id).join("move.json")).unwrap();
        assert!(journal.contains(r#""state":"done""#) && m.undoable, "{what}: the kept move is settled");
    }
}

#[test]
fn a_crash_at_each_step_of_a_move_of_two_items_and_its_undo_loses_neither() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("review-crash") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let items = vec![save_synth(&mut s, "Alpha"), save_synth(&mut s, "Beta")];
    drop(s);
    let base = home.path.clone();
    let fresh = |name: &str, from: &Path| {
        let to = std::env::temp_dir().join(format!("oscairn-review-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&to);
        copy_tree(from, &to);
        to
    };
    let code = |mut child: std::process::Child| child.wait().unwrap().code();
    for step in 1..=10 {
        let at = fresh(&format!("move-{step}"), &base);
        assert_eq!(code(real_child(&at, "move", step, 0)), Some(if step <= 9 { 86 } else { 0 }), "the move's child ends at step {step}");
        recovered(&at, &items, &format!("move, crash at step {step}"));
        let _ = std::fs::remove_dir_all(at);
    }
    let moved = fresh("moved", &base);
    assert_eq!(code(real_child(&moved, "move", 0, 0)), Some(0), "a whole move");
    for step in 1..=6 {
        let at = fresh(&format!("undo-{step}"), &moved);
        assert_eq!(code(real_child(&at, "undo", step, 0)), Some(if step <= 5 { 86 } else { 0 }), "the undo's child ends at step {step}");
        recovered(&at, &items, &format!("undo, crash at step {step}"));
        let _ = std::fs::remove_dir_all(at);
    }

    // A second process starts while the first is mid-move (held 4 s after its first item went aside): it leaves the move alone,
    // and the move completes with every item moved and kept.
    let at = fresh("two-processes", &base);
    let child = real_child(&at, "move", 0, 5);
    let swapping = || {
        std::fs::read_dir(at.join("Moves")).into_iter().flatten().flatten().any(|m| std::fs::read_to_string(m.path().join("move.json")).is_ok_and(|j| j.contains(r#""state":"swapping""#)))
    };
    for _ in 0..600 {
        if swapping() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(swapping(), "the first process is mid-move");
    std::thread::sleep(Duration::from_millis(300)); // past its first rename, into the pause
    std::env::set_var("OSCAIRN_DATA_HOME", &at);
    drop(Session::new(48_000.0, 128).unwrap()); // starts, and must not settle the live move
    assert_eq!(code(child), Some(0), "the first process completes its move");
    let mut s = Session::new(48_000.0, 128).unwrap();
    let moves = s.version_moves();
    assert!(moves.len() == 1 && moves[0].items.len() == 2, "the move is kept whole");
    for item in &items {
        assert!(version_of(&mut s, item) == "2" && at.join("Moves").join(&moves[0].move_id).join(item).is_dir(), "{item} moved and kept, though another process started meanwhile");
    }
    drop(s);

    // Forget refuses an undo cut short; a journal without its state is unreadable, not "done with nothing".
    let at = fresh("forget", &moved);
    std::env::set_var("OSCAIRN_DATA_HOME", &at);
    let mut s = Session::new(48_000.0, 128).unwrap();
    let move_id = s.version_moves()[0].move_id.clone();
    let journal = at.join("Moves").join(&move_id).join("move.json");
    let bytes = std::fs::read_to_string(&journal).unwrap();
    assert!(bytes.contains(r#""undoing":[]"#) && bytes.contains(r#""state":"done","#), "the journal as written: {bytes}");
    std::fs::write(&journal, bytes.replacen(r#""undoing":[]"#, &format!(r#""undoing":["{}"]"#, items[0]), 1)).unwrap();
    let why = format!("{:?}", s.forget_version_move(&move_id).unwrap_err());
    assert!(why.contains("not settled") && at.join("Moves").join(&move_id).join(&items[0]).is_dir(), "forget refuses an undo cut short, keeping the folders: {why}");
    std::fs::write(&journal, bytes.replacen(r#""state":"done","#, "", 1)).unwrap();
    assert!(s.version_moves().is_empty() && s.forget_version_move(&move_id).is_err() && at.join("Moves").join(&move_id).join(&items[0]).is_dir(), "a journal without its state is not read as done");
    std::fs::write(&journal, &bytes).unwrap();
    // A move's folder with only copies (cut short before its journal, by an older build) goes at a start; one holding more stays.
    std::fs::create_dir_all(at.join("Moves/2026-11-28-copies/x.new/nodes")).unwrap();
    std::fs::create_dir_all(at.join("Moves/2026-11-28-other/x.new")).unwrap();
    std::fs::create_dir_all(at.join("Moves/2026-11-28-other/someone-else")).unwrap();
    drop(Session::new(48_000.0, 128).unwrap());
    let cleaned = !at.join("Moves/2026-11-28-copies").exists() && at.join("Moves/2026-11-28-other/someone-else").is_dir();
    for name in ["moved", "two-processes", "forget"] {
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("oscairn-review-{name}-{}", std::process::id())));
    }
    assert!(cleaned, "a folder of copies only is cleaned, one with anything else kept");
}

// ---- Moving library items to a newer version, on the real fixtures (core/control/tests/version_moves.cpp) ----

/// The text of a version error, as a caller reads it.
fn why(e: oscairn_control::session::VersionError) -> String {
    use oscairn_control::session::VersionError::{Busy, Failed, Invalid};
    match e {
        Invalid(m) | Busy(m) | Failed(m) => m,
    }
}

/// A part playing version 1 at gain .8, saved as a Sound and a Performance: their IDs (Performance, Sound).
fn save_pair(s: &mut Session, name: &str) -> (String, String) {
    let build = PathBuf::from(std::env::var_os("OSCAIRN_DATA_HOME").unwrap()).join("Plugins/clap").join(plugin_folder_name(SYNTH, "1")).join(platform()).join("Synth.clap");
    let mut t = Session::new(48_000.0, 128).unwrap();
    let node = t.add("synth", build.to_str().unwrap(), SYNTH).unwrap();
    let part = t.add_part(name, PartInput::default(), None).unwrap();
    t.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    t.commit().unwrap();
    t.set_parameter(node, 7, 0.8).unwrap();
    t.service().unwrap();
    let sound = t.save_part_as_sound(part, &format!("{name} Sound"), true).unwrap().id;
    let performance = t.save_performance_to_library(name, true).unwrap();
    drop(t);
    s.library_rescan().unwrap();
    (performance, sound)
}

/// Every file in a folder by its path, with its bytes.
fn tree(folder: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, at: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(path.strip_prefix(root).unwrap().to_string_lossy().into_owned(), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(folder, folder, &mut out);
    out
}

fn node_version(s: &Session, node: u32) -> String {
    s.graph().node(node).map_or(String::new(), |n| n.host.descriptor(|d| d.version.to_string_lossy().into_owned()))
}

fn data(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("OSCAIRN_DATA_HOME").unwrap()).join(name)
}

fn stored_build(version: &str) -> PathBuf {
    data("Plugins").join("clap").join(plugin_folder_name(SYNTH, version)).join(platform()).join("Synth.clap")
}

fn text(s: &mut Session, item: &str) -> String {
    std::fs::read_to_string(item_path(s, item).join("performance.json")).unwrap()
}

#[test]
fn a_move_writes_the_version_keeps_the_item_and_undo_puts_it_back() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("moves-main") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let (a, b, spare) = (save_pair(&mut s, "Alpha"), save_pair(&mut s, "Beta"), save_pair(&mut s, "Spare"));
    let before = tree(&item_path(&mut s, &a.0));
    // The plan: every item using version 1, the claim, nothing changed.
    let job = s.plan_version_move(v1(), "2".into(), all()).unwrap();
    let plan = wait(&mut s, job);
    assert!(plan.state == "done" && plan.items.len() == 6 && status(&plan, &a.0) == "movable" && status(&plan, &a.1) == "movable", "{} items", plan.items.len());
    assert_eq!(plan.items.iter().find(|i| i.id == a.0).unwrap().nodes, 1);
    assert!(plan.claim.as_ref().is_some_and(|c| c.opens_state_from == "1") && plan.move_id.is_empty(), "with the publisher's claim");
    assert!(tree(&item_path(&mut s, &a.0)) == before && !data("Moves").exists(), "the plan changes nothing");
    // The move.
    let job = s.move_versions(v1(), "2".into(), vec![a.0.clone(), a.1.clone()], false).unwrap();
    let moved = wait(&mut s, job);
    assert!(moved.state == "done" && status(&moved, &a.0) == "moved" && status(&moved, &a.1) == "moved" && !moved.move_id.is_empty(), "{}, {}", status(&moved, &a.0), status(&moved, &a.1));
    let doc = text(&mut s, &a.0);
    let digest = bundle_digest(&stored_build("2")).unwrap();
    assert!(doc.contains(&format!(r#""version":"2","pathHint":"{}""#, stored_build("2").to_string_lossy().replace('\\', "\\\\"))), "the node names version 2 and its build here: {doc}");
    assert!(
        doc.contains(&format!(r#""id":"{SYNTH}","version":"2","platform":"{}","sha256":"{digest}""#, platform())) && !doc.contains(&format!(r#""id":"{SYNTH}","version":"1","platform""#)),
        "the lock holds version 2's build by its digest, version 1's no more: {doc}"
    );
    assert!(tree(&data("Moves").join(&moved.move_id).join(&a.0)) == before, "the item as it was is kept for undo, byte for byte");
    let moves = s.version_moves();
    assert!(moves.len() == 1 && moves[0].move_id == moved.move_id && moves[0].to == "2" && moves[0].items.len() == 2 && moves[0].undoable, "the move is kept");
    s.load_performance_from_library(&a.0, false).unwrap();
    let node = *s.graph().nodes().map(|(id, _)| id).collect::<Vec<_>>().first().unwrap();
    assert!(s.session_status().failures.is_empty() && node_version(&s, node) == "2" && (s.parameter(node, 7).unwrap() - 0.8).abs() < 1e-9, "the item opens with version 2, its setting kept");
    // The open Performance's own item is not moved: saving it would write the old versions over the move.
    let job = s.move_versions(v1(), "2".into(), vec![a.0.clone()], false).unwrap();
    let open = wait(&mut s, job);
    assert!(status(&open, &a.0).contains("is the open Performance") && open.move_id.is_empty(), "the open Performance's item is refused: {}", status(&open, &a.0));
    s.load_performance_from_library(&spare.0, false).unwrap();
    // Undo puts it back exactly; then one saved since the move is left.
    let undone = s.undo_version_move(&moved.move_id).unwrap();
    assert!(undone.len() == 2 && undone.iter().all(|u| !u.saved_since) && tree(&item_path(&mut s, &a.0)) == before && s.version_moves().is_empty(), "undo restores the items exactly");
    let job = s.move_versions(v1(), "2".into(), vec![a.0.clone(), b.0.clone()], false).unwrap();
    let moved = wait(&mut s, job);
    s.load_performance_from_library(&a.0, false).unwrap();
    s.save_performance_to_library("Alpha", false).unwrap();
    s.load_performance_from_library(&spare.0, false).unwrap();
    let partly = s.undo_version_move(&moved.move_id).unwrap();
    assert!(partly.len() == 2 && partly.iter().filter(|u| u.id == a.0 && u.saved_since).count() == 1, "undo leaves an item saved since the move: {partly:?}");
    assert!(text(&mut s, &a.0).contains(r#""version":"2","pathHint""#) && text(&mut s, &b.0).contains(r#""version":"1","pathHint""#), "and puts back the other");
    let kept = s.version_moves();
    assert!(kept.len() == 1 && !kept[0].undoable, "what is left of the move is listed, not undoable");
    s.forget_version_move(&moved.move_id).unwrap();
    assert!(s.version_moves().is_empty(), "and forgotten");
    // A state version 2 refuses (once): that item is refused, the rest moves.
    let refuse = home.path.join("refuse");
    std::fs::write(&refuse, "1").unwrap();
    set_fixture_env(c"OSCAIRN_PLUGIN_WRITES", "OSCAIRN_PLUGIN_WRITES", home.path.to_str()); // the fixture counts the file down
    set_fixture_env(c"KICK_FIXTURE_REFUSE_STATE", "KICK_FIXTURE_REFUSE_STATE", Some(refuse.to_str().unwrap()));
    let c = save_pair(&mut s, "Gamma");
    let job = s.move_versions(v1(), "2".into(), vec![b.0.clone(), c.0.clone()], false).unwrap();
    let some = wait(&mut s, job);
    set_fixture_env(c"KICK_FIXTURE_REFUSE_STATE", "KICK_FIXTURE_REFUSE_STATE", None);
    let (first, second) = if b.0 < c.0 { (&b.0, &c.0) } else { (&c.0, &b.0) };
    assert!(status(&some, first).starts_with("refused") && status(&some, first).contains("does not open in 2") && status(&some, second) == "moved", "{}, {}", status(&some, first), status(&some, second));
    assert!(text(&mut s, first).contains(r#""version":"1","pathHint""#), "the refused item is untouched");
    // A locked library's item: listed, never moved.
    let archive = home.path.join("Locked.olib");
    s.export_library_item(&b.1, archive.to_str().unwrap(), false, &Default::default()).unwrap();
    s.delete_library_item(&b.1).unwrap();
    s.install_archive(archive.to_str().unwrap(), true, &[], true, None).unwrap();
    let scope = oscairn_control::session::VersionScope { items: vec![b.1.clone()], ..Default::default() };
    let job = s.plan_version_move(v1(), "2".into(), scope).unwrap();
    let locked = wait(&mut s, job);
    assert!(status(&locked, &b.1) == "locked" && locked.items.iter().find(|i| i.id == b.1).unwrap().locked, "a locked library's item is listed as locked: {}", status(&locked, &b.1));
    assert!(why(s.move_versions(v1(), "1".into(), vec![b.0.clone()], false).unwrap_err()).contains("only a newer version"), "a move to the same or an older version is refused");
    // Not during a show.
    std::env::set_var("OSCAIRN_RELIABILITY", "instrument");
    s.set_playing(true);
    let refused = s.move_versions(v1(), "2".into(), vec![b.0.clone()], false).map_err(why);
    s.set_playing(false);
    std::env::remove_var("OSCAIRN_RELIABILITY");
    assert_eq!(refused.unwrap_err(), "Stop the transport to move sounds", "at instrument, refused while the transport runs");
}

/// An item holding a link is refused, by the plan already, and what the link leads to is not copied into the item.
#[cfg(unix)]
#[test]
fn an_item_with_a_link_in_it_is_not_moved() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("moves-link") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let (a, _spare) = (save_pair(&mut s, "Alpha"), save_pair(&mut s, "Spare"));
    let secret = home.path.join("secret");
    std::fs::write(&secret, "not the item's").unwrap();
    let link = item_path(&mut s, &a.0).join("nodes/extra");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    let job = s.plan_version_move(v1(), "2".into(), all()).unwrap();
    let plan = wait(&mut s, job);
    let job = s.move_versions(v1(), "2".into(), vec![a.0.clone(), a.1.clone()], false).unwrap();
    let moved = wait(&mut s, job);
    for (job, other) in [(&plan, "movable"), (&moved, "moved")] {
        let said = status(job, &a.0);
        assert!(said.starts_with("refused") && said.contains("extra is a link") && status(job, &a.1) == other, "{said}, {}", status(job, &a.1));
    }
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink() && text(&mut s, &a.0).contains(r#""version":"1","pathHint""#), "the item is as it was");
}

#[test]
fn a_parameter_version_2_reads_differently_is_listed_and_its_state_written() {
    let Some((home, mut s, [_, _, sign, _])) = two_builds("moves-changed") else { return };
    let Some(changed) = std::env::var_os("OSCAIRN_TEST_FIXTURE_V2").map(|p| Path::new(&p).with_file_name("kick-clap-fixture-v2_changed.clap")).filter(|p| p.exists()) else { return eprintln!("v2_changed not beside the v2 fixture: skipped") };
    install_synth(&mut s, &home, [&sign, changed.to_str().unwrap()], "author.key", "2", true, true);
    let a = save_pair(&mut s, "Alpha");
    let scope = oscairn_control::session::VersionScope { items: vec![a.0.clone()], ..Default::default() };
    let job = s.plan_version_move(v1(), "2".into(), scope).unwrap();
    let plan = wait(&mut s, job);
    let item = plan.items.iter().find(|i| i.id == a.0).unwrap();
    assert!(item.status == "changed" && !item.changes.is_empty(), "the plan lists the parameter version 2 reads differently: {}", status(&plan, &a.0));
    let c = &item.changes[0];
    assert!(c.param == 7 && c.name == "Gain" && (c.before.unwrap() - 0.8).abs() < 1e-9 && (c.after.unwrap() - 0.4).abs() < 1e-9, "{c:?}");
    let state = |s: &mut Session| -> Vec<u8> { tree(&item_path(s, &a.0).join("nodes")).into_iter().filter(|(p, _)| p.ends_with("state.clap")).flat_map(|(_, b)| b).collect() };
    let old = state(&mut s);
    let job = s.move_versions(v1(), "2".into(), vec![a.0.clone()], false).unwrap();
    let moved = wait(&mut s, job);
    let now = state(&mut s);
    let gain = f64::from_ne_bytes(now.get(..8).unwrap().try_into().unwrap());
    assert!(status(&moved, &a.0) == "moved" && now != old && (gain - 0.4).abs() < 1e-9, "the state is saved again as version 2 writes it: {}, gain {gain}", status(&moved, &a.0));
}

#[test]
fn another_ports_refuse_an_item_and_no_claim_moves_one_item_at_a_time() {
    let Some((home, mut s, [_, _, sign, _])) = two_builds("moves-ports") else { return };
    let Some(ports) = std::env::var_os("OSCAIRN_TEST_FIXTURE_V2").map(|p| Path::new(&p).with_file_name("kick-clap-fixture-v2_ports.clap")).filter(|p| p.exists()) else { return eprintln!("v2_ports not beside the v2 fixture: skipped") };
    // Version 2 with other ports, without the claim: refused, naming the ports.
    install_synth(&mut s, &home, [&sign, ports.to_str().unwrap()], "author.key", "2", false, false);
    let a = save_pair(&mut s, "Alpha");
    let job = s.move_versions(v1(), "2".into(), vec![a.0.clone()], true).unwrap();
    let moved = wait(&mut s, job);
    assert!(status(&moved, &a.0).contains("ports are not the same"), "other ports refuse the item: {}", status(&moved, &a.0));
    // Version 2 without the claim: one item at a time, and only when asked.
    drop((s, home)); // one data folder at a time
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("moves-noclaim") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", false, false);
    let (a, b) = (save_pair(&mut s, "Alpha").0, save_pair(&mut s, "Beta").0);
    let job = s.plan_version_move(v1(), "2".into(), all()).unwrap();
    let plan = wait(&mut s, job);
    assert!(plan.claim.is_none() && status(&plan, &a) == "noClaim", "the plan says there is no claim: {}", status(&plan, &a));
    assert!(why(s.move_versions(v1(), "2".into(), vec![a.clone(), b], true).unwrap_err()).contains("does not say it opens"), "more than one item is refused");
    assert!(why(s.move_versions(v1(), "2".into(), vec![a.clone()], false).unwrap_err()).contains("does not say it opens"), "one item needs withoutClaim");
    let job = s.move_versions(v1(), "2".into(), vec![a.clone()], true).unwrap();
    assert_eq!(status(&wait(&mut s, job), &a), "moved", "one item moves with withoutClaim");
}

#[test]
fn the_open_performance_moves_all_or_none_and_edit_undo_puts_version_1_back() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("moves-open") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let build = stored_build("1");
    let (n1, n2) = (s.add("one", build.to_str().unwrap(), SYNTH).unwrap(), s.add("two", build.to_str().unwrap(), SYNTH).unwrap());
    let (p1, p2) = (s.add_part("One", PartInput::default(), None).unwrap(), s.add_part("Two", PartInput::default(), None).unwrap());
    s.insert_into_part(p1, 0, n1, ChainPlace::default()).unwrap();
    s.insert_into_part(p2, 0, n2, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    s.set_parameter(n1, 7, 0.8).unwrap();
    s.set_parameter(n2, 7, 0.3).unwrap();
    s.service().unwrap();
    let gain = |s: &Session, n| s.parameter(n, 7).unwrap();
    assert!(s.session_status().mixed_versions.is_empty(), "one version: no mix");
    // All or none: the second node refusing its state as it is replaced (the 6th state load: two checks a node, then the
    // replacements) puts the first back too, and leaves no step of its own.
    let nth = home.path.join("refuse-nth");
    std::fs::write(&nth, "6").unwrap();
    set_fixture_env(c"OSCAIRN_PLUGIN_WRITES", "OSCAIRN_PLUGIN_WRITES", home.path.to_str()); // the fixture counts the file down
    set_fixture_env(c"KICK_FIXTURE_REFUSE_NTH", "KICK_FIXTURE_REFUSE_NTH", Some(nth.to_str().unwrap()));
    let history = s.history();
    let refused = s.use_version(v1(), "2".into(), vec![], false);
    set_fixture_env(c"KICK_FIXTURE_REFUSE_NTH", "KICK_FIXTURE_REFUSE_NTH", None);
    s.service().unwrap();
    let left = std::fs::read_to_string(&nth).unwrap_or_default();
    assert!(
        refused.is_err() && node_version(&s, n1) == "1" && node_version(&s, n2) == "1" && (gain(&s, n1) - 0.8).abs() < 1e-9 && (gain(&s, n2) - 0.3).abs() < 1e-9 && s.history() == history,
        "a replacement failing puts back every node as it was, with no step: {:?}; {}{}; left {left}",
        refused.as_ref().err(),
        node_version(&s, n1),
        node_version(&s, n2)
    );
    let used = s.use_version(v1(), "2".into(), vec![n1], false).unwrap();
    s.service().unwrap();
    let mixed = s.session_status().mixed_versions;
    assert!(node_version(&s, n1) == "2" && node_version(&s, n2) == "1" && used.changes.is_empty(), "one node moved: {} {}", node_version(&s, n1), node_version(&s, n2));
    assert!(mixed.len() == 1 && mixed[0].id == SYNTH && mixed[0].versions == ["1", "2"], "two versions loaded, said in mixedVersions: {mixed:?}");
    assert!((gain(&s, n1) - 0.8).abs() < 1e-9 && s.session_status().failures.is_empty(), "its setting kept");
    s.use_version(v1(), "2".into(), vec![], false).unwrap();
    s.service().unwrap();
    assert!(node_version(&s, n2) == "2" && s.session_status().mixed_versions.is_empty() && (gain(&s, n2) - 0.3).abs() < 1e-9, "all moved: one version, settings kept");
    assert!(s.undo().unwrap() && node_version(&s, n2) == "1" && node_version(&s, n1) == "2", "edit.undo puts version 1 back");
    s.service().unwrap();
    assert!((gain(&s, n2) - 0.3).abs() < 1e-9, "with its state");
    assert!(why(s.use_version(v1(), "2".into(), vec![n1], false).unwrap_err()).contains("does not play"), "a node at another version is refused");
}

#[test]
fn the_open_performance_without_the_claim_moves_only_when_asked_and_not_to_other_ports() {
    let Some((home, mut s, [_, _, sign, _])) = two_builds("moves-open-ports") else { return };
    let Some(ports) = std::env::var_os("OSCAIRN_TEST_FIXTURE_V2").map(|p| Path::new(&p).with_file_name("kick-clap-fixture-v2_ports.clap")).filter(|p| p.exists()) else { return eprintln!("v2_ports not beside the v2 fixture: skipped") };
    install_synth(&mut s, &home, [&sign, ports.to_str().unwrap()], "author.key", "2", false, false);
    let n = s.add("one", stored_build("1").to_str().unwrap(), SYNTH).unwrap();
    let p = s.add_part("One", PartInput::default(), None).unwrap();
    s.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    assert!(why(s.use_version(v1(), "2".into(), vec![], false).unwrap_err()).contains("does not say it opens"), "without the claim, refused");
    assert!(why(s.use_version(v1(), "2".into(), vec![], true).unwrap_err()).contains("ports are not the same") && node_version(&s, n) == "1", "other ports: refused, nothing changed");
}

#[test]
fn what_keeps_a_version_and_what_removal_leaves() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("moves-keep") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let kinds = |s: &mut Session, version: &str| -> String {
        s.installed_plugins().unwrap().into_iter().filter(|p| p.id == SYNTH && p.version == version).flat_map(|p| p.kept_by).map(|b| format!("{} ", b.kind)).collect()
    };
    let listed = s.installed_plugins().unwrap();
    let one = listed.iter().find(|p| p.version == "1").unwrap();
    assert!(listed.iter().find(|p| p.version == "2").unwrap().newest && !one.newest && one.kept_by.is_empty(), "the newest version is marked; nothing keeps version 1");
    let preview = s.remove_unused_plugins(&[]).unwrap();
    assert!(preview.len() == 1 && preview[0].version == "1" && preview[0].bytes > 0 && !preview[0].removed && stored_build("1").exists(), "the preview offers version 1 alone, the newest never, and removes nothing");
    s.keep_plugin(&v1(), true).unwrap();
    assert!(kinds(&mut s, "1") == "kept " && s.remove_unused_plugins(&[]).unwrap().is_empty(), "a version marked to keep is kept");
    s.keep_plugin(&v1(), false).unwrap();
    let a = save_pair(&mut s, "Alpha");
    assert_eq!(kinds(&mut s, "1"), "item item ", "items using it keep it");
    {
        let mut t = Session::new(48_000.0, 128).unwrap();
        let n = t.add("synth", stored_build("1").to_str().unwrap(), SYNTH).unwrap();
        let p = t.add_part("Outside", PartInput::default(), None).unwrap();
        t.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
        t.commit().unwrap();
        t.save_performance(home.path.join("outside").to_str().unwrap()).unwrap();
        let open = t.installed_plugins().unwrap();
        assert!(open.iter().any(|p| p.version == "1" && p.kept_by.iter().any(|k| k.kind == "open" && k.name == "the open Performance")), "the open Performance keeps it");
    }
    assert_eq!(kinds(&mut s, "1"), "item item outside ", "a Performance saved outside the library keeps it");
    std::fs::remove_dir_all(home.path.join("outside")).unwrap();
    let job = s.move_versions(v1(), "2".into(), vec![a.0.clone(), a.1.clone()], false).unwrap();
    let moved = wait(&mut s, job);
    assert_eq!(kinds(&mut s, "1"), "move ", "a kept move keeps the version it left");
    s.forget_version_move(&moved.move_id).unwrap();
    let preview = s.remove_unused_plugins(&[]).unwrap();
    assert!(preview.len() == 1 && preview[0].version == "1", "unused again");
    // A source that cannot be read keeps every version, never counts as unused: an item's document, a saved Performance's
    // folder on a drive that is away, a kept move's journal.
    let spare = save_pair(&mut s, "Spare");
    let doc = item_path(&mut s, &spare.0).join("performance.json");
    let bytes = std::fs::read(&doc).unwrap();
    std::fs::write(&doc, "{ not json").unwrap();
    assert!(kinds(&mut s, "1").contains("unreadable") && s.remove_unused_plugins(&[]).unwrap().is_empty(), "an unreadable item document keeps it: {}", kinds(&mut s, "1"));
    // A document that parses but whose nodes are not what the format says (here: none listed) keeps it too.
    std::fs::write(&doc, String::from_utf8(bytes.clone()).unwrap().replacen(r#""nodes":"#, r#""nodez":"#, 1)).unwrap();
    assert!(kinds(&mut s, "1").contains("unreadable"), "a document whose nodes cannot be read keeps it: {}", kinds(&mut s, "1"));
    std::fs::write(&doc, bytes).unwrap();
    s.delete_library_item(&spare.0).unwrap();
    s.delete_library_item(&spare.1).unwrap();
    // A library folder the user added, on a drive that is away, keeps it.
    let usb = home.path.join("usb");
    std::fs::create_dir_all(usb.join("sounds")).unwrap();
    let sounds = std::fs::canonicalize(usb.join("sounds")).unwrap(); // the library holds a folder by its real path
    s.add_library_folder(sounds.to_str().unwrap()).unwrap();
    let listed = s.library_folders().unwrap().pop().unwrap(); // as the library writes it: plain on Windows
    std::fs::rename(&usb, home.path.join("usb-unplugged")).unwrap();
    assert!(kinds(&mut s, "1").contains("unreadable"), "a library folder on a drive that is away keeps it: {}", kinds(&mut s, "1"));
    std::fs::rename(home.path.join("usb-unplugged"), &usb).unwrap();
    s.remove_library_folder(&listed).unwrap();
    {
        let mut t = Session::new(48_000.0, 128).unwrap();
        let n = t.add("synth", stored_build("2").to_str().unwrap(), SYNTH).unwrap();
        let p = t.add_part("Away", PartInput::default(), None).unwrap();
        t.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
        t.commit().unwrap();
        t.save_performance(home.path.join("drive/away").to_str().unwrap()).unwrap();
    }
    std::fs::rename(home.path.join("drive"), home.path.join("drive-unplugged")).unwrap();
    assert!(kinds(&mut s, "1").contains("unreadable"), "a saved Performance on a drive that is away keeps it: {}", kinds(&mut s, "1"));
    std::fs::rename(home.path.join("drive-unplugged"), home.path.join("drive")).unwrap();
    std::fs::create_dir_all(data("Moves/2026-11-28-broken")).unwrap();
    std::fs::write(data("Moves/2026-11-28-broken/move.json"), "{ not json").unwrap();
    assert!(kinds(&mut s, "1").contains("unreadable"), "an unreadable kept move keeps it: {}", kinds(&mut s, "1"));
    std::fs::remove_dir_all(data("Moves/2026-11-28-broken")).unwrap();
    // While a version job runs (a state load held 6 s), nothing is removed.
    let slow = home.path.join("slow-once");
    std::fs::write(&slow, "x").unwrap();
    set_fixture_env(c"OSCAIRN_PLUGIN_WRITES", "OSCAIRN_PLUGIN_WRITES", slow.parent().and_then(Path::to_str)); // the fixture removes the file
    set_fixture_env(c"KICK_FIXTURE_SLOW_LOAD_ONCE", "KICK_FIXTURE_SLOW_LOAD_ONCE", Some(slow.to_str().unwrap()));
    let busy = save_pair(&mut s, "Busy");
    let scope = oscairn_control::session::VersionScope { items: vec![busy.0.clone()], ..Default::default() };
    let job = s.plan_version_move(v1(), "2".into(), scope).unwrap();
    let refused = s.remove_unused_plugins(&[v1()]).unwrap_err();
    assert!(refused.contains("version job is running"), "removal is refused while a version job runs: {refused}");
    wait(&mut s, job);
    set_fixture_env(c"KICK_FIXTURE_SLOW_LOAD_ONCE", "KICK_FIXTURE_SLOW_LOAD_ONCE", None);
    s.delete_library_item(&busy.0).unwrap();
    s.delete_library_item(&busy.1).unwrap();
    let b = save_pair(&mut s, "Beta"); // used between the preview and the removal
    let done = s.remove_unused_plugins(&[v1()]).unwrap();
    assert!(done.len() == 1 && !done[0].removed && !done[0].kept_by.is_empty() && done[0].kept_by[0].kind == "item" && stored_build("1").exists(), "a version used since the preview is kept, saying why");
    s.delete_library_item(&b.0).unwrap();
    s.delete_library_item(&b.1).unwrap();
    let done = s.remove_unused_plugins(&[v1(), PluginVersion { format: "clap".into(), id: SYNTH.into(), version: "2".into() }]).unwrap();
    assert!(
        done.len() == 2 && done[0].removed && !stored_build("1").exists() && !done[1].removed && done[1].kept_by.last().is_some_and(|k| k.kind == "newest") && stored_build("2").exists(),
        "removed only when asked and unused; the newest stays: {done:?}"
    );
}

#[test]
fn the_undo_history_and_an_auditions_set_aside_performance_keep_their_versions() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("moves-history") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let has = |s: &mut Session, version: &str, kind: &str| s.installed_plugins().unwrap().iter().any(|p| p.id == SYNTH && p.version == version && p.kept_by.iter().any(|k| k.kind == kind));
    let tried = {
        let mut t = Session::new(48_000.0, 128).unwrap(); // a library Performance playing version 2 alone
        let n = t.add("synth", stored_build("2").to_str().unwrap(), SYNTH).unwrap();
        let p = t.add_part("Tried", PartInput::default(), None).unwrap();
        t.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
        t.commit().unwrap();
        t.save_performance_to_library("Tried", true).unwrap()
    };
    s.library_rescan().unwrap();
    let n = s.add("synth", stored_build("1").to_str().unwrap(), SYNTH).unwrap();
    let p = s.add_part("Open", PartInput::default(), None).unwrap();
    s.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    s.use_version(v1(), "2".into(), vec![], false).unwrap();
    s.service().unwrap();
    assert!(!has(&mut s, "1", "open") && has(&mut s, "1", "undo"), "after parts.useVersion the undo history keeps version 1");
    assert!(s.remove_unused_plugins(&[]).unwrap().is_empty(), "so it is not offered for removal");
    assert!(s.undo().unwrap() && has(&mut s, "1", "open"), "edit.undo plays it again");
    s.service().unwrap();
    s.audition_start(&tried, 0, &[]).unwrap();
    assert!(!has(&mut s, "1", "open") && has(&mut s, "1", "audition"), "auditioning a Performance on version 2: the set-aside one keeps version 1");
    assert!(s.remove_unused_plugins(&[]).unwrap().is_empty(), "nothing offered for removal while it is set aside");
    s.audition_stop(false).unwrap();
    assert!(has(&mut s, "1", "open"), "audition.stop plays it again");
}

#[test]
fn comparing_versions_by_audition_keeping_b_is_the_move_and_the_budget_refuses() {
    use oscairn_control::session::{Budget, Compared};
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("moves-compare") else { return };
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let a = save_pair(&mut s, "Alpha");
    let p = s.add_part("One", PartInput::default(), None).unwrap();
    s.commit().unwrap();
    s.load_sound(p, &a.1).unwrap();
    s.service().unwrap();
    let chain = |s: &Session| s.parts().iter().find(|q| q.id == p).unwrap().chain.clone();
    let (own, history) = (chain(&s), s.history());
    let to2 = [Compared { format: "clap".into(), id: SYNTH.into(), from: "1".into(), to: "2".into() }];
    let why = |e: oscairn_control::session::AuditionError| format!("{e:?}");
    assert!(why(s.audition_switch("b").unwrap_err()).contains("no versions"), "switching with nothing compared is refused");
    s.audition_start(&a.1, p, &to2).unwrap();
    s.service().unwrap();
    let b = chain(&s);
    assert!(b.len() == 1 && b != own && node_version(&s, b[0]) == "2" && (s.parameter(b[0], 7).unwrap() - 0.8).abs() < 1e-9 && s.session_status().failures.is_empty(), "side b: the Sound at version 2, its setting kept");
    s.set_parameter(b[0], 7, 0.6).unwrap();
    s.service().unwrap();
    s.audition_switch("a").unwrap();
    s.service().unwrap();
    assert!(chain(&s) == own && node_version(&s, own[0]) == "1" && (s.parameter(own[0], 7).unwrap() - 0.8).abs() < 1e-9, "side a: the part's own plugin at version 1");
    let saves = s.save_performance_to_library("Compared", true);
    assert!(saves.unwrap_err().contains("switch to side b"), "side a is what was set aside: no save writes it as what is compared (#888)");
    s.audition_switch("b").unwrap();
    s.service().unwrap();
    assert!(chain(&s) == b && node_version(&s, b[0]) == "2" && (s.parameter(b[0], 7).unwrap() - 0.6).abs() < 1e-9, "side b again: the same instance, as it was left");
    s.audition_switch("a").unwrap();
    s.audition_stop(true).unwrap();
    s.service().unwrap();
    assert!(chain(&s) == own && s.audition().id.is_empty() && node_version(&s, own[0]) == "1" && s.history() == history, "keeping side a is stopping: the history as it was");
    let other = [Compared { format: "clap".into(), id: SYNTH.into(), from: "3".into(), to: "4".into() }];
    assert!(why(s.audition_start(&a.1, p, &other).unwrap_err()).contains("does not play") && chain(&s) == own && s.audition().id.is_empty(), "a version the item does not play is refused, the part as it was");
    // Keeping side b is the move: as the Sound loaded and moved with parts.useVersion, one step to undo.
    s.audition_start(&a.1, p, &to2).unwrap();
    s.audition_stop(true).unwrap();
    s.service().unwrap();
    let kept = chain(&s);
    let mut t = Session::new(48_000.0, 128).unwrap();
    let tp = t.add_part("One", PartInput::default(), None).unwrap();
    t.commit().unwrap();
    t.load_sound(tp, &a.1).unwrap();
    t.use_version(v1(), "2".into(), vec![], false).unwrap();
    t.service().unwrap();
    let moved = t.parts().iter().find(|x| x.id == tp).unwrap().chain.clone();
    assert!(
        kept.len() == 1 && moved.len() == 1 && node_version(&s, kept[0]) == "2" && node_version(&t, moved[0]) == "2" && (s.parameter(kept[0], 7).unwrap() - t.parameter(moved[0], 7).unwrap()).abs() < 1e-9
            && s.session_status().failures.is_empty(),
        "kept, side b equals the move"
    );
    assert!(s.undo().unwrap() && chain(&s) == own && node_version(&s, own[0]) == "1", "undone in one step, the part's own plugin back");
    // Over the budget: the Sound alone fits, the two together do not.
    let budget = |memory| Budget { cpu: 0.9, memory, ..Budget::default() };
    s.set_budget(budget(1 << 40)).unwrap();
    let path = item_path(&mut s, &a.1).to_string_lossy().into_owned();
    let sound = s.estimate(&path).unwrap().memory;
    let (mut lo, mut hi) = (0u64, 1u64 << 40);
    while hi - lo > (1 << 16) {
        let mid = lo + (hi - lo) / 2;
        s.set_budget(budget(mid)).unwrap();
        if s.estimate(&path).unwrap().fits { hi = mid } else { lo = mid }
    }
    s.set_budget(budget(hi + sound / 2)).unwrap();
    let refused = why(s.audition_start(&a.1, p, &to2).unwrap_err());
    assert!(
        refused.contains(&format!("comparing Alpha Sound with {SYNTH} 1 and 2")) && refused.contains("MiB more than is free") && chain(&s) == own && s.audition().id.is_empty(),
        "over the budget, refused naming both, nothing changed: {refused}"
    );
    s.set_budget(Budget::default()).unwrap();
}

/// A state the new build never loads, and one that takes 1 GiB (the worker limit here is 256 MiB): each refuses its item, the plugin in a
/// worker of its own though no placement policy names one; and a cancel (the session going) ends an item waiting on its worker at once.
#[test]
fn a_version_that_hangs_or_hogs_refuses_its_item_in_a_worker_and_a_cancel_acts_at_once() {
    let Some([_, v2, _, _]) = real() else { return };
    for name in ["hang", "hog"] {
        let Some(build) = Some(Path::new(&v2).with_file_name(format!("kick-clap-fixture-v2_{name}.clap"))).filter(|p| p.exists()) else { return eprintln!("v2_{name} not beside the v2 fixture: skipped") };
        let [fixture, _, sign, worker] = real().unwrap();
        let home = TempHome::new(&format!("moves-isolation-{name}"));
        make_key(&home.path.join("author.key")).unwrap();
        // the process's policy is read once, so it is set here (the folder's lock is held) and put back below
        let before = oscairn_engine_core::placement_policy();
        oscairn_engine_core::set_placement_policy(oscairn_engine_core::PlacementPolicy { memory_limit: 256 << 20, ..before.clone() });
        let mut s = Session::new(48_000.0, 128).unwrap();
        s.set_version_worker(worker.clone());
        install_synth(&mut s, &home, [&sign, &fixture], "author.key", "1", false, false);
        install_synth(&mut s, &home, [&sign, build.to_str().unwrap()], "author.key", "2", true, true);
        let a = save_synth(&mut s, "Alpha");
        let started = Instant::now();
        let scope = oscairn_control::session::VersionScope { items: vec![a.clone()], ..Default::default() };
        let job = s.plan_version_move(v1(), "2".into(), scope.clone()).unwrap();
        let plan = wait(&mut s, job);
        let took = started.elapsed().as_secs_f64();
        assert!(status(&plan, &a).starts_with("refused") && took < 90.0, "{name}: refused in a worker within its limits: {} after {took} s", status(&plan, &a));
        if name == "hang" {
            let begun = Instant::now();
            {
                let mut t = Session::new(48_000.0, 128).unwrap();
                t.set_version_worker(worker);
                t.plan_version_move(v1(), "2".into(), scope).unwrap();
                std::thread::sleep(Duration::from_secs(3));
            }
            let gone = begun.elapsed().as_secs_f64();
            assert!(gone < 15.0, "the session goes at once though an item waits on a hung plugin: {gone} s");
        }
        oscairn_engine_core::set_placement_policy(before);
    }
}

// ---- #893: a sound whose plugin version is not here

const LOUDER: &str = "The filter is a little brighter.";

/// The open Performance's one node: the version its plugin plays at, why it is silent, and its gain.
fn plays(s: &Session) -> (String, String, f64) {
    let (id, node) = s.graph().nodes().max_by_key(|(id, _)| *id).unwrap(); // an earlier one may still ring out
    (node_version(s, id), node.host.failure(), s.parameter(id, 7).unwrap_or(-1.0))
}

/// A Performance with no plugins opened, so that no build is in use.
fn open_nothing(s: &mut Session) {
    let at = data("nothing");
    if !at.exists() {
        Session::new(48_000.0, 128).unwrap().save_performance(at.to_str().unwrap()).unwrap();
    }
    s.load_performance(at.to_str().unwrap(), true).unwrap();
    s.clear_history();
}

fn remove_v1(s: &mut Session) {
    s.remove_plugin("clap", SYNTH, "1", "").unwrap();
    assert!(!stored_build("1").exists());
}

fn missing(s: &mut Session, id: &str) -> bool {
    s.library_query(&LibraryQuery { id: id.into(), ..LibraryQuery::default() }).unwrap().items[0].missing
}

fn list_of<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    match v.member(key) {
        Some(Value::Array(a)) => a,
        other => panic!("{key} is a list: {other:?}"),
    }
}

fn report(s: &mut Session, params: &str) -> Value {
    let reply = call(s, &mut JsonRpc::new(), "plugins.compatibilityReport", params);
    result(&reply).clone()
}

fn upgrade(s: &mut Session, rest: &str) -> Value {
    call(s, &mut JsonRpc::new(), "plugins.upgradeItems", &format!(r#"{{"pluginId":"{SYNTH}","fromVersion":"1","toVersion":"2",{rest}}}"#))
}

/// A fixture beside version 2's, by what it does differently.
fn beside(v2: &str, name: &str) -> Option<String> {
    let at = Path::new(v2).with_file_name(format!("kick-clap-fixture-v2_{name}.clap"));
    at.exists().then(|| at.to_string_lossy().into_owned())
}

/// The item moved into an installed, read-only library `org.example.lib`.
fn into_library(s: &mut Session, id: &str) -> PathBuf {
    let from = item_path(s, id);
    let library = data("Libraries/org.example.lib");
    std::fs::create_dir_all(library.join("Performances")).unwrap();
    std::fs::write(library.join("library.json"), r#"{"id":"org.example.lib","name":"Example Library"}"#).unwrap();
    let to = library.join("Performances").join(from.file_name().unwrap());
    std::fs::rename(from, &to).unwrap();
    s.library_rescan().unwrap();
    to
}

#[test]
fn a_version_not_here_is_played_by_a_newer_one_that_sounds_the_same() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-same") else { return };
    let (lead, sound) = save_pair(&mut s, "Lead");
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let path = item_path(&mut s, &lead);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    assert_eq!(plays(&s).0, "1", "the version it names plays while it is here");
    open_nothing(&mut s);
    remove_v1(&mut s);
    let before = tree(&path);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    let (version, silent, gain) = plays(&s);
    assert!(version == "2" && silent.is_empty() && (gain - 0.8).abs() < 1e-9, "version 2 plays it with its state: {version} {silent} {gain}");
    assert_eq!(tree(&path), before, "opening changes no file");
    assert!(s.session_status().notices.is_empty(), "it sounds the same, so nothing is said: {:?}", s.session_status().notices);
    assert!(!missing(&mut s, &lead), "the library does not list it as missing its plugin");
    let used: Vec<String> = s.installed_plugins().unwrap().into_iter().filter(|p| p.version == "2").flat_map(|p| p.used_by).collect();
    assert!(used.contains(&"Lead".to_owned()), "version 2 counts as used by it: {used:?}");
    // The same for a Sound on a part, and for an import.
    open_nothing(&mut s);
    let part = s.add_part("Part", PartInput::default(), None).unwrap();
    s.commit().unwrap();
    s.load_sound(part, &sound).unwrap();
    assert!(plays(&s).0 == "2" && plays(&s).1.is_empty(), "a Sound: {:?}", plays(&s));
    open_nothing(&mut s);
    s.import_performance(path.to_str().unwrap(), &[], &[]).unwrap();
    assert!(plays(&s).0 == "2" && plays(&s).1.is_empty(), "an import: {:?}", plays(&s));
    // Saved again, it names the version it plays at.
    let again = s.save_performance_to_library("Again", true).unwrap();
    s.library_rescan().unwrap();
    assert_eq!(version_of(&mut s, &again), "2");
    let saved = text(&mut s, &again);
    assert!(!saved.contains("pinned"), "the reader's own mark is never written");
    // What it is estimated to need is what version 2 needs, which plays it (#893, #895).
    let mut cost = |id: &str| {
        let at = item_path(&mut s, id);
        s.estimate(at.to_str().unwrap()).unwrap().plugins
    };
    let (named, played) = (cost(&again), cost(&lead));
    assert!(named.len() == 1 && named[0].memory > 0, "{named:?}");
    assert_eq!(played, named);
}

#[test]
fn a_version_that_may_sound_different_waits_for_the_user() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-changed") else { return };
    let lead = save_synth(&mut s, "Lead");
    install_synth_saying(&mut s, &home, [&sign, &v2], "author.key", "2", true, true, LOUDER);
    remove_v1(&mut s);
    let path = item_path(&mut s, &lead);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    let (version, silent, _) = plays(&s);
    assert!(version == "1" && silent.contains(" 1 is not here ("), "it stands in, silent, as version 1: {version} {silent}");
    assert!(missing(&mut s, &lead));
    // The open Performance's quick fix: what there is to use, and what it says it changes.
    let open = report(&mut s, r#"{"open":true}"#);
    let group = &list_of(&open, "plugins")[0];
    assert_eq!((str_of(group.member("status")), str_of(group.member("to")), str_of(group.member("soundChanges"))), ("upgradeable", "2", LOUDER));
    assert_eq!(list_of(group, "nodes").len(), 1);
    let whole = report(&mut s, "{}");
    assert!(matches!(list_of(&whole, "plugins")[0].member("automatic"), Some(Value::Null)), "nothing plays it on its own");
    let used = s.use_version(v1(), "2".into(), vec![], false).unwrap();
    s.service().unwrap();
    let (version, silent, gain) = plays(&s);
    assert!(version == "2" && silent.is_empty() && (gain - 0.8).abs() < 1e-9 && used.changes.is_empty(), "asked for, version 2 plays it with its state: {version} {silent} {gain}");
    assert!(list_of(&report(&mut s, r#"{"open":true}"#), "plugins").is_empty());
    assert!(s.undo().unwrap(), "and it can be undone");
    assert!(plays(&s).1.contains(" 1 is not here ("), "back to silent: {:?}", plays(&s));
}

#[test]
fn a_newer_version_that_is_not_as_claimed_leaves_the_performance_open() {
    for (name, how) in [("ports", "other ports"), ("untrusted", "a key not trusted")] {
        let Some((home, mut s, [_, v2, sign, _])) = two_builds(&format!("compat-{name}")) else { return };
        let build = if name == "ports" { beside(&v2, "ports") } else { Some(v2) };
        let Some(build) = build else { return eprintln!("v2_{name} not beside the v2 fixture: skipped") };
        let lead = save_synth(&mut s, "Lead");
        install_synth(&mut s, &home, [&sign, &build], "author.key", "2", true, name != "untrusted");
        remove_v1(&mut s);
        let path = item_path(&mut s, &lead);
        s.load_performance(path.to_str().unwrap(), true).unwrap();
        let (version, silent, _) = plays(&s);
        assert!(version == "1" && silent.contains(" 1 is not here ("), "{how}: it opens with a stand-in, as before: {version} {silent}");
        drop((s, home));
    }
    // One that refuses the state: silent, still as version 1, so version 1 is what is offered.
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-refuses") else { return };
    let lead = save_synth(&mut s, "Lead");
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    remove_v1(&mut s);
    let path = item_path(&mut s, &lead);
    let nth = home.path.join("refuse-nth");
    std::fs::write(&nth, "1").unwrap();
    set_fixture_env(c"OSCAIRN_PLUGIN_WRITES", "OSCAIRN_PLUGIN_WRITES", home.path.to_str()); // the fixture counts the file down
    set_fixture_env(c"KICK_FIXTURE_REFUSE_NTH", "KICK_FIXTURE_REFUSE_NTH", Some(nth.to_str().unwrap()));
    let opened = s.load_performance(path.to_str().unwrap(), true);
    set_fixture_env(c"KICK_FIXTURE_REFUSE_NTH", "KICK_FIXTURE_REFUSE_NTH", None);
    opened.unwrap();
    let (version, silent, _) = plays(&s);
    assert!(version == "1" && silent.contains(" 1 is not here (version 2 did not play it: "), "{version} {silent}");
}

#[test]
fn the_report_groups_what_sounds_name_by_what_can_be_done() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-report") else { return };
    let (lead, _) = save_pair(&mut s, "Lead");
    let shared = save_synth(&mut s, "Shared");
    into_library(&mut s, &shared);
    let only = |s: &mut Session| {
        let r = report(s, "{}");
        list_of(&r, "plugins").first().cloned()
    };
    assert!(only(&mut s).is_none(), "nothing to say while version 1 is here and nothing is newer");
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let g = only(&mut s).unwrap();
    assert_eq!((str_of(g.member("status")), str_of(g.member("version")), str_of(g.member("to")), str_of(g.member("opensStateFrom"))), ("outdated", "1", "2", "1"));
    assert!(matches!(g.member("soundChanges"), Some(Value::Null)) && matches!(g.member("automatic"), Some(Value::Null)));
    assert_eq!(list_of(&g, "items").len(), 3);
    let locked: Vec<&str> = list_of(&g, "items").iter().filter(|i| bool_of(i.member("readOnly"))).map(|i| str_of(i.member("library"))).collect();
    assert_eq!(locked, ["org.example.lib"]);
    let library = &list_of(&g, "libraries")[0];
    assert_eq!((str_of(library.member("name")), u64_of(library.member("items"))), ("Example Library", 1));
    remove_v1(&mut s);
    let g = only(&mut s).unwrap();
    assert_eq!((str_of(g.member("status")), str_of(g.member("automatic"))), ("upgradeable", "2"));
    s.remove_plugin("clap", SYNTH, "2", "").unwrap();
    let g = only(&mut s).unwrap();
    assert!(str_of(g.member("status")) == "missing" && matches!(g.member("to"), Some(Value::Null)));
    // A document that cannot be read is named, and hides nothing else.
    std::fs::write(item_path(&mut s, &lead).join("performance.json"), r#"{"nodes":{"a":[]}}"#).unwrap();
    let r = report(&mut s, "{}");
    assert_eq!((list_of(&r, "unreadable").len(), list_of(&list_of(&r, "plugins")[0], "items").len()), (1, 2));
    assert_eq!(error(&call(&mut s, &mut JsonRpc::new(), "plugins.compatibilityReport", r#"{"other":1}"#)).0, -32602);
}

#[test]
fn an_upgrade_moves_the_users_items_at_once_and_removes_the_version_nothing_uses() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-upgrade") else { return };
    install_synth_saying(&mut s, &home, [&sign, &v2], "author.key", "2", true, true, LOUDER);
    let (a, b) = (save_synth(&mut s, "Alpha"), save_synth(&mut s, "Beta"));
    let before = (text(&mut s, &a), text(&mut s, &b));
    let job = |v: &Value| u64_of(result(v).member("job"));
    let dry = upgrade(&mut s, r#""dryRun":true,"scope":"all-user","prune":true"#);
    let plan = wait(&mut s, job(&dry));
    assert!(plan.items.len() == 2 && plan.move_id.is_empty() && plan.pruned.is_none() && plan.claim.is_some_and(|c| c.sound_changes == LOUDER));
    assert!((text(&mut s, &a), text(&mut s, &b)) == before && stored_build("1").exists(), "a dry run changes nothing");
    // One of the two: version 1 is still used, so it stays, saying by what.
    let one = upgrade(&mut s, &format!(r#""scope":"selected","items":["{a}"],"prune":true"#));
    let done = wait(&mut s, job(&one));
    let kept = done.pruned.clone().unwrap();
    assert!(!kept.removed && kept.kept_by.len() == 1 && kept.kept_by[0].name == "Beta" && stored_build("1").exists(), "{kept:?}");
    assert_eq!((version_of(&mut s, &a), version_of(&mut s, &b)), ("2", "1"));
    // The rest: version 1 goes with them.
    let rest = upgrade(&mut s, r#""scope":"all-user","prune":true"#);
    assert_eq!(u64_of(result(&rest).member("items")), 1, "only what is still at version 1");
    let polled = call(&mut s, &mut JsonRpc::new(), "versions.job", &format!(r#"{{"job":{}}}"#, job(&rest)));
    assert!(result(&polled).member("state").is_some());
    let done = wait(&mut s, job(&rest));
    let polled = call(&mut s, &mut JsonRpc::new(), "versions.job", &format!(r#"{{"job":{}}}"#, job(&rest)));
    assert!(bool_of(result(&polled).member("pruned").unwrap().member("removed")), "{polled:?}");
    assert!(version_of(&mut s, &b) == "2" && !stored_build("1").exists() && stored_build("2").exists());
    assert!(s.library_query(&LibraryQuery::default()).unwrap().items.iter().all(|i| !i.missing));
    s.undo_version_move(&done.move_id).unwrap();
    assert_eq!(text(&mut s, &b), before.1, "the move can still be undone");
}

#[test]
fn an_upgrade_opens_the_state_of_a_version_not_here() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-gone") else { return };
    install_synth_saying(&mut s, &home, [&sign, &v2], "author.key", "2", true, true, LOUDER);
    let a = save_synth(&mut s, "Alpha");
    remove_v1(&mut s);
    let started = upgrade(&mut s, r#""scope":"all-user","prune":true"#);
    let done = wait(&mut s, u64_of(result(&started).member("job")));
    assert_eq!((status(&done, &a).as_str(), version_of(&mut s, &a)), ("moved", "2"));
    let path = item_path(&mut s, &a);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    assert!(plays(&s).1.is_empty() && (plays(&s).2 - 0.8).abs() < 1e-9, "{:?}", plays(&s));
}

#[test]
fn a_librarys_sounds_play_at_the_version_chosen_for_it_until_taken_back() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-library") else { return };
    install_synth_saying(&mut s, &home, [&sign, &v2], "author.key", "2", true, true, LOUDER);
    let id = save_synth(&mut s, "Locked");
    let path = into_library(&mut s, &id);
    let before = tree(&path);
    let version = |s: &mut Session| {
        s.load_performance(path.to_str().unwrap(), true).unwrap();
        let (version, silent, _) = plays(s);
        open_nothing(s);
        if silent.is_empty() { version } else { "silent".into() }
    };
    // A read-only item is not the user's to move.
    assert!(matches!(result(&upgrade(&mut s, r#""scope":"all-user""#)).member("job"), Some(Value::Null)));
    remove_v1(&mut s);
    assert_eq!(version(&mut s), "silent");
    let dry = upgrade(&mut s, r#""libraries":["org.example.lib"],"dryRun":true"#);
    assert!(dry.member("result").is_some() && version(&mut s) == "silent", "a dry run chooses nothing");
    result(&upgrade(&mut s, r#""libraries":["org.example.lib"]"#));
    assert_eq!(version(&mut s), "2");
    assert!(tree(&path) == before && !missing(&mut s, &id), "the library's files are as published");
    let r = report(&mut s, "{}");
    assert_eq!(str_of(list_of(&list_of(&r, "plugins")[0], "libraries")[0].member("using")), "2");
    // A new Session reads the choice from its file; one that is damaged is no choice, and no failure.
    let file = data("compatibility.json");
    let kept = std::fs::read(&file).unwrap();
    for bad in [&b"{ not json"[..], br#"{"overrides":[1,{"library":2},{"library":"org.example.lib"}]}"#, br#"{"overrides":{"a":[]}}"#] {
        std::fs::write(&file, bad).unwrap();
        assert_eq!(version(&mut s), "silent");
    }
    std::fs::write(&file, kept).unwrap();
    let mut other = Session::new(48_000.0, 128).unwrap();
    assert_eq!(version(&mut other), "2");
    drop(other);
    result(&upgrade(&mut s, r#""revertLibraries":["org.example.lib"]"#));
    assert_eq!(version(&mut s), "silent", "taken back");
    let refused = error(&upgrade(&mut s, r#""libraries":["../../elsewhere"]"#));
    assert!(refused.0 == -32602 && refused.1.contains("not an installed library"), "{refused:?}");
}

#[test]
fn choosing_a_version_for_a_library_lets_the_old_one_go() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-library-prune") else { return };
    install_synth_saying(&mut s, &home, [&sign, &v2], "author.key", "2", true, true, LOUDER);
    let id = save_synth(&mut s, "Locked");
    into_library(&mut s, &id);
    let chosen = upgrade(&mut s, r#""libraries":["org.example.lib"],"prune":true"#);
    assert!(bool_of(result(&chosen).member("pruned").unwrap().member("removed")), "{chosen:?}");
    assert!(!stored_build("1").exists() && stored_build("2").exists());
}

#[test]
fn an_upgrade_is_refused_whole_for_what_it_cannot_do() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-refused") else { return };
    let a = save_synth(&mut s, "Alpha");
    let refused = |s: &mut Session, rest: &str| error(&upgrade(s, rest));
    assert!(refused(&mut s, r#""scope":"all-user""#).1.contains("is not installed here"));
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", false, false);
    let no_claim = refused(&mut s, &format!(r#""scope":"selected","items":["{a}"]"#));
    assert!(no_claim.0 == -32602 && no_claim.1.contains("does not say it opens"), "{no_claim:?}");
    for bad in [r#""scope":"everything""#, r#""scope":"selected""#, r#""items":[1]"#, r#""libraries":"all""#, r#""prune":1"#, r#""other":true"#, r#""scope":"all-user","items":["a"]"#] {
        assert_eq!(refused(&mut s, bad).0, -32602, "{bad}");
    }
    assert_eq!(version_of(&mut s, &a), "1");
    // `pinned` is the reader's own: a file that has it is refused, as any unknown field is.
    let file = item_path(&mut s, &a).join("performance.json");
    let hostile = std::fs::read_to_string(&file).unwrap().replacen(r#""plugin":"#, r#""pinned":{"id":7},"plugin":"#, 1);
    assert!(hostile.contains("pinned"));
    std::fs::write(&file, hostile).unwrap();
    let path = file.parent().unwrap().to_owned();
    assert!(s.load_performance(path.to_str().unwrap(), true).unwrap_err().contains("unknown or duplicate field"));
}

// ---- #988: a newer version of the same major plays a sound whose version is not here

/// The synth fixture whose descriptor says `version`, beside the v1 fixture; None where CMake did not build it.
fn fixture_at(version: &str) -> Option<String> {
    let build = Path::new(&real()?[0]).with_file_name(format!("kick-clap-fixture-at-{version}.clap"));
    build.exists().then(|| build.to_string_lossy().into_owned())
}

/// A Performance and a Sound saved with the synth at `from`, then `to` installed with no claim (or with a claim to open
/// state from `floor` on, `changes` what it says sounds different, its key not trusted) and `from` removed.
fn saved_at_then(tag: &str, from: &str, to: &str, floor: Option<&str>, changes: &str) -> Option<(TempHome, Session, String, String)> {
    let [_, _, sign, worker] = real()?;
    let (Some(old), Some(new)) = (fixture_at(from), fixture_at(to)) else {
        eprintln!("kick-clap-fixture-at-{from} or -{to} not beside the v1 fixture: skipped");
        return None;
    };
    let home = TempHome::new(tag);
    make_key(&home.path.join("author.key")).unwrap();
    let mut s = Session::new(48_000.0, 128).unwrap();
    s.set_version_worker(worker);
    install_synth(&mut s, &home, [&sign, &old], "author.key", from, false, false);
    let lead = save_synth_at(&mut s, "Lead", from);
    let mut t = Session::new(48_000.0, 128).unwrap();
    let node = t.add("synth", stored_build(from).to_str().unwrap(), SYNTH).unwrap();
    let part = t.add_part("Pad", PartInput::default(), None).unwrap();
    t.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    t.commit().unwrap();
    let sound = t.save_part_as_sound(part, "Pad Sound", true).unwrap().id;
    drop(t);
    s.library_rescan().unwrap();
    install_synth_from(&mut s, &home, [&sign, &new], "author.key", to, floor, false, changes);
    let path = item_path(&mut s, &lead);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    assert_eq!(plays(&s).0, from, "the version it names plays while it is here");
    open_nothing(&mut s);
    s.remove_plugin("clap", SYNTH, from, "").unwrap();
    assert!(!stored_build(from).exists());
    Some((home, s, lead, sound))
}

#[test]
fn a_newer_version_of_the_same_major_plays_a_sound_whose_version_is_not_here() {
    for (from, to) in [("0.1.5", "0.1.6"), ("0.1.5", "0.2.0"), ("1.0.0", "1.2.0")] {
        let Some((_home, mut s, lead, sound)) = saved_at_then(&format!("line-{to}"), from, to, None, "") else { return };
        let path = item_path(&mut s, &lead);
        let before = tree(&path);
        s.load_performance(path.to_str().unwrap(), true).unwrap();
        let (version, silent, gain) = plays(&s);
        assert!(version == to && silent.is_empty() && (gain - 0.8).abs() < 1e-9, "{from} -> {to}: plays with its state: {version} {silent} {gain}");
        assert_eq!(tree(&path), before, "opening changes no file");
        assert!(s.session_status().notices.is_empty(), "nothing is said: {:?}", s.session_status().notices);
        assert!(!missing(&mut s, &lead), "{from} -> {to}: the library does not list it as missing its plugin");
        let r = report(&mut s, "{}");
        let g = &list_of(&r, "plugins")[0];
        assert_eq!((str_of(g.member("status")), str_of(g.member("automatic"))), ("upgradeable", to));
        open_nothing(&mut s);
        let part = s.add_part("Part", PartInput::default(), None).unwrap();
        s.commit().unwrap();
        s.load_sound(part, &sound).unwrap();
        assert!(plays(&s).0 == to && plays(&s).1.is_empty(), "{from} -> {to}: a Sound: {:?}", plays(&s));
    }
}

#[test]
fn an_older_or_breaking_or_declined_version_does_not_play_a_sound_whose_version_is_not_here() {
    let cases = [
        ("older", "0.1.5", "0.1.4", None, ""),
        ("major", "1.0.0", "2.0.0", None, ""),
        ("floor", "1.0.0", "1.2.0", Some("1.1"), ""), // its publisher says it opens state from 1.1 on
    ];
    for (tag, from, to, floor, changes) in cases {
        let Some((_home, mut s, lead, _)) = saved_at_then(&format!("line-not-{tag}"), from, to, floor, changes) else { return };
        let path = item_path(&mut s, &lead);
        s.load_performance(path.to_str().unwrap(), true).unwrap();
        let (version, silent, _) = plays(&s);
        assert!(version == from && silent.contains(&format!(" {from} is not here (")), "{tag}: it stands in, silent, as {from}: {version} {silent}");
        assert!(missing(&mut s, &lead), "{tag}: the library lists it as missing its plugin");
        let r = report(&mut s, "{}");
        assert!(matches!(list_of(&r, "plugins")[0].member("automatic"), Some(Value::Null)), "{tag}: nothing plays it on its own");
    }
}

#[test]
fn a_newer_in_line_version_with_cumulative_sound_changes_still_plays_when_sole_candidate() {
    // #996: real plugins carry a cumulative soundChanges string back to opensStateFrom; when no sound-unchanged
    // newer version is installed, the newest in-line version whose opensStateFrom allows the saved version plays.
    let Some((_home, mut s, lead, _)) = saved_at_then("line-changes", "1.0.0", "1.2.0", Some("1"), LOUDER) else { return };
    let path = item_path(&mut s, &lead);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    let (version, silent, gain) = plays(&s);
    assert!(version == "1.2.0" && silent.is_empty() && (gain - 0.8).abs() < 1e-9, "1.0.0 -> 1.2.0 with soundChanges plays: {version} {silent} {gain}");
    assert!(no_plugin_missing(&mut s, &path) && !missing(&mut s, &lead), "not listed as missing");
    let r = report(&mut s, "{}");
    let g = &list_of(&r, "plugins")[0];
    assert_eq!((str_of(g.member("status")), str_of(g.member("automatic"))), ("upgradeable", "1.2.0"));
}

#[test]
fn a_newer_bundled_version_in_line_plays_a_sound_whose_version_is_not_here() {
    // #996: bundled plugins (e.g. motion-sequencer, envelope-follower) are not in Plugins/<format>/, yet a newer
    // in-line bundled build still plays sounds saved with an older version of the same major line.
    let Some([_, _, sign, worker]) = real() else { return };
    let Some((from, to)) = fixture_at("0.1.5").zip(fixture_at("0.1.6")) else {
        eprintln!("kick-clap-fixture-at-0.1.5/0.1.6 not beside the v1 fixture: skipped");
        return;
    };
    let home = TempHome::new("line-bundled");
    make_key(&home.path.join("author.key")).unwrap();
    let mut s = Session::new(48_000.0, 128).unwrap();
    s.set_version_worker(worker);
    install_synth(&mut s, &home, [&sign, &from], "author.key", "0.1.5", false, false);
    let lead = save_synth_at(&mut s, "BundledLead", "0.1.5");
    open_nothing(&mut s);
    s.remove_plugin("clap", SYNTH, "0.1.5", "").unwrap();
    // Place bundled_dir outside OSCAIRN_DATA_HOME (like /usr/lib/oscairn/plugins or Oscairn.app/Contents/MacOS/plugins)
    // so the Linux Landlock worker sandbox (#648) can read it.
    let bundled_dir = std::env::temp_dir().join(format!("oscairn-s6-bundled-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&bundled_dir);
    std::fs::create_dir_all(&bundled_dir).unwrap();
    struct RemoveDir(PathBuf);
    impl Drop for RemoveDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _clean_bundled = RemoveDir(bundled_dir.clone());
    fn copy_any(src: &Path, dst: &Path) {
        if src.is_dir() {
            std::fs::create_dir_all(dst).unwrap();
            for e in std::fs::read_dir(src).unwrap().flatten() {
                copy_any(&e.path(), &dst.join(e.file_name()));
            }
        } else {
            std::fs::copy(src, dst).unwrap();
        }
    }
    let to_path = Path::new(&to);
    copy_any(to_path, &bundled_dir.join(to_path.file_name().unwrap()));
    s.set_bundled_plugins(vec![bundled_dir]);
    let path = item_path(&mut s, &lead);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    let (version, silent, gain) = plays(&s);
    assert!(version == "0.1.6" && silent.is_empty() && (gain - 0.8).abs() < 1e-9, "bundled 0.1.6 plays 0.1.5: {version} {silent} {gain}");
    assert!(no_plugin_missing(&mut s, &path) && !missing(&mut s, &lead), "bundled auto-play is not listed as missing");
    let r = report(&mut s, "{}");
    let g = &list_of(&r, "plugins")[0];
    assert_eq!((str_of(g.member("status")), str_of(g.member("automatic")), str_of(g.member("name"))), ("upgradeable", "0.1.6", "KICK fixture"));
}

/// `saved_at_then` from 0.1.5 to 0.1.6, then 0.2.0 installed too (a claim to open state from `floor` on, saying `changes`).
fn saved_then_two(tag: &str, floor: Option<&str>, changes: &str) -> Option<(TempHome, Session, String)> {
    let Some(newest) = fixture_at("0.2.0") else {
        eprintln!("kick-clap-fixture-at-0.2.0 not beside the v1 fixture: skipped");
        return None;
    };
    let (home, mut s, lead, _) = saved_at_then(tag, "0.1.5", "0.1.6", None, "")?;
    let sign = real()?[2].clone();
    install_synth_from(&mut s, &home, [&sign, &newest], "author.key", "0.2.0", floor, false, changes);
    Some((home, s, lead))
}

fn no_plugin_missing(s: &mut Session, path: &Path) -> bool {
    s.missing_in(path.to_str().unwrap(), false).unwrap().iter().all(|m| m.kind != "plugin")
}

#[test]
fn the_newest_of_several_in_line_plays_and_one_that_declines_is_passed_over_and_kept() {
    let Some((_home, mut s, lead)) = saved_then_two("line-two", None, "") else { return };
    let path = item_path(&mut s, &lead);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    assert!(plays(&s).0 == "0.2.0" && plays(&s).1.is_empty(), "0.1.6 and 0.2.0: the newest plays: {:?}", plays(&s));
    drop((_home, s));

    let Some((_home, mut s, lead)) = saved_then_two("line-two-declined", Some("0.1"), LOUDER) else { return };
    let path = item_path(&mut s, &lead);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    assert!(plays(&s).0 == "0.1.6" && plays(&s).1.is_empty(), "0.2.0 says it may sound different: 0.1.6 plays: {:?}", plays(&s));
    assert!(no_plugin_missing(&mut s, &path) && !missing(&mut s, &lead), "nothing lists it as missing its plugin");
    open_nothing(&mut s);
    let offered = s.remove_unused_plugins(&[]).unwrap();
    assert!(!offered.iter().any(|p| p.version == "0.1.6"), "the version that plays it is not offered for removal: {offered:?}");
    assert!(stored_build("0.1.6").exists());
}

#[test]
fn a_newer_version_with_no_build_for_this_platform_is_passed_over() {
    let Some((_home, mut s, lead)) = saved_then_two("line-other-platform", None, "") else { return };
    let here = stored_build("0.2.0").parent().unwrap().to_owned();
    let other = if platform() == "linux-arm64" { "windows-x86_64" } else { "linux-arm64" };
    std::fs::rename(&here, here.with_file_name(other)).unwrap();
    let path = item_path(&mut s, &lead);
    s.load_performance(path.to_str().unwrap(), true).unwrap();
    assert!(plays(&s).0 == "0.1.6" && plays(&s).1.is_empty(), "0.2.0 only for {other}: 0.1.6 plays: {:?}", plays(&s));
    assert!(no_plugin_missing(&mut s, &path) && !missing(&mut s, &lead), "nothing lists it as missing its plugin");
    let r = report(&mut s, "{}");
    let g = &list_of(&r, "plugins")[0];
    assert_eq!((str_of(g.member("automatic")), str_of(g.member("name"))), ("0.1.6", "Synth"), "named as the version that plays it says");
}

struct ExtraPortsGuard;

impl ExtraPortsGuard {
    fn set(v1_ins: Option<&str>, v1_outs: Option<&str>, v2_ins: Option<&str>, v2_outs: Option<&str>) -> Self {
        set_fixture_env(c"KICK_FIXTURE_V1_EXTRA_INS", "KICK_FIXTURE_V1_EXTRA_INS", v1_ins);
        set_fixture_env(c"KICK_FIXTURE_V1_EXTRA_OUTS", "KICK_FIXTURE_V1_EXTRA_OUTS", v1_outs);
        set_fixture_env(c"KICK_FIXTURE_V2_EXTRA_INS", "KICK_FIXTURE_V2_EXTRA_INS", v2_ins);
        set_fixture_env(c"KICK_FIXTURE_V2_EXTRA_OUTS", "KICK_FIXTURE_V2_EXTRA_OUTS", v2_outs);
        Self
    }
}

impl Drop for ExtraPortsGuard {
    fn drop(&mut self) {
        set_fixture_env(c"KICK_FIXTURE_V1_EXTRA_INS", "KICK_FIXTURE_V1_EXTRA_INS", None);
        set_fixture_env(c"KICK_FIXTURE_V1_EXTRA_OUTS", "KICK_FIXTURE_V1_EXTRA_OUTS", None);
        set_fixture_env(c"KICK_FIXTURE_V2_EXTRA_INS", "KICK_FIXTURE_V2_EXTRA_INS", None);
        set_fixture_env(c"KICK_FIXTURE_V2_EXTRA_OUTS", "KICK_FIXTURE_V2_EXTRA_OUTS", None);
    }
}

#[test]
fn dropping_unwired_non_main_outputs_moves_saved_and_open_performances() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("ports-drop-unwired") else { return };
    let _ports = ExtraPortsGuard::set(None, Some("8"), None, None);
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let (perf, _sound) = save_pair(&mut s, "Buses");

    // Saved Performance: v1 had 9 outputs (Main + Bus 1..8), only Main is wired; v2 has Main only.
    let before_doc = std::fs::read_to_string(item_path(&mut s, &perf).join("performance.json")).unwrap();
    let before_json = json::parse(before_doc.as_bytes()).unwrap();
    let Value::Array(before_nodes) = before_json.member("nodes").unwrap() else { panic!("nodes") };
    let Value::Array(before_outs) = before_nodes[0].member("outputs").unwrap() else { panic!("outputs") };
    assert_eq!(before_outs.len(), 9, "v1 saved 9 outputs");

    let plan_job = s.plan_version_move(v1(), "2".into(), all()).unwrap();
    let plan = wait(&mut s, plan_job);
    assert_eq!(status(&plan, &perf), "movable", "plan allows dropping unwired non-main outputs");

    let move_job = s.move_versions(v1(), "2".into(), vec![perf.clone()], false).unwrap();
    let moved = wait(&mut s, move_job);
    assert_eq!(status(&moved, &perf), "moved", "move succeeds");

    let after_doc = std::fs::read_to_string(item_path(&mut s, &perf).join("performance.json")).unwrap();
    let after_json = json::parse(after_doc.as_bytes()).unwrap();
    let Value::Array(after_nodes) = after_json.member("nodes").unwrap() else { panic!("nodes") };
    let Value::Array(after_outs) = after_nodes[0].member("outputs").unwrap() else { panic!("outputs") };
    assert_eq!(after_outs.len(), 1, "rewritten performance.json updated outputs to Main only: {after_doc}");

    // Loading the migrated Performance succeeds cleanly with v2.
    s.load_performance_from_library(&perf, false).unwrap();
    assert!(s.session_status().failures.is_empty(), "migrated performance loads cleanly");
    let loaded_node = s.graph().nodes().next().unwrap().0;
    assert_eq!(node_version(&s, loaded_node), "2");

    // Undo restores the original 9-output performance.json.
    open_nothing(&mut s);
    s.undo_version_move(&moved.move_id).unwrap();
    let restored_doc = std::fs::read_to_string(item_path(&mut s, &perf).join("performance.json")).unwrap();
    let restored_json = json::parse(restored_doc.as_bytes()).unwrap();
    let Value::Array(restored_nodes) = restored_json.member("nodes").unwrap() else { panic!("nodes") };
    let Value::Array(restored_outs) = restored_nodes[0].member("outputs").unwrap() else { panic!("outputs") };
    assert_eq!(restored_outs.len(), 9, "undo restores original outputs");

    // Open Performance: use_version succeeds when dropping unwired non-main outputs.
    let n = s.add("one", stored_build("1").to_str().unwrap(), SYNTH).unwrap();
    let p = s.add_part("One", PartInput::default(), None).unwrap();
    s.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    s.use_version(v1(), "2".into(), vec![], false).unwrap();
    s.service().unwrap();
    assert_eq!(node_version(&s, n), "2");
    assert!(s.session_status().failures.is_empty());
}

#[test]
fn adding_optional_ports_moves_saved_and_open_performances() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("ports-add-optional") else { return };
    // Synth: v2 adds 2 optional aux outputs.
    let _ports = ExtraPortsGuard::set(None, None, None, Some("2"));
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    let (perf, _sound) = save_pair(&mut s, "Added");

    let plan_job = s.plan_version_move(v1(), "2".into(), all()).unwrap();
    let plan = wait(&mut s, plan_job);
    assert_eq!(status(&plan, &perf), "movable", "plan allows adding optional outputs");

    let move_job = s.move_versions(v1(), "2".into(), vec![perf.clone()], false).unwrap();
    let moved = wait(&mut s, move_job);
    assert_eq!(status(&moved, &perf), "moved", "move succeeds");

    let after_doc = std::fs::read_to_string(item_path(&mut s, &perf).join("performance.json")).unwrap();
    let after_json = json::parse(after_doc.as_bytes()).unwrap();
    let Value::Array(after_nodes) = after_json.member("nodes").unwrap() else { panic!("nodes") };
    let Value::Array(after_outs) = after_nodes[0].member("outputs").unwrap() else { panic!("outputs") };
    assert_eq!(after_outs.len(), 3, "rewritten outputs updated with new optional ports");

    s.load_performance_from_library(&perf, false).unwrap();
    assert!(s.session_status().failures.is_empty(), "migrated performance loads cleanly");

    // Open Performance: use_version succeeds when adding optional outputs.
    open_nothing(&mut s);
    let n = s.add("one", stored_build("1").to_str().unwrap(), SYNTH).unwrap();
    let p = s.add_part("One", PartInput::default(), None).unwrap();
    s.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    s.use_version(v1(), "2".into(), vec![], false).unwrap();
    s.service().unwrap();
    assert_eq!(node_version(&s, n), "2");
    assert!(s.session_status().failures.is_empty());

    // Effect: v2 adds an optional sidechain input (1 -> 2 inputs) and an aux output (1 -> 2 outputs).
    drop(_ports);
    drop((s, home));
    let Some([v1_path, v2_path, sign, worker]) = real() else { return };
    let home = TempHome::new("ports-add-sidechain");
    let _ports = ExtraPortsGuard::set(None, None, Some("1"), Some("1"));
    make_key(&home.path.join("author.key")).unwrap();
    let mut s = Session::with_layout(
        48_000.0,
        128,
        vec![oscairn_engine_core::graph::Port { id: 0, channels: 2 }],
        vec![oscairn_engine_core::graph::Port { id: 0, channels: 2 }],
    )
    .unwrap();
    s.set_version_worker(worker);
    const EFFECT: &str = "org.kick.test.effect";
    let install_effect = |s: &mut Session, fixture: &str, version: &str, claim: bool| {
        let dir = home.path.join(format!("fx-{version}"));
        std::fs::create_dir_all(&dir).unwrap();
        let build = dir.join("Effect.clap");
        std::fs::copy(fixture, &build).unwrap();
        let key = home.path.join("author.key");
        run_sign(
            &sign,
            &[
                "build".into(),
                key.to_string_lossy().into_owned(),
                "clap".into(),
                EFFECT.into(),
                version.into(),
                platform(),
                build.to_string_lossy().into_owned(),
            ],
        )
        .unwrap();
        let archive = dir.join("Effect.olib");
        let mut args = vec![
            "plugin-package".into(),
            "--license".into(),
            "MIT".into(),
            "--key".into(),
            key.to_string_lossy().into_owned(),
        ];
        if claim {
            args.extend(["--opens-state-from".into(), EFFECT.into(), "1".into()]);
        }
        args.extend([
            archive.to_string_lossy().into_owned(),
            "clap".into(),
            EFFECT.into(),
            version.into(),
            "Effect".into(),
            format!("{}={}", platform(), build.to_string_lossy()),
        ]);
        run_sign(&sign, &args).unwrap();
        s.install_archive(&archive.to_string_lossy(), false, &[], true, None).unwrap();
        if claim {
            for p in s.installed_plugins().unwrap() {
                if p.id == EFFECT && p.version == version && !p.claim_key.is_empty() {
                    s.set_trusted_key(TrustedKey { id: String::new(), key: p.claim_key, name: "Author".into(), scope: vec!["plugins".into()], revoked: false }).unwrap();
                }
            }
        }
    };
    install_effect(&mut s, &v1_path, "1", false);
    install_effect(&mut s, &v2_path, "2", true);
    let fx_v1 = PluginVersion { format: "clap".into(), id: EFFECT.into(), version: "1".into() };
    let fx_build = home.path.join("Plugins/clap").join(plugin_folder_name(EFFECT, "1")).join(platform()).join("Effect.clap");
    let fx_node = s.add("fx", fx_build.to_str().unwrap(), EFFECT).unwrap();
    let fx_part = s.add_part("FX", PartInput { kind: oscairn_control::session::InputKind::Audio, port: 0, ..PartInput::default() }, None).unwrap();
    s.insert_into_part(fx_part, 0, fx_node, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    let fx_perf = s.save_performance_to_library("FXPerf", true).unwrap();

    // Open Performance: effect gains a sidechain input and aux output.
    s.use_version(fx_v1.clone(), "2".into(), vec![], false).unwrap();
    s.service().unwrap();
    assert_eq!(node_version(&s, fx_node), "2");
    assert!(s.session_status().failures.is_empty());

    // Saved Performance: effect gains a sidechain input and aux output, and rewritten JSON updates both.
    open_nothing(&mut s);
    s.library_rescan().unwrap();
    let fx_move = s.move_versions(fx_v1, "2".into(), vec![fx_perf.clone()], false).unwrap();
    let fx_moved = wait(&mut s, fx_move);
    assert_eq!(status(&fx_moved, &fx_perf), "moved", "effect move with new sidechain input succeeds");
    let fx_doc = std::fs::read_to_string(item_path(&mut s, &fx_perf).join("performance.json")).unwrap();
    let fx_json = json::parse(fx_doc.as_bytes()).unwrap();
    let Value::Array(fx_nodes) = fx_json.member("nodes").unwrap() else { panic!("nodes") };
    let Value::Array(fx_ins) = fx_nodes[0].member("inputs").unwrap() else { panic!("inputs") };
    let Value::Array(fx_outs) = fx_nodes[0].member("outputs").unwrap() else { panic!("outputs") };
    assert_eq!(fx_ins.len(), 2, "rewritten effect inputs updated with sidechain");
    assert_eq!(fx_outs.len(), 2, "rewritten effect outputs updated with aux");
    s.load_performance_from_library(&fx_perf, false).unwrap();
    assert!(s.session_status().failures.is_empty(), "migrated effect performance loads cleanly");
}

#[test]
fn dropping_a_wired_non_main_output_is_refused_for_saved_and_open_performances() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("ports-drop-wired") else { return };
    let _ports = ExtraPortsGuard::set(None, Some("2"), None, None);
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);

    let n = s.add("one", stored_build("1").to_str().unwrap(), SYNTH).unwrap();
    let p = s.add_part("One", PartInput::default(), None).unwrap();
    s.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
    s.connect_ports(oscairn_control::session::Wire {
        from: n,
        to: oscairn_control::session::GRAPH_OUTPUT,
        from_port: 1,
        to_port: 0,
        channels: vec![(0, 0), (1, 1)],
        ..oscairn_control::session::Wire::default()
    })
    .unwrap();
    s.commit().unwrap();

    // Open Performance: Bus 1 is wired, so dropping it must be refused.
    let open_err = why(s.use_version(v1(), "2".into(), vec![], false).unwrap_err());
    assert!(open_err.contains("ports are not the same"), "wired port drop refused on open performance: {open_err}");
    assert_eq!(node_version(&s, n), "1");

    // Saved Performance: Bus 1 is wired, so moving it must be refused.
    let perf = s.save_performance_to_library("WiredBus", true).unwrap();
    open_nothing(&mut s);
    s.library_rescan().unwrap();
    let move_job = s.move_versions(v1(), "2".into(), vec![perf.clone()], false).unwrap();
    let moved = wait(&mut s, move_job);
    assert!(status(&moved, &perf).contains("ports are not the same"), "wired port drop refused on saved performance: {}", status(&moved, &perf));
}

#[test]
fn auto_play_via_compat_opens_unmigrated_items_with_dropped_unwired_outputs_and_refuses_wired() {
    let Some((home, mut s, [_, v2, sign, _])) = two_builds("compat-drop-unwired") else { return };
    let _ports = ExtraPortsGuard::set(None, Some("8"), None, None);
    let (lead, sound) = save_pair(&mut s, "Unmigrated");

    // Also save a Performance with Bus 1 wired while v1 is still installed.
    let n = s.add("one", stored_build("1").to_str().unwrap(), SYNTH).unwrap();
    let p = s.add_part("One", PartInput::default(), None).unwrap();
    s.insert_into_part(p, 0, n, ChainPlace::default()).unwrap();
    s.connect_ports(oscairn_control::session::Wire {
        from: n,
        to: oscairn_control::session::GRAPH_OUTPUT,
        from_port: 1,
        to_port: 0,
        channels: vec![(0, 0), (1, 1)],
        ..oscairn_control::session::Wire::default()
    })
    .unwrap();
    s.commit().unwrap();
    let wired_perf = s.save_performance_to_library("UnmigratedWired", true).unwrap();
    open_nothing(&mut s);
    s.library_rescan().unwrap();

    // Install v2 (Main output only) and remove v1 so compat::with_newer substitutes v2.
    install_synth(&mut s, &home, [&sign, &v2], "author.key", "2", true, true);
    remove_v1(&mut s);

    // Un-migrated Performance with only Main wired opens via compat::with_newer.
    let lead_path = item_path(&mut s, &lead);
    s.load_performance(lead_path.to_str().unwrap(), true).unwrap();
    let (version, silent, gain) = plays(&s);
    assert!(version == "2" && silent.is_empty() && (gain - 0.8).abs() < 1e-9, "auto-play Performance: {version} {silent} {gain}");

    // Un-migrated Sound loads onto a part via compat::with_newer.
    open_nothing(&mut s);
    let part = s.add_part("Part", PartInput::default(), None).unwrap();
    s.commit().unwrap();
    s.load_sound(part, &sound).unwrap();
    assert!(plays(&s).0 == "2" && plays(&s).1.is_empty(), "auto-play Sound: {:?}", plays(&s));

    // Un-migrated Performance imports cleanly via compat::with_newer.
    open_nothing(&mut s);
    s.import_performance(lead_path.to_str().unwrap(), &[], &[]).unwrap();
    assert!(plays(&s).0 == "2" && plays(&s).1.is_empty(), "auto-play import: {:?}", plays(&s));

    // Un-migrated Performance with wired Bus 1 refuses v2 and falls back to a v1 stand-in.
    open_nothing(&mut s);
    let wired_path = item_path(&mut s, &wired_perf);
    s.load_performance(wired_path.to_str().unwrap(), true).unwrap();
    let (version, silent, _) = plays(&s);
    assert!(version == "1" && !silent.is_empty(), "wired port drop refuses v2 and falls back to v1 stand-in: {version} {silent}");
}

struct TempBundled(PathBuf);
impl TempBundled {
    fn new(tag: &str, fixtures: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!("oscairn-bundled-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        fn copy_any(src: &Path, dst: &Path) {
            if src.is_dir() {
                std::fs::create_dir_all(dst).unwrap();
                for e in std::fs::read_dir(src).unwrap().flatten() {
                    copy_any(&e.path(), &dst.join(e.file_name()));
                }
            } else {
                std::fs::copy(src, dst).unwrap();
            }
        }
        for f in fixtures {
            let src = Path::new(f);
            copy_any(src, &dir.join(src.file_name().unwrap()));
        }
        Self(dir)
    }
}
impl Drop for TempBundled {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn save_pair_at(s: &mut Session, name: &str, version: &str) -> (String, String) {
    let build = stored_build(version);
    let mut t = Session::new(48_000.0, 128).unwrap();
    let node = t.add("synth", build.to_str().unwrap(), SYNTH).unwrap();
    let part = t.add_part(name, PartInput::default(), None).unwrap();
    t.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    t.commit().unwrap();
    t.set_parameter(node, 7, 0.8).unwrap();
    t.service().unwrap();
    let sound = t.save_part_as_sound(part, &format!("{name} Sound"), true).unwrap().id;
    let performance = t.save_performance_to_library(name, true).unwrap();
    drop(t);
    s.library_rescan().unwrap();
    (performance, sound)
}

#[test]
fn bundled_auto_play_covers_sounds_import_prepare_port_changes_and_prefers_newest() {
    let Some([_, _, sign, worker]) = real() else { return };
    let (Some(v015), Some(v016), Some(v020)) = (fixture_at("0.1.5"), fixture_at("0.1.6"), fixture_at("0.2.0")) else {
        eprintln!("kick-clap-fixture-at-0.1.5/0.1.6/0.2.0 not beside the v1 fixture: skipped");
        return;
    };
    let home = TempHome::new("bundled-full");
    make_key(&home.path.join("author.key")).unwrap();
    let mut s = Session::new(48_000.0, 128).unwrap();
    s.set_version_worker(worker);

    // Save a Performance and Sound at 0.1.5 with 8 extra unwired outputs (like basic-synth 0.3.4 -> 0.4.0, #1024).
    install_synth(&mut s, &home, [&sign, &v015], "author.key", "0.1.5", false, false);
    let (lead, sound) = {
        let _ports = ExtraPortsGuard::set(None, Some("8"), None, None);
        save_pair_at(&mut s, "BundledFull", "0.1.5")
    };
    open_nothing(&mut s);
    s.remove_plugin("clap", SYNTH, "0.1.5", "").unwrap();

    // Bundled 0.1.6 (Main output only) auto-plays Performance, prepare_performance, Sound, and import_performance.
    let bundled_016 = TempBundled::new("full-016", &[&v016]);
    s.set_bundled_plugins(vec![bundled_016.0.clone()]);
    let lead_path = item_path(&mut s, &lead);

    assert!(s.prepare_performance(lead_path.to_str().unwrap()).unwrap(), "prepare_performance succeeds via bundled 0.1.6");
    s.load_performance(lead_path.to_str().unwrap(), false).unwrap();
    let (version, silent, gain) = plays(&s);
    assert!(version == "0.1.6" && silent.is_empty() && (gain - 0.8).abs() < 1e-9, "prepared load via bundled 0.1.6: {version} {silent} {gain}");

    open_nothing(&mut s);
    let part = s.add_part("Part", PartInput::default(), None).unwrap();
    s.commit().unwrap();
    s.load_sound(part, &sound).unwrap();
    assert!(plays(&s).0 == "0.1.6" && plays(&s).1.is_empty(), "load_sound via bundled 0.1.6: {:?}", plays(&s));

    open_nothing(&mut s);
    s.import_performance(lead_path.to_str().unwrap(), &[], &[]).unwrap();
    assert!(plays(&s).0 == "0.1.6" && plays(&s).1.is_empty(), "import_performance via bundled 0.1.6: {:?}", plays(&s));

    // When both an installed package (0.2.0) and a bundled plugin (0.1.6) qualify, pick the newest (0.2.0).
    open_nothing(&mut s);
    install_synth(&mut s, &home, [&sign, &v020], "author.key", "0.2.0", false, false);
    s.load_performance(lead_path.to_str().unwrap(), true).unwrap();
    let (version, silent, _) = plays(&s);
    assert!(version == "0.2.0" && silent.is_empty(), "installed 0.2.0 beats bundled 0.1.6: {version} {silent}");

    // Conversely, when bundled (0.2.0) is newer than installed (0.1.6), pick bundled (0.2.0).
    open_nothing(&mut s);
    s.remove_plugin("clap", SYNTH, "0.2.0", "").unwrap();
    install_synth(&mut s, &home, [&sign, &v016], "author.key", "0.1.6", false, false);
    let bundled_020 = TempBundled::new("full-020", &[&v020]);
    s.set_bundled_plugins(vec![bundled_020.0.clone()]);
    s.load_performance(lead_path.to_str().unwrap(), true).unwrap();
    let (version, silent, _) = plays(&s);
    assert!(version == "0.2.0" && silent.is_empty(), "bundled 0.2.0 beats installed 0.1.6: {version} {silent}");
}

#[test]
fn older_or_different_major_bundled_version_is_refused_and_reported_missing() {
    let Some([_, _, sign, worker]) = real() else { return };
    let cases = [("older", "0.1.6", "0.1.5"), ("major", "1.0.0", "2.0.0")];
    for (tag, saved_ver, bundled_ver) in cases {
        let Some((from, to)) = fixture_at(saved_ver).zip(fixture_at(bundled_ver)) else {
            eprintln!("kick-clap-fixture-at-{saved_ver}/{bundled_ver} not beside the v1 fixture: skipped");
            return;
        };
        let home = TempHome::new(&format!("bundled-refuse-{tag}"));
        make_key(&home.path.join("author.key")).unwrap();
        let mut s = Session::new(48_000.0, 128).unwrap();
        s.set_version_worker(worker.clone());
        install_synth(&mut s, &home, [&sign, &from], "author.key", saved_ver, false, false);
        let lead = save_synth_at(&mut s, &format!("Refuse-{tag}"), saved_ver);
        open_nothing(&mut s);
        s.remove_plugin("clap", SYNTH, saved_ver, "").unwrap();

        let bundled = TempBundled::new(&format!("refuse-{tag}"), &[&to]);
        s.set_bundled_plugins(vec![bundled.0.clone()]);
        let path = item_path(&mut s, &lead);

        s.load_performance(path.to_str().unwrap(), true).unwrap();
        let (version, silent, _) = plays(&s);
        assert!(version == saved_ver && !silent.is_empty(), "{tag}: bundled {bundled_ver} must not play {saved_ver}: {version} {silent}");
        assert!(!no_plugin_missing(&mut s, &path), "{tag}: missing_in must report incompatible bundled {bundled_ver} as missing");
        assert!(missing(&mut s, &lead), "{tag}: library_query must mark incompatible bundled {bundled_ver} as missing");
    }
}
