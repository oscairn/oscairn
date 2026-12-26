// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for `audition.{start,stop,switch,get}` and
//! `performance.{reopen,prepare,warmth,contents,import,export}` (plus `last.json`).

use oscairn_control::json::{self, quote, Value};
use oscairn_control::{JsonRpc, Session};
use oscairn_package::{Container, Manifest};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

static ENV_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempHome {
    path: PathBuf,
    prev: Option<std::ffi::OsString>,
}

impl TempHome {
    fn new(label: &str) -> Result<Self, String> {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("oscairn-audperf-{label}-{}-{n}", std::process::id()));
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

fn result_of(reply: &Value) -> Result<&Value, String> {
    reply.member("result").ok_or_else(|| format!("expected result, got error: {:?}", reply.member("error")))
}

fn error_code(reply: &Value) -> Result<i64, String> {
    let err = reply.member("error").ok_or("expected error reply")?;
    let Some(Value::Number(n)) = err.member("code") else { return Err("missing error code".to_owned()) };
    n.parse::<i64>().map_err(|e| e.to_string())
}

fn as_str(v: Option<&Value>) -> Result<&str, String> {
    match v {
        Some(Value::String(s)) => Ok(s),
        other => Err(format!("expected string, got {other:?}")),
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

fn set_info(rpc: &mut JsonRpc, session: &mut Session, name: &str) -> Result<(), String> {
    let params = format!(r#"{{"name":{},"description":"","tags":[],"color":""}}"#, quote(name));
    let _ = result_of(&call(rpc, session, "performance.setInfo", &params)?)?;
    Ok(())
}

fn save_to_dir(rpc: &mut JsonRpc, session: &mut Session, dir: &Path) -> Result<(), String> {
    let params = format!(r#"{{"directory":{}}}"#, quote(&dir.to_string_lossy()));
    let _ = result_of(&call(rpc, session, "performance.save", &params)?)?;
    Ok(())
}

fn add_part(rpc: &mut JsonRpc, session: &mut Session, name: &str) -> Result<(), String> {
    let params = format!(r#"{{"name":{},"input":{{"kind":"notes","port":0,"zones":[],"devices":[]}}}}"#, quote(name));
    let _ = result_of(&call(rpc, session, "parts.add", &params)?)?;
    Ok(())
}

fn add_scene(rpc: &mut JsonRpc, session: &mut Session, name: &str) -> Result<(), String> {
    let params = format!(r#"{{"name":{}}}"#, quote(name));
    let _ = result_of(&call(rpc, session, "scenes.add", &params)?)?;
    Ok(())
}

fn bool_list(v: Option<&Value>) -> Result<Vec<bool>, String> {
    as_array(v)?.iter().map(|x| as_bool(Some(x))).collect()
}

#[test]
fn audition_lifecycle_and_errors() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().map_err(|_| "lock poisoned")?;
    let home = TempHome::new("audition")?;
    let mut session = Session::new(48_000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // Idle state.
    let idle = call(&mut rpc, &mut session, "audition.get", "{}")?;
    let r = result_of(&idle)?;
    assert_eq!(as_str(r.member("id"))?, "");
    assert_eq!(as_str(r.member("kind"))?, "");
    assert_eq!(r.member("part"), Some(&Value::Number("0".to_owned())));

    // Error cases when idle.
    assert_eq!(error_code(&call(&mut rpc, &mut session, "audition.start", r#"{"id":"missing"}"#)?)?, -32602);
    assert_eq!(error_code(&call(&mut rpc, &mut session, "audition.switch", r#"{"side":"c"}"#)?)?, -32602);
    assert_eq!(error_code(&call(&mut rpc, &mut session, "audition.switch", r#"{"side":"a"}"#)?)?, -32602);

    // Enable last.json tracking.
    let _ = result_of(&call(&mut rpc, &mut session, "performance.reopen", "{}")?)?;

    // Save Performance A (100 BPM) and B (140 BPM) into the library.
    set_info(&mut rpc, &mut session, "Alpha")?;
    session.set_tempo(100.0)?;
    let _id_a = as_str(result_of(&call(&mut rpc, &mut session, "library.save", r#"{"name":"Alpha","new":true}"#)?)?.member("id"))?.to_owned();

    set_info(&mut rpc, &mut session, "Beta")?;
    session.set_tempo(140.0)?;
    let id_b = as_str(result_of(&call(&mut rpc, &mut session, "library.save", r#"{"name":"Beta","new":true}"#)?)?.member("id"))?.to_owned();

    // Reopen Alpha so it is the active saved Performance.
    let _ = result_of(&call(&mut rpc, &mut session, "library.load", &format!(r#"{{"id":{}}}"#, quote(&_id_a)))?)?;
    assert_eq!(session.performance_info().name, "Alpha");

    // Start audition of Beta; discard (keep: false) restores Alpha.
    let _ = result_of(&call(&mut rpc, &mut session, "audition.start", &format!(r#"{{"id":{}}}"#, quote(&id_b)))?)?;
    let active = call(&mut rpc, &mut session, "audition.get", "{}")?;
    let ar = result_of(&active)?;
    assert_eq!(as_str(ar.member("id"))?, id_b);
    assert_eq!(as_str(ar.member("kind"))?, "performance");
    assert_eq!(session.performance_info().name, "Beta");
    assert!(!session.unsaved());
    assert_eq!(error_code(&call(&mut rpc, &mut session, "audition.switch", r#"{"side":"a"}"#)?)?, -32602);

    let _ = result_of(&call(&mut rpc, &mut session, "audition.stop", r#"{"keep":false}"#)?)?;
    assert_eq!(session.performance_info().name, "Alpha");
    assert_eq!(as_str(result_of(&call(&mut rpc, &mut session, "audition.get", "{}")?)?.member("id"))?, "");

    // Start audition of Beta; keep (keep: true) keeps Beta and records last.json.
    let _ = result_of(&call(&mut rpc, &mut session, "audition.start", &format!(r#"{{"id":{}}}"#, quote(&id_b)))?)?;
    let _ = result_of(&call(&mut rpc, &mut session, "audition.stop", r#"{"keep":true}"#)?)?;
    assert_eq!(session.performance_info().name, "Beta");
    assert_eq!(as_str(result_of(&call(&mut rpc, &mut session, "audition.get", "{}")?)?.member("id"))?, "");
    let last = fs::read_to_string(home.path.join("library").join("last.json")).map_err(|e| e.to_string())?;
    assert!(last.contains(&id_b), "last.json should record kept audition ID: {last}");

    // Version comparison is wired: a plugin the Performance does not play is refused and rolls back cleanly.
    let cmp_params = format!(r#"{{"id":{},"versions":[{{"format":"clap","id":"x","from":"1.0","to":"2.0"}}]}}"#, quote(&_id_a));
    assert_eq!(error_code(&call(&mut rpc, &mut session, "audition.start", &cmp_params)?)?, -32602);
    assert_eq!(as_str(result_of(&call(&mut rpc, &mut session, "audition.get", "{}")?)?.member("id"))?, "");
    Ok(())
}

fn library_save(rpc: &mut JsonRpc, s: &mut Session, name: &str, new: bool) -> Result<String, String> {
    let reply = call(rpc, s, "library.save", &format!(r#"{{"name":{},"new":{new}}}"#, quote(name)))?;
    Ok(as_str(result_of(&reply)?.member("id"))?.to_owned())
}
fn unsaved(rpc: &mut JsonRpc, s: &mut Session) -> Result<bool, String> {
    as_bool(result_of(&call(rpc, s, "performance.info", "{}")?)?.member("unsaved"))
}

/// #888: a save while a Sound is tried writes it into the open Performance's files, so what stopping puts back is unsaved.
#[test]
fn a_save_while_a_sound_is_tried_leaves_what_is_put_back_unsaved() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().map_err(|_| "lock poisoned")?;
    let _home = TempHome::new("save-sound")?;
    let mut s = Session::new(48_000.0, 256)?;
    let mut rpc = JsonRpc::new();
    add_part(&mut rpc, &mut s, "Keys")?;
    s.commit()?;
    let part = s.parts().first().ok_or("no part")?.id;
    let sound = s.save_part_as_sound(part, "Tried", true)?.id;
    let _ = library_save(&mut rpc, &mut s, "Open", true)?;
    let start = format!(r#"{{"id":{},"part":{part}}}"#, quote(&sound));

    let _ = result_of(&call(&mut rpc, &mut s, "audition.start", &start)?)?;
    let _ = result_of(&call(&mut rpc, &mut s, "audition.stop", "{}")?)?;
    assert!(!unsaved(&mut rpc, &mut s)?, "nothing saved meanwhile: as it was");

    let _ = result_of(&call(&mut rpc, &mut s, "audition.start", &start)?)?;
    let _ = library_save(&mut rpc, &mut s, "", false)?;
    let _ = result_of(&call(&mut rpc, &mut s, "audition.stop", "{}")?)?;
    assert!(unsaved(&mut rpc, &mut s)?, "its files hold the Sound tried");
    let _ = library_save(&mut rpc, &mut s, "", false)?;
    assert!(!unsaved(&mut rpc, &mut s)?);

    let _ = result_of(&call(&mut rpc, &mut s, "audition.start", &start)?)?;
    let _ = library_save(&mut rpc, &mut s, "", false)?;
    let _ = result_of(&call(&mut rpc, &mut s, "audition.stop", r#"{"keep":true}"#)?)?;
    assert!(!unsaved(&mut rpc, &mut s)?, "kept: what is open is what was saved");
    Ok(())
}

/// #888: a save while a Performance is tried goes to the tried one's own entry; stopping puts the open one back with its own
/// files, which performance.reload and the next start read.
#[test]
fn a_save_while_a_performance_is_tried_leaves_the_open_one_its_files() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().map_err(|_| "lock poisoned")?;
    let home = TempHome::new("save-performance")?;
    let mut s = Session::new(48_000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let _ = result_of(&call(&mut rpc, &mut s, "performance.reopen", "{}")?)?;
    let tried = library_save(&mut rpc, &mut s, "Tried", true)?;
    let open = library_save(&mut rpc, &mut s, "Open", true)?;
    let start = |id: &str| format!(r#"{{"id":{}}}"#, quote(id));

    let _ = result_of(&call(&mut rpc, &mut s, "audition.start", &start(&tried))?)?;
    add_scene(&mut rpc, &mut s, "Edited while tried")?;
    assert_eq!(library_save(&mut rpc, &mut s, "", false)?, tried, "the edits go with the tried item");
    let _ = result_of(&call(&mut rpc, &mut s, "audition.stop", "{}")?)?;
    assert_eq!(s.performance_info().name, "Open");
    assert!(!unsaved(&mut rpc, &mut s)?, "its own files are as they were");
    let last = fs::read_to_string(home.path.join("library").join("last.json")).map_err(|e| e.to_string())?;
    assert!(last.contains(&open), "the next start opens it: {last}");
    let _ = result_of(&call(&mut rpc, &mut s, "performance.reload", "{}")?)?;
    assert_eq!(s.performance_info().name, "Open", "a reload reads its own files");

    // The open one tried over itself: the save wrote its own files.
    let _ = result_of(&call(&mut rpc, &mut s, "audition.start", &start(&open))?)?;
    add_scene(&mut rpc, &mut s, "Edited while tried")?;
    let _ = library_save(&mut rpc, &mut s, "", false)?;
    let _ = result_of(&call(&mut rpc, &mut s, "audition.stop", "{}")?)?;
    assert!(unsaved(&mut rpc, &mut s)?, "its files hold what was tried");
    Ok(())
}

/// The part names `graph.get` answers with `saved`.
fn saved_names(rpc: &mut JsonRpc, session: &mut Session) -> Result<Vec<String>, String> {
    let reply = call(rpc, session, "graph.get", r#"{"saved":true}"#)?;
    let r = result_of(&reply)?;
    let _ = (as_array(r.member("wires"))?, as_array(r.member("disabled"))?);
    as_array(r.member("parts"))?.iter().map(|p| as_str(p.member("name")).map(str::to_owned)).collect()
}

// What an edited mark differs from (#531): an edit leaves it, a save and an open move it, an audition taken back brings it back.
#[test]
fn graph_get_saved_is_the_graph_as_last_saved_or_opened() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().map_err(|_| "lock poisoned")?;
    let home = TempHome::new("savedgraph")?;
    let mut s = Session::new(48_000.0, 256)?;
    let mut rpc = JsonRpc::new();
    assert_eq!(saved_names(&mut rpc, &mut s)?, [""; 0]);

    add_part(&mut rpc, &mut s, "Keys")?;
    assert_eq!(saved_names(&mut rpc, &mut s)?, [""; 0]);
    let _ = result_of(&call(&mut rpc, &mut s, "graph.commit", "{}")?)?;
    save_to_dir(&mut rpc, &mut s, &home.path.join("One.operf"))?;
    assert_eq!(saved_names(&mut rpc, &mut s)?, ["Keys"]);

    let live = call(&mut rpc, &mut s, "graph.get", r#"{"saved":false}"#)?;
    let part = as_array(result_of(&live)?.member("parts"))?.first().and_then(|p| p.member("id")).cloned();
    let Some(Value::Number(id)) = part else { return Err("no part ID".to_owned()) };
    let _ = result_of(&call(&mut rpc, &mut s, "parts.name", &format!(r#"{{"part":{id},"name":"Organ"}}"#))?)?;
    assert_eq!(saved_names(&mut rpc, &mut s)?, ["Keys"]);
    let _ = result_of(&call(&mut rpc, &mut s, "graph.commit", "{}")?)?;
    let beta = as_str(result_of(&call(&mut rpc, &mut s, "library.save", r#"{"name":"Beta","new":true}"#)?)?.member("id"))?.to_owned();
    assert_eq!(saved_names(&mut rpc, &mut s)?, ["Organ"]);

    let _ = result_of(&call(&mut rpc, &mut s, "performance.load", &format!(r#"{{"directory":{}}}"#, quote(&home.path.join("One.operf").to_string_lossy())))?)?;
    assert_eq!(saved_names(&mut rpc, &mut s)?, ["Keys"]);
    let _ = result_of(&call(&mut rpc, &mut s, "audition.start", &format!(r#"{{"id":{}}}"#, quote(&beta)))?)?;
    assert_eq!(saved_names(&mut rpc, &mut s)?, ["Organ"]);
    let _ = result_of(&call(&mut rpc, &mut s, "audition.stop", r#"{"keep":false}"#)?)?;
    assert_eq!(saved_names(&mut rpc, &mut s)?, ["Keys"]);

    assert_eq!(error_code(&call(&mut rpc, &mut s, "graph.get", r#"{"saved":1}"#)?)?, -32602);
    Ok(())
}

#[test]
fn performance_reopen_roundtrip_and_missing_corrupt() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().map_err(|_| "lock poisoned")?;
    let home = TempHome::new("reopen")?;
    let last_file = home.path.join("library").join("last.json");

    // 1. Missing last.json -> empty notice.
    {
        let mut s = Session::new(48_000.0, 256)?;
        let mut rpc = JsonRpc::new();
        assert_eq!(as_str(result_of(&call(&mut rpc, &mut s, "performance.reopen", "{}")?)?.member("notice"))?, "");
    }

    // 2. Corrupt last.json -> empty notice (no panic).
    fs::create_dir_all(home.path.join("library")).map_err(|e| e.to_string())?;
    fs::write(&last_file, b"{corrupt json").map_err(|e| e.to_string())?;
    {
        let mut s = Session::new(48_000.0, 256)?;
        let mut rpc = JsonRpc::new();
        assert_eq!(as_str(result_of(&call(&mut rpc, &mut s, "performance.reopen", "{}")?)?.member("notice"))?, "");
    }

    // 3. Round-trip: reopen enables last.json, save writes it, fresh session reopens it.
    let perf_dir = home.path.join("Saved.operf");
    {
        let mut s = Session::new(48_000.0, 256)?;
        let mut rpc = JsonRpc::new();
        let _ = result_of(&call(&mut rpc, &mut s, "performance.reopen", "{}")?)?;
        set_info(&mut rpc, &mut s, "Remembered")?;
        save_to_dir(&mut rpc, &mut s, &perf_dir)?;
    }
    assert!(last_file.is_file(), "last.json should be written after reopen + save");
    {
        let mut s = Session::new(48_000.0, 256)?;
        let mut rpc = JsonRpc::new();
        assert_eq!(as_str(result_of(&call(&mut rpc, &mut s, "performance.reopen", "{}")?)?.member("notice"))?, "");
        assert_eq!(s.performance_info().name, "Remembered");
        // Second reopen in same session is a no-op.
        set_info(&mut rpc, &mut s, "Changed")?;
        assert_eq!(as_str(result_of(&call(&mut rpc, &mut s, "performance.reopen", "{}")?)?.member("notice"))?, "");
        assert_eq!(s.performance_info().name, "Changed");
    }

    // 4. Already-opened session does not reopen last.json.
    {
        let mut s = Session::new(48_000.0, 256)?;
        let mut rpc = JsonRpc::new();
        set_info(&mut rpc, &mut s, "Fresh")?;
        save_to_dir(&mut rpc, &mut s, &home.path.join("Fresh.operf"))?;
        assert_eq!(as_str(result_of(&call(&mut rpc, &mut s, "performance.reopen", "{}")?)?.member("notice"))?, "");
        assert_eq!(s.performance_info().name, "Fresh");
    }

    // 5. Missing target folder -> user-facing notice and refused_loads increment.
    fs::remove_dir_all(&perf_dir).map_err(|e| e.to_string())?;
    {
        let mut s = Session::new(48_000.0, 256)?;
        let mut rpc = JsonRpc::new();
        let reply = call(&mut rpc, &mut s, "performance.reopen", "{}")?;
        let notice = as_str(result_of(&reply)?.member("notice"))?;
        assert!(notice.contains("Saved.operf") && notice.contains("no longer there"), "unexpected notice: {notice}");
        let status = s.session_status();
        assert_eq!(status.refused_loads, 1);
        assert_eq!(status.notices.len(), 1);
    }
    Ok(())
}

#[test]
fn performance_contents_export_and_import() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().map_err(|_| "lock poisoned")?;
    let home = TempHome::new("impexp")?;
    let mut s = Session::new(48_000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // Build Performance with 2 parts and 1 scene, save it, and export it.
    set_info(&mut rpc, &mut s, "Source")?;
    add_part(&mut rpc, &mut s, "Lead")?;
    add_part(&mut rpc, &mut s, "Pad")?;
    add_scene(&mut rpc, &mut s, "Chorus")?;
    let _ = result_of(&call(&mut rpc, &mut s, "graph.commit", "{}")?)?;
    let src_dir = home.path.join("Source.operf");
    save_to_dir(&mut rpc, &mut s, &src_dir)?;

    // performance.contents.
    let contents = call(&mut rpc, &mut s, "performance.contents", &format!(r#"{{"directory":{}}}"#, quote(&src_dir.to_string_lossy())))?;
    let cr = result_of(&contents)?;
    let parts = as_array(cr.member("parts"))?;
    let scenes = as_array(cr.member("scenes"))?;
    assert_eq!(parts.len(), 2);
    assert_eq!(as_str(parts.first().and_then(|p| p.member("name")))?, "Lead");
    assert!(!as_bool(parts.first().and_then(|p| p.member("bus")))?);
    assert_eq!(scenes.len(), 1);
    assert_eq!(as_str(scenes.first().and_then(|sc| sc.member("name")))?, "Chorus");

    // performance.export produces a valid format-4 .olib and rejects overwriting/empty file.
    let archive = home.path.join("Source.olib");
    let exp = call(&mut rpc, &mut s, "performance.export", &format!(r#"{{"file":{}}}"#, quote(&archive.to_string_lossy())))?;
    assert!(as_bool(result_of(&exp)?.member("exported"))?);
    let container = Container::open(&archive).map_err(|e| format!("Container::open: {e:?}"))?;
    let manifest = Manifest::parse(container.manifest()).map_err(|e| format!("Manifest::parse: {e:?}"))?;
    assert_eq!(manifest.name, "Source");
    assert_eq!(error_code(&call(&mut rpc, &mut s, "performance.export", &format!(r#"{{"file":{}}}"#, quote(&archive.to_string_lossy())))?)?, -32005);
    assert_eq!(error_code(&call(&mut rpc, &mut s, "performance.export", r#"{"file":""}"#)?)?, -32005);

    // performance.import whole into a fresh session with a colliding scene name, then undo.
    let mut dst = Session::new(48_000.0, 256)?;
    add_scene(&mut rpc, &mut dst, "Chorus")?;
    let imp = call(&mut rpc, &mut dst, "performance.import", &format!(r#"{{"directory":{}}}"#, quote(&src_dir.to_string_lossy())))?;
    let ir = result_of(&imp)?;
    assert_eq!(as_array(ir.member("parts"))?.len(), 2);
    let notes = as_array(ir.member("notes"))?;
    assert!(notes.iter().any(|n| as_str(Some(n)).is_ok_and(|t| t.contains("Chorus 2"))), "expected rename note: {notes:?}");
    let _ = result_of(&call(&mut rpc, &mut dst, "edit.undo", "{}")?)?;
    assert_eq!(as_array(result_of(&call(&mut rpc, &mut dst, "graph.get", "{}")?)?.member("parts"))?.len(), 0);

    // Partial import validation: missing scene when source has scenes, or missing part.
    let bad_partial = format!(r#"{{"directory":{},"parts":[1]}}"#, quote(&src_dir.to_string_lossy()));
    assert_eq!(error_code(&call(&mut rpc, &mut dst, "performance.import", &bad_partial)?)?, -32005);
    let bad_part = format!(r#"{{"directory":{},"parts":[99],"scenes":[1]}}"#, quote(&src_dir.to_string_lossy()));
    assert_eq!(error_code(&call(&mut rpc, &mut dst, "performance.import", &bad_part)?)?, -32005);

    // Valid partial import: 1 part + 1 scene.
    let ok_partial = format!(r#"{{"directory":{},"parts":[1],"scenes":[1]}}"#, quote(&src_dir.to_string_lossy()));
    let pr = call(&mut rpc, &mut dst, "performance.import", &ok_partial)?;
    assert_eq!(as_array(result_of(&pr)?.member("parts"))?.len(), 1);

    // Hostile input: empty/NUL directory and symlink escape inside source directory.
    assert_eq!(error_code(&call(&mut rpc, &mut dst, "performance.import", r#"{"directory":""}"#)?)?, -32005);
    assert_eq!(error_code(&call(&mut rpc, &mut dst, "performance.import", r#"{"directory":"a/../../nonexistent"}"#)?)?, -32005);
    assert_eq!(error_code(&call(&mut rpc, &mut dst, "performance.contents", r#"{"directory":""}"#)?)?, -32005);
    #[cfg(unix)]
    {
        let outside = home.path.join("outside.txt");
        fs::write(&outside, b"secret").map_err(|e| e.to_string())?;
        std::os::unix::fs::symlink(&outside, src_dir.join("escape")).map_err(|e| e.to_string())?;
        let sym_err = call(&mut rpc, &mut dst, "performance.import", &format!(r#"{{"directory":{}}}"#, quote(&src_dir.to_string_lossy())))?;
        assert_eq!(error_code(&sym_err)?, -32005);
    }
    Ok(())
}

#[test]
fn performance_prepare_and_warmth() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().map_err(|_| "lock poisoned")?;
    let home = TempHome::new("prepare")?;
    let mut s = Session::new(48_000.0, 256)?;
    let mut rpc = JsonRpc::new();

    let dir_a = home.path.join("A.operf");
    let dir_b = home.path.join("B.operf");
    set_info(&mut rpc, &mut s, "A")?;
    save_to_dir(&mut rpc, &mut s, &dir_a)?;
    set_info(&mut rpc, &mut s, "B")?;
    save_to_dir(&mut rpc, &mut s, &dir_b)?;

    let mut s2 = Session::new(48_000.0, 256)?;
    let qa = quote(&dir_a.to_string_lossy());
    let qb = quote(&dir_b.to_string_lossy());

    // Initially neither is warm.
    assert_eq!(bool_list(result_of(&call(&mut rpc, &mut s2, "performance.warmth", &format!(r#"{{"directories":[{qa},{qb}]}}"#))?)?.member("warm"))?, vec![false, false]);

    // Single prepare.
    assert!(as_bool(result_of(&call(&mut rpc, &mut s2, "performance.prepare", &format!(r#"{{"directory":{qa}}}"#))?)?.member("prepared"))?);
    assert_eq!(bool_list(result_of(&call(&mut rpc, &mut s2, "performance.warmth", &format!(r#"{{"directories":[{qa},{qb}]}}"#))?)?.member("warm"))?, vec![true, false]);
    let ms = s2.memory_state();
    assert!(ms.next_prepared && ms.next_committed);

    // Multi prepare.
    let multi = call(&mut rpc, &mut s2, "performance.prepare", &format!(r#"{{"directories":[{qa},{qb}]}}"#))?;
    let mr = result_of(&multi)?;
    assert!(as_bool(mr.member("prepared"))?);
    assert_eq!(bool_list(mr.member("held"))?, vec![true, true]);
    assert_eq!(bool_list(result_of(&call(&mut rpc, &mut s2, "performance.warmth", &format!(r#"{{"directories":[{qa},{qb}]}}"#))?)?.member("warm"))?, vec![true, true]);

    // Touching A/performance.json invalidates its warmth.
    thread::sleep(Duration::from_millis(20));
    let doc_a = dir_a.join("performance.json");
    let bytes = fs::read(&doc_a).map_err(|e| e.to_string())?;
    fs::write(&doc_a, &bytes).map_err(|e| e.to_string())?;
    assert_eq!(bool_list(result_of(&call(&mut rpc, &mut s2, "performance.warmth", &format!(r#"{{"directories":[{qa},{qb}]}}"#))?)?.member("warm"))?, vec![false, true]);

    // Clearing via empty directory drops everything.
    assert!(!as_bool(result_of(&call(&mut rpc, &mut s2, "performance.prepare", r#"{"directory":""}"#)?)?.member("prepared"))?);
    assert_eq!(bool_list(result_of(&call(&mut rpc, &mut s2, "performance.warmth", &format!(r#"{{"directories":[{qa},{qb}]}}"#))?)?.member("warm"))?, vec![false, false]);
    assert!(!s2.memory_state().next_prepared);

    // Empty `directories` array is rejected (-32602).
    assert_eq!(error_code(&call(&mut rpc, &mut s2, "performance.prepare", r#"{"directories":[]}"#)?)?, -32602);
    assert_eq!(error_code(&call(&mut rpc, &mut s2, "performance.warmth", r#"{"directories":[]}"#)?)?, -32602);

    // Loading a prepared Performance consumes prepared and keeps it warm as the open one.
    assert!(as_bool(result_of(&call(&mut rpc, &mut s2, "performance.prepare", &format!(r#"{{"directory":{qa}}}"#))?)?.member("prepared"))?);
    let _ = result_of(&call(&mut rpc, &mut s2, "performance.load", &format!(r#"{{"directory":{qa}}}"#))?)?;
    assert!(!s2.memory_state().next_prepared);
    assert_eq!(bool_list(result_of(&call(&mut rpc, &mut s2, "performance.warmth", &format!(r#"{{"directories":[{qa}]}}"#))?)?.member("warm"))?, vec![true]);
    Ok(())
}

#[test]
fn import_rejects_a_self_parameter_mapping() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().map_err(|_| "lock poisoned")?;
    let home = TempHome::new("self-map")?;
    let dir = home.path.join("SelfMap.operf");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let doc = r#"{"format":"oscairn.performance","version":14,"info":{"id":"0123456789abcdef","name":"SelfMap","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null},"libraries":[],"dependencies":{"items":[]},"transport":{"tempo":120,"clockSource":"internal"},"audioInputs":[],"audioOutputs":[{"id":0,"channels":2,"flags":0}],"nodes":[{"key":"node-000001","name":"Synth","plugin":{"format":"clap","id":"org.test.missing","version":"1","pathHint":"/nonexistent/org.test.missing.clap"},"engine":"node-000001","inputs":[],"outputs":[{"id":0,"channels":2,"flags":0}],"noteInputs":0,"noteOutputs":0,"assets":[],"enabled":true,"sound":null}],"wires":[],"parts":[],"mappings":[{"from":"node-000001","lane":0,"to":"node-000001","param":0}],"pads":{"bank":0,"banks":[[],[],[],[],[],[],[],[]]},"key":{"root":0,"scale":[0,2,4,5,7,9,11]},"master":{"level":1,"pan":0},"scenes":[],"sceneUntouched":[],"scene":0,"controls":[],"assignments":[],"lock":{"plugins":[]}}"#;
    fs::write(dir.join("performance.json"), doc).map_err(|e| e.to_string())?;
    let mut session = Session::new(48_000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let reply = call(&mut rpc, &mut session, "performance.import", &format!(r#"{{"directory":{}}}"#, quote(&dir.to_string_lossy())))?;
    assert_eq!(error_code(&reply)?, -32005);
    let message = as_str(reply.member("error").and_then(|e| e.member("message")))?;
    assert!(message.contains("two different nodes"), "{message}");
    Ok(())
}
