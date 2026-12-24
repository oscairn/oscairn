// SPDX-License-Identifier: AGPL-3.0-or-later
//! plugin_failures.cpp on the Rust Session: a plugin whose worker fails is named in the session's status and the
//! protocol's, with why it is silent, beside what a healthy one uses (RFC 0010); a worker's plugin lists its presets through
//! the scan helper, off the caller's thread (RFC 0005); and its worker is held to the memory it declares, through a plugin's
//! own restart, a state load and its effect contexts (RFC 0025).
//! The C++ test's Linux checks of the worker process itself (locked memory, its out-of-memory order, transparent huge pages,
//! its cgroup) are the engine core's: the Session adds nothing to them.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::JsonRpc;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::{load_in_worker, placement_policy, set_placement_policy};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MEMORY: &str = "org.kick.test.memory";
const MIB: u64 = 1 << 20;

/// An environment setting of the fixture's, for the plugins loaded while it lives.
struct Setting(&'static str);
impl Setting {
    fn new(name: &'static str, value: &str) -> Setting {
        std::env::set_var(name, value);
        Setting(name)
    }
}
impl Drop for Setting {
    fn drop(&mut self) {
        std::env::remove_var(self.0);
    }
}
fn host(s: &Rig, n: u32) -> Res<Arc<Host>> {
    s.graph().node(n).map(|x| x.host.clone()).ok_or_else(|| format!("no node {n}"))
}
/// The memory fixture in a Session of its own, heard.
fn memory(fixture: &str) -> Res<(Rig, u32, Arc<Host>)> {
    let mut s = session(FRAMES)?;
    let n = s.add("memory", fixture, MEMORY)?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    let h = host(&s, n)?;
    Ok((s, n, h))
}
fn shared(h: &Host) -> u64 {
    h.declared_memory().map_or(0, |m| m.shared_bytes)
}
/// `node` moved to its big mode (gain .95), which restarts the plugin itself; true once it declares the mode's 201 MiB.
fn to_big_mode(s: &mut Rig, node: u32) -> Res<bool> {
    let h = host(s, node)?;
    s.set_parameter(node, 7, 0.95)?;
    let big = until(s, FRAMES, Duration::from_secs(10), |s| shared(&h) > 100 * MIB || !failures(s).is_empty())?;
    until(s, FRAMES, Duration::from_millis(100), |_| false)?; // the supervisor's samples since
    Ok(big && shared(&h) == 201 * MIB)
}

#[test]
fn a_failed_plugin_is_named() -> Res {
    let Some([crash, normal, worker]) = fixtures(["OSCAIRN_TEST_CRASH", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("failures")?;
    place(&worker, 0);
    let mut s = session(FRAMES)?;
    assert!(s.session_status().failures.is_empty(), "no failures at first");
    let (crashy, healthy) = (s.add("crashy", &crash, "org.kick.test.midi")?, s.add("healthy", &normal, "org.kick.test.midi")?);
    for n in [crashy, healthy] {
        s.connect_notes(GRAPH_INPUT, n)?;
        s.connect_audio(n, GRAPH_OUTPUT)?;
    }
    s.commit()?;
    // Its worker crashes on every block; it is restarted three times, then given up.
    until(&mut s, FRAMES, Duration::from_secs(20), |s| failures(s).contains("not restarted"))?;
    // The supervisors read what a worker uses every 100 ms.
    let used = until(&mut s, FRAMES, Duration::from_secs(5), |s| s.session_status().workers.iter().any(|w| w.node == healthy && w.name == "healthy" && w.cpu > 0.0 && w.memory > 0))?;
    assert!(used, "the healthy plugin's worker reports its CPU time and memory: {:?}", s.session_status().workers);
    let failed = s.session_status().failures;
    assert!(
        matches!(failed.as_slice(), [f] if f.node == crashy && f.name == "crashy" && f.reason.contains("crashed") && f.reason.contains("not restarted")),
        "the failed plugin is named with its reason: {failed:?}"
    );
    let reply = ask(&mut JsonRpc::new(), &mut s, "session.status", "{}");
    assert!(reply.contains(&format!(r#""failures":[{{"node":{crashy},"name":"crashy","reason":"Plugin worker crashed"#)), "and in the protocol's status: {reply}");
    assert!(reply.contains(r#""workers":["#) && reply.contains(&format!(r#"{{"node":{healthy},"name":"healthy","cpu":"#)), "which lists the workers' usage: {reply}");
    Ok(())
}

const LISTING: &str = "Presets are being listed; ask again";
/// A node's presets once their listing, which runs off this thread, is in.
fn presets(rpc: &mut JsonRpc, s: &mut Rig, node: &str) -> Res<String> {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let reply = ask(rpc, s, "presets.list", &format!(r#"{{"node":"{node}"}}"#));
        if !reply.contains(LISTING) || Instant::now() > end {
            return Ok(reply);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
#[cfg(unix)] // a bundle copied as one file
#[test]
fn presets_come_from_the_scan_helper() -> Res {
    let Some([normal, worker, scan]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_SCAN"]) else { return Ok(()) };
    let home = Home::new("failures-presets")?;
    place(&worker, 0);
    let helper = |path: &str| {
        let mut policy = placement_policy();
        policy.scan = path.into();
        set_placement_policy(policy);
    };
    let mut rpc = JsonRpc::new();
    let mut s = session(FRAMES)?;
    s.add("listed", &normal, "org.kick.test.midi")?;
    s.commit()?;
    helper("");
    let none = presets(&mut rpc, &mut s, "listed")?;
    assert!(none.contains("\"error\"") && none.contains("no plugin scan helper"), "without a helper it lists none, saying why: {none}");
    helper("/nonexistent/oscairn-plugin-scan");
    let unlaunched = presets(&mut rpc, &mut s, "listed")?;
    assert!(unlaunched.contains("Cannot launch"), "a helper that cannot start says so: {unlaunched}");
    helper(&scan);
    let some = presets(&mut rpc, &mut s, "listed")?;
    assert!(some.contains(r#""name":"Quiet""#) && some.contains(r#""name":"Bright""#), "with one they come from it, the failed start not kept: {some}");

    // A hung provider is asked once: the helper's timeout, then the failure is kept for that binary.
    let (copy, log) = (home.path("hung.clap"), home.path("asked"));
    if std::path::Path::new(&normal).is_dir() {
        std::process::Command::new("cp").args(["-R", &normal, &copy]).status().map_err(|e| e.to_string())?;
    } else {
        std::fs::copy(&normal, &copy).map_err(|e| e.to_string())?;
    }
    let mut folders = s.bundled_plugins().to_vec();
    folders.push(home.0.clone());
    s.set_bundled_plugins(folders);
    s.add("hung", &copy, "org.kick.test.midi")?;
    s.commit()?;
    let settings = (Setting::new("KICK_FIXTURE_PRESETS_HANG", "1"), Setting::new("KICK_FIXTURE_PRESETS_LOG", &log));
    let began = Instant::now();
    let pending = ask(&mut rpc, &mut s, "presets.list", r#"{"node":"hung"}"#);
    assert!(began.elapsed() < Duration::from_secs(1) && pending.contains(LISTING), "a listing under way answers at once that it is: {:?}, {pending}", began.elapsed());
    for _ in 0..3 {
        let why = presets(&mut rpc, &mut s, "hung")?;
        assert!(why.contains("Presets not listed: Plugin scan timed out"), "each listing says why: {why}");
    }
    drop(settings);
    let asked = std::fs::read_to_string(&log).map_err(|e| e.to_string())?.lines().count();
    assert!(asked == 1 && began.elapsed() < Duration::from_secs(25), "asked once for four listings: {asked} times, {:?}", began.elapsed());
    Ok(())
}

#[test]
fn a_worker_is_held_to_its_declared_memory() -> Res {
    let Some([normal, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("failures-declared")?;
    place(&worker, 0);
    let (mut honest, _, h) = memory(&normal)?;
    let m = h.declared_memory().ok_or("a worker's plugin declares its memory")?;
    assert_eq!((m.shared_bytes, m.context_bytes), (MIB, 8 * MIB));
    // Refused in its worker before it activates; and a declaration no worker could hold is not taken as its limit.
    let refused = |room: u64, limit: u64| {
        let mut policy = placement_policy();
        policy.memory_limit = limit;
        load_in_worker(&policy, &normal, MEMORY, 48000.0, FRAMES as u32, false, room, None).err().map(|f| f.message).unwrap_or_default()
    };
    let why = refused(4 * MIB, 4 << 30);
    assert!(why.contains("9 MiB of memory where 4 MiB is left"), "one declaring more than the room is refused: {why}");
    for (declared, limit) in [("2000000", 0), ("600", 128 * MIB)] {
        let _shared = Setting::new("KICK_FIXTURE_MEMORY_SHARED_MB", declared);
        let why = refused(0, limit);
        assert!(why.contains("Plugin's memory declaration is not credible"), "{declared} MiB under a limit of {limit}: {why}");
    }
    // Declaring 9 MiB and holding 200 more: stopped at the declaration plus the margin, and nothing else is.
    let extra = Setting::new("KICK_FIXTURE_MEMORY_EXTRA_MB", "200");
    let (mut liar, _, _) = memory(&normal)?;
    until(&mut liar, FRAMES, Duration::from_secs(30), |s| failures(s).contains("not restarted"))?;
    drop(extra);
    let why = failures(&liar);
    // In its own cgroup the kernel may stop it first.
    let by_the_kernel = std::env::var_os("OSCAIRN_CGROUP").is_some() && why.contains("Plugin worker crashed (signal 9)");
    assert!((why.contains("Plugin used too much memory") && why.contains("over its limit of 77 MB")) || by_the_kernel, "stopped at the declaration's limit: {why}");
    block(&mut honest, FRAMES)?;
    assert_eq!(failures(&honest), "", "a plugin holding what it declared is not");
    Ok(())
}

/// A plugin that restarts itself into a mode holding far more is not killed for its old declaration, however long it
/// allocates; nor, moved back by a state load, for the memory it just let go.
#[test]
#[cfg_attr(feature = "sanitized", ignore = "a sanitizer's own memory counts against the worker's limit")]
fn a_mode_change_refits_the_limit() -> Res {
    let Some([normal, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("failures-mode")?;
    place(&worker, 0);
    let slow = Setting::new("KICK_FIXTURE_MEMORY_SLOW_MS", "400");
    let (mut s, n, h) = memory(&normal)?;
    drop(slow);
    let big = to_big_mode(&mut s, n)?;
    assert!(big && failures(&s).is_empty(), "the engine reads the declaration again after the plugin's own restart: {} MiB, {}", shared(&h) / MIB, failures(&s));
    let state = home.path("small");
    let (_small, _, small) = memory(&normal)?;
    small.save_state(&state).map_err(|f| f.message)?;
    h.load_state(&state).map_err(|f| format!("a move to a smaller mode: {}", f.message))?;
    until(&mut s, FRAMES, Duration::from_millis(500), |s| !failures(s).is_empty())?;
    assert!(failures(&s).is_empty() && shared(&h) == MIB, "not killed for the memory it just let go: {}", failures(&s));
    Ok(())
}

/// An engine's shared bytes count toward its worker's limit while any node of it lives; and a state load refused leaves its
/// node's declaration known, so a sibling's own restart into a bigger mode still refits the limit.
#[test]
#[cfg_attr(feature = "sanitized", ignore = "a sanitizer's own memory counts against the worker's limit")]
fn contexts_keep_their_engines_memory() -> Res {
    let Some([normal, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("failures-contexts")?;
    place(&worker, 0);
    let _contexts = Setting::new("KICK_FIXTURE_MEMORY_CONTEXTS", "1");
    let state = home.path("context");
    {
        let _shared = Setting::new("KICK_FIXTURE_MEMORY_SHARED_MB", "300");
        let (mut s, root, h) = memory(&normal)?;
        let context = s.add_effect_context("context", root)?;
        s.connect_audio(context, GRAPH_OUTPUT)?;
        s.remove(root, false)?;
        s.commit()?;
        s.clear_history();
        drop(h);
        let gone = until(&mut s, FRAMES, Duration::from_secs(5), |s| s.graph().held_removed() == 0)?;
        assert!(gone, "the instrument goes; its context keeps the engine");
        let c = host(&s, context)?;
        c.save_state(&state).and_then(|()| c.load_state(&state)).map_err(|f| f.message)?;
        until(&mut s, FRAMES, Duration::from_secs(1), |s| !failures(s).is_empty())?;
        assert_eq!(failures(&s), "", "the state load kept the engine's shared bytes in the limit");
    }
    let (mut s, root, h) = memory(&normal)?;
    let context = s.add_effect_context("context", root)?;
    s.connect_audio(context, GRAPH_OUTPUT)?;
    s.commit()?;
    assert!(h.load_state(&home.path("no-such-state")).is_err(), "a state that is not there is refused");
    let big = to_big_mode(&mut s, context)?;
    assert!(big && failures(&s).is_empty(), "the sibling's restart is refit: {}", failures(&s));
    Ok(())
}
