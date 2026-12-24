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
    let both = format!(r#"[{{"format":"clap","id":"{MODEL_PLUGIN}","versions":["1","2"]}}]"#);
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
