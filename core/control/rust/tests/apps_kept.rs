// SPDX-License-Identifier: AGPL-3.0-or-later
//! Apps kept in memory (issue 360), as apps_kept.cpp: an app reserves itself while it works and the player locks one; at a
//! Performance switch unreserved, unlocked apps go first (told before they do), reserved and locked ones never, and a switch that
//! cannot fit beside them even with the outgoing Performance gone is refused, naming them, the old one staying. The memory effect
//! of the fixture stands in for plugins (1 MiB shared and its gain times 16 MiB): A two at .5 (18 MiB), C four at .9 (61.6 MiB).
//! The callback that tells an app has no way back into the Session, so that the app still runs and its memory still counts at
//! the moment it is told (the C++ test's check from inside the callback) is not checked here.
#![allow(clippy::indexing_slicing)] // the tests index what they have just checked the size of
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::session::{AppMemory, Budget, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::Session;
use oscairn_engine_core::graph::Port;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;
const FRAMES_PER_BLOCK: usize = 64;
const MEMORY: &str = "org.kick.test.memory";

fn running(s: &Session, app: &str) -> bool {
    s.memory_state().running.iter().any(|a| a.app == app)
}
/// The recent apps, the most recent first, one let go marked: "keep free*".
fn recent(s: &Session) -> String {
    s.memory_state().recent.iter().map(|a| format!("{}{}", a.app, if a.let_go { "*" } else { "" })).collect::<Vec<_>>().join(" ")
}
/// The Performance's own nodes, not the old one's ringing out.
fn named(s: &Session) -> usize {
    s.graph().nodes().filter(|(id, _)| s.node_name(*id).is_some()).count()
}
fn refusal(result: Res) -> String {
    result.err().unwrap_or_default()
}
/// A Session of a stereo input and Main, with the fixture's folder for its plugins.
fn rig() -> Res<Rig> {
    let folders = session(FRAMES_PER_BLOCK)?.bundled_plugins().to_vec();
    let ports = vec![Port { id: 0, channels: 2 }];
    let mut s = Session::with_layout(48000.0, FRAMES_PER_BLOCK as u32, ports.clone(), ports)?;
    s.set_bundled_plugins(folders);
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
/// `n` blocks with the stereo input at `level`.
fn play(s: &mut Rig, level: f32, n: usize) -> Res {
    let (input, mut l, mut r) = (vec![level; FRAMES_PER_BLOCK], vec![0f32; FRAMES_PER_BLOCK], vec![0f32; FRAMES_PER_BLOCK]);
    for _ in 0..n {
        s.service()?;
        s.audio.process_with(&[input.as_ptr(), input.as_ptr()], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES_PER_BLOCK as u32, &[], &[], &[]);
    }
    Ok(())
}
fn save(fixture: &str, home: &Home, name: &str, count: usize, gain: f64, through: bool) -> Res<String> {
    let mut s = rig()?;
    for i in 0..count {
        let n = s.add(&format!("{name}{i}"), fixture, MEMORY)?;
        s.set_parameter(n, 7, gain)?;
        if through {
            s.connect_audio(GRAPH_INPUT, n)?; // what is played in goes through it
            s.connect_audio(n, GRAPH_OUTPUT)?;
        }
    }
    s.commit()?;
    play(&mut s, 0.0, 4)?;
    let file = home.path(name);
    s.save_performance(&file)?;
    Ok(file)
}

fn available(home: &Home, mib: u64) -> Res {
    let (new, file) = (home.0.join("meminfo.new"), home.0.join("meminfo"));
    std::fs::write(&new, format!("MemAvailable: {} kB\n", mib << 10)).map_err(|e| e.to_string())?;
    std::fs::rename(&new, &file).map_err(|e| e.to_string())
}

/// The sessions' set-up: A open and apps running. Returns who was told, in order.
struct Start {
    s: Rig,
    told: Arc<Mutex<Vec<String>>>,
}
impl Start {
    fn told(&self) -> Vec<String> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}
/// A 110 MiB device: 20 for the system and a margin of 5, so the share is 85 less what apps reserve; the first Performance open.
fn start(apps: &[(&str, u64)], cap: u64, first: &str) -> Res<Start> {
    let mut s = rig()?;
    s.set_budget(Budget { cpu: 0.9, device: 110 * MIB, system: 20 * MIB, margin: 5 * MIB, app_cap: cap, available: 10 * MIB, ..Budget::default() })?;
    s.load_performance(first, false)?;
    for (app, mib) in apps {
        let launched = s.launch_app(AppMemory { app: (*app).to_owned(), reserve: mib * MIB, ..AppMemory::default() }, false)?;
        assert!(launched.admitted, "{app} launches: {}", launched.reason);
    }
    let told = Arc::new(Mutex::new(Vec::new()));
    let again = Arc::clone(&told);
    s.on_app_let_go(Some(Box::new(move |app| again.lock().unwrap_or_else(PoisonError::into_inner).push(app.to_owned()))));
    Ok(Start { s, told })
}

#[test]
fn apps_are_let_go_for_a_switch_by_what_they_reserve_and_when_they_were_used() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("apps-kept")?;
    place("", 0);
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    let (a, c, m, a2) = (
        save(&fixture, &home, "a", 2, 0.5, false)?,
        save(&fixture, &home, "c", 4, 0.9, false)?,
        save(&fixture, &home, "m", 2, 0.9, false)?,
        save(&fixture, &home, "a2", 2, 0.5, true)?,
    );
    // The system's available memory, as OSCAIRN_MEMINFO says it (set by rename, so a read never sees half a file).
    available(&home, 500)?;
    std::env::set_var("OSCAIRN_MEMINFO", home.0.join("meminfo"));
    // What the fixture's two sizes were measured to hold, under the keys a Session gives them.
    let (half, most) = (MIB + (0.5 * (16 * MIB) as f64) as u64, MIB + (0.9 * (16 * MIB) as f64) as u64);
    {
        let mut s = rig()?;
        s.set_budget(Budget { cpu: 64.0, ..Budget::default() })?;
        for performance in [&a, &c] {
            s.load_performance(performance, false)?;
            play(&mut s, 0.0, 1000)?;
        }
    } // saves what it measured
    let file = home.0.join("home/measurements.json");
    let doc = std::fs::read(&file).ok().and_then(|t| json::parse(&t)).ok_or("no measurements saved")?;
    let Some(Value::Object(all)) = doc.member("plugins") else { return Err("no plugin measured".into()) };
    let keys: Vec<&String> = all.iter().map(|(k, _)| k).collect();
    let entry = |key: &str, memory: u64| format!(r#"{}:{{"cpu":0.001,"rest":0.001,"voice":0,"voices":0,"memory":{memory}}}"#, json::quote(key));
    let key_of = |memory: u64| keys.iter().find(|k| k.ends_with(&format!("#{memory}"))).map(|k| (*k).clone()).ok_or(format!("a key for {memory}: {keys:?}"));
    let (half_key, most_key) = (key_of(half)?, key_of(most)?);
    std::fs::write(&file, format!(r#"{{"version":6,"plugins":{{{},{}}}}}"#, entry(&half_key, half), entry(&most_key, most))).map_err(|e| e.to_string())?;

    // C (61.6 MiB) beside 40 MiB of apps has 45 MiB: it needs the 30 MiB of the unreserved app. That one goes, told first, and
    // the app reserved by itself stays; so does a locked one.
    for lock in [false, true] {
        let mut t = start(&[("free", 30), ("keep", 10)], 25 * MIB, &a)?;
        if lock {
            t.s.lock_app("keep", true)?;
        } else {
            t.s.reserve_app("keep", "playing")?;
        }
        t.s.load_performance(&c, false)?;
        assert_eq!(t.told(), ["free"], "the unreserved app is told before it is let go (lock {lock})");
        assert!(!running(&t.s, "free") && running(&t.s, "keep"), "a {} app stays through a switch that lets an unreserved one go", if lock { "locked" } else { "reserved" });
        assert_eq!(named(&t.s), 4, "and the new Performance loads");
        // The app switcher's list (issue 274): the app let go for room stays listed, marked, its process ended or not.
        assert_eq!(recent(&t.s), "keep free*", "the app let go stays in the recent apps, marked");
        t.s.app_ended("free");
        t.s.app_closed("free");
        assert_eq!(recent(&t.s), "keep free*", "and still once its process has ended");
        assert!(!refusal(t.s.let_go_app("keep", false)).is_empty() && recent(&t.s) == "keep free*", "a refused close leaves the list alone");
        t.s.let_go_app("free", false)?;
        assert_eq!(recent(&t.s), "keep", "the player's close takes it off");
    }

    // Reserved and locked apps leave no room even with A gone: refused, naming them, A stays, nothing is let go.
    for lock in [false, true] {
        let mut t = start(&[("small", 5), ("keep", 20), ("big", 20)], 60 * MIB, &a)?;
        if lock {
            t.s.lock_app("keep", true)?;
            t.s.lock_app("big", true)?;
        } else {
            t.s.reserve_app("keep", "playing")?;
            t.s.reserve_app("big", "recording")?;
        }
        let why = refusal(t.s.load_performance(&c, false));
        let kept = if lock { "keep (locked, 20 MiB), big (locked, 20 MiB)" } else { "keep (playing, 20 MiB), big (recording, 20 MiB)" };
        assert!(why.contains(kept) && why.contains("the last one stays"), "the refusal names the apps: {why}");
        assert!(t.told().is_empty() && running(&t.s, "small") && running(&t.s, "keep"), "nothing was let go for a switch that cannot happen");
        assert_eq!(named(&t.s), 2, "the old Performance stays");
    }

    // The order (2026-11-29): when the outgoing Performance's silent plugins are enough to make room, no app is let go; when
    // only giving up sounding notes would be, an app goes first and no note is cut.
    {
        let mut t = start(&[("free", 30), ("keep", 10)], 25 * MIB, &a)?;
        play(&mut t.s, 0.0, 2400)?; // three seconds of silence, so the open Performance's plugins count as silent
        t.s.load_performance(&m, false)?; // 30.8 MiB fits the 45 MiB the apps leave, not beside A's 18: A's silent plugins go
        assert!(t.told().is_empty() && running(&t.s, "free"), "giving up the outgoing silent plugins is enough: no app is let go");
    }
    {
        let mut t = start(&[("free", 30), ("keep", 10)], 25 * MIB, &a2)?;
        play(&mut t.s, 0.5, 8)?;
        t.s.load_performance(&m, false)?; // the same, but A sounds: the unreserved app goes before any sounding note is cut
        let ring = t.s.session_status().ring_out;
        assert!(t.told() == ["free"] && running(&t.s, "keep"), "A sounding, an unreserved app is let go first: {:?}", t.told());
        assert!(ring.cut == 0 && ring.faded == 0, "and no sounding note is cut or faded for it: {ring:?}");
    }

    // Least recently used first, and only as many as needed: with nothing fronted, the one started first (10) goes, not the larger,
    // later one (30); an app started first but fronted last is kept over one started later and not used since.
    for fronted in [false, true] {
        let mut t = start(&[("old", 10), ("big", 30), ("keep", 5)], 25 * MIB, &a2)?;
        play(&mut t.s, 0.5, 8)?;
        t.s.reserve_app("keep", "playing")?;
        t.s.app_front("nobody"); // not running: ignored
        if fronted {
            t.s.app_front("old");
        }
        t.s.load_performance(&m, false)?;
        // old (10 MiB) alone makes room (50 of 48.8 needed); big (30) would too.
        let (goes, stays) = if fronted { ("big", "old") } else { ("old", "big") };
        assert!(t.told() == [goes] && running(&t.s, stays), "{goes} goes first, only as many as needed (fronted {fronted}): {:?}", t.told());
    }

    // The device's real memory (issue 360): the load does not wait for a let-go app to exit, except that, with the system's
    // available memory below the floor plus what it needs, it waits for that alone, bounded, and says so.
    for low in [false, true] {
        let mut t = start(&[("free", 30), ("keep", 10)], 25 * MIB, &a)?;
        t.s.reserve_app("keep", "playing")?;
        available(&home, if low { 5 } else { 500 })?;
        let frees = {
            let home = home.0.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(700)); // the old process ends
                let _ = std::fs::write(home.join("meminfo.new"), format!("MemAvailable: {} kB\n", 500u64 << 10));
                let _ = std::fs::rename(home.join("meminfo.new"), home.join("meminfo"));
            })
        };
        let began = Instant::now();
        t.s.load_performance(&c, false)?;
        let took = began.elapsed().as_millis();
        frees.join().map_err(|_| "the thread that frees the memory panicked")?;
        available(&home, 500)?;
        let said = t.s.session_status().notices.into_iter().find(|n| n.contains("waited")).unwrap_or_default();
        assert!(t.told() == ["free"] && !running(&t.s, "free"), "the app is let go either way: {:?}", t.told());
        if low {
            assert!((600..5000).contains(&took) && !said.is_empty(), "below the floor the load waits for the exit alone and says so: {took} ms, {said:?}");
        } else {
            assert!(said.is_empty(), "with room to spare the load does not wait: {took} ms, {said:?}");
        }
    }

    // A switch the CPU refuses after apps would have been let go for its memory lets nothing go.
    {
        let mut t = start(&[("free", 30), ("keep", 10)], 25 * MIB, &a)?;
        t.s.set_budget(Budget { cpu: 0.0001, device: 110 * MIB, system: 20 * MIB, margin: 5 * MIB, app_cap: 25 * MIB, ..Budget::default() })?;
        let why = refusal(t.s.load_performance(&c, false));
        assert!(why.contains("audio time"), "the switch is refused for the CPU: {why}");
        assert!(t.told().is_empty() && running(&t.s, "free") && running(&t.s, "keep") && named(&t.s) == 2, "and no app was let go, the old Performance stays");
    }

    // The recent apps: the most recent first, the shell's own too (never running here), each once; closed is gone from it; at most 32.
    {
        let mut t = start(&[("one", 5), ("two", 5)], 25 * MIB, &a)?;
        for app in ["shell.library", "one", "one"] {
            t.s.app_front(app);
        }
        assert_eq!(recent(&t.s), "one shell.library two", "in the order they were last in front");
        t.s.let_go_app("shell.library", false)?;
        assert!(recent(&t.s) == "one two" && t.told().is_empty(), "the shell's own app is only taken off the list: {}", recent(&t.s));
        assert!(!refusal(t.s.let_go_app("shell.library", false)).is_empty(), "an app neither running nor listed is refused");
        t.s.let_go_app("one", false)?;
        t.s.app_closed("two");
        assert!(recent(&t.s).is_empty() && t.told() == ["one"], "a closed app is not listed: {}", recent(&t.s));
        for i in 0..100 {
            t.s.app_front(&format!("app{i}"));
        }
        let listed = t.s.memory_state().recent;
        assert!(listed.len() == 32 && listed[0].app == "app99", "bounded, the oldest dropped");
    }

    // The device's cap on what apps reserve in all.
    {
        let mut t = start(&[("one", 20), ("two", 10)], 25 * MIB, &a)?;
        t.s.reserve_app("one", "playing")?;
        let why = refusal(t.s.reserve_app("two", "recording"));
        assert!(why.contains("allows 25 MiB"), "a reservation past the cap is refused with the reason: {why}");
        t.s.reserve_app("one", "")?;
        t.s.reserve_app("two", "recording")?; // ending one makes room
        assert!(!refusal(t.s.reserve_app("nobody", "playing")).is_empty(), "only a running app reserves");
        assert!(!refusal(t.s.let_go_app("two", false)).is_empty() && running(&t.s, "two"), "a reserved app is not let go but by the player's override");
        t.s.let_go_app("two", true)?;
        assert!(!running(&t.s, "two") && t.told() == ["two"], "which tells it first");
    }

    // A reservation and a lock end with the app.
    {
        let mut t = start(&[("seq", 10)], 25 * MIB, &a)?;
        t.s.reserve_app("seq", "playing")?;
        t.s.lock_app("seq", true)?;
        let state = t.s.memory_state();
        assert!(state.running.len() == 1 && state.running[0].reason == "playing" && state.running[0].locked, "the state reports both per app");
        t.s.app_closed("seq");
        assert!(t.s.launch_app(AppMemory { app: "seq".into(), reserve: 10 * MIB, ..AppMemory::default() }, false)?.admitted);
        let again = t.s.memory_state();
        assert!(again.running[0].reason.is_empty() && !again.running[0].locked, "an app that ends keeps neither");
    }
    Ok(())
}
