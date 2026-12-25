// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_recovery.cpp on the Rust engine's Graph alone (RFC 0010 steps 4-5): a prepared sound whose worker crashes comes back with its
//! state and parameters, faded in, while the node's other sound keeps playing; a plugin that keeps crashing is restarted a bounded
//! number of times and then stays silent and reported; a control request that outlasts its reply timeout fails the worker, and the
//! requests after it get their own replies; a pedal held when the worker dies is still down after the restart. Native engines come back
//! whole: the Basic Synth with its prepared sounds and selections (and a snapshot's beside them), Delay with an effect context.
//! (The test Sampler's sound through the asset store and the placement overrides are not here.)
//! Played at the block's pace so the supervisor works in real time; the restart is waited for, never assumed to take a number of blocks.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_clap_sys::oscairn_sound_parameter as Value;
use oscairn_engine_core::Event;
use std::time::Duration;

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
const GAIN: u32 = 7;
const MIDI: &str = "org.kick.test.midi";
const OUT: u32 = 0xFFFF_FFFF;

struct Player {
    g: GraphRig,
    node: u32,
    l: Vec<f32>,
    r: Vec<f32>,
}
impl Player {
    fn new(path: &str, id: &str) -> Res<Player> {
        let mut g = GraphRig::new(RATE, FRAMES as u32)?;
        g.sends = Some(None);
        let node = g.graph.add(path, id)?;
        g.feed(node, None)?;
        g.wire(node, OUT)?;
        g.commit()?;
        Ok(Player { g, node, l: vec![0.0; FRAMES], r: vec![0.0; FRAMES] })
    }
    fn host(&self) -> &oscairn_engine_core::pool::Host {
        &self.g.graph.node(self.node).expect("the node is there").host
    }
    /// One block at the block's pace, so the supervisor works in real time, then main-thread service.
    fn play(&mut self, events: &[Event]) {
        std::thread::sleep(Duration::from_secs_f64(FRAMES as f64 / RATE));
        let (_, l, r) = self.g.block(FRAMES, events);
        (self.l, self.r) = (l, r);
        self.g.graph.service();
    }
    fn last(&self) -> f32 {
        self.l[FRAMES - 1]
    }
    fn restarts(&self) -> u64 {
        self.host().statistics().restarts
    }
}
fn note(on: bool, key: i16, channel: i16) -> Event {
    Event::note(on, key, 1.0, 0, channel, 0)
}
fn value(id: u32, value: f64) -> Value {
    Value { id, value }
}
fn setup(plugin_worker: &str) -> Res<Home> {
    let home = Home::new("recovery-data")?;
    place(plugin_worker, 0);
    // Under the 250 ms at which a block not finished is a hang. A runner held a worker past 50 ms, and its sound went silent for a block.
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("200000"));
    Ok(home)
}

/// Kills this process's plugin workers, as a crash would.
fn kill_workers() -> usize {
    let out = std::process::Command::new("pgrep").args(["-P", &std::process::id().to_string(), "-f", "oscairn-plugin-worker"]).output().expect("pgrep");
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse::<i32>().ok()).filter(|&pid| std::process::Command::new("kill").args(["-9", &pid.to_string()]).status().is_ok_and(|s| s.success())).count()
}

#[test]
fn a_crashed_sound_comes_back_with_its_state_and_the_others_play_on() -> Res {
    let Some([crash, worker, ..]) = fixtures(["OSCAIRN_TEST_NOTE_CRASH", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = setup(&worker)?;
    let directory = std::env::temp_dir().join(format!("oscairn-recovery-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory); // the state's folder is made by saving it
    let dir = directory.to_string_lossy().into_owned();
    // A saved state with gain .6, for a sound prepared from state rather than parameters.
    {
        let raw = oscairn_engine_core::load_in_worker(&oscairn_engine_core::placement_policy(), &crash, MIDI, RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message)?;
        raw.set_parameter(GAIN, 0.6);
        raw.service();
        raw.save_state(&dir).map_err(|f| f.message)?;
    }
    let mut p = Player::new(&crash, MIDI)?;
    p.host().set_parameter(GAIN, 0.25);
    let by_parameter = p.host().prepare_sound("By parameter", &[value(GAIN, 0.5)], "", "", "", "", "").map_err(|f| f.message)?;
    let by_state = p.host().prepare_sound("By state", &[], &dir, "", "", "", "").map_err(|f| f.message)?;
    p.host().select_sound(0, 0).map_err(|f| f.message)?;
    p.host().select_sound(by_parameter, 1).map_err(|f| f.message)?;
    p.host().select_sound(by_state, 2).map_err(|f| f.message)?;
    p.play(&[note(true, 60, 0), note(true, 60, 1), note(true, 60, 2)]);
    p.play(&[]);
    assert!((p.last() - 1.35).abs() < 1e-5, "three sounds play before the crash: {}", p.last());

    // Key 0 crashes the worker of the sound on channel 1 only. A restart can finish within a block, before a failure could be seen,
    // so the restart count is what is waited for.
    p.play(&[note(true, 0, 1)]);
    let (mut steady, mut blocks) = (true, 0);
    while blocks < 1500 && p.restarts() < 1 {
        p.play(&[]);
        // Channels 0 and 2 keep playing throughout (.25 + .6).
        steady = steady && p.l.iter().all(|x| (x - 0.85).abs() < 1e-5);
        blocks += 1;
    }
    assert_eq!(p.restarts(), 1, "the crashed sound was restarted once");
    assert!(steady, "the other sounds played on unchanged while it was down");
    // A restarted worker is back when its state is restored, which takes the time a machine gives it, not a number of blocks: ten
    // blocks, then as many more as it takes (1500 at most) for the sound to reach its level.
    let settle = |p: &mut Player| {
        let mut i = 0;
        while i < 10 || (i < 1500 && (p.last() - 1.35).abs() >= 1e-5) {
            p.play(&[]);
            i += 1;
        }
    };
    // The restarted sound plays with its prepared value again, faded in.
    p.play(&[note(true, 62, 1)]);
    // The fade (10 ms, under four blocks) starts when the worker is back, at most a block before this note.
    assert!(p.l[0] < 1.349 && p.last() > p.l[0], "the restarted sound fades in: {} to {}", p.l[0], p.last());
    settle(&mut p);
    assert!((p.last() - 1.35).abs() < 1e-5, "the restarted sound keeps its parameter value: {}", p.last());
    // The sound prepared from state comes back with it too.
    p.play(&[note(true, 0, 2)]);
    blocks = 0;
    while blocks < 1500 && p.restarts() < 2 {
        p.play(&[]);
        blocks += 1;
    }
    p.play(&[note(true, 62, 2)]);
    settle(&mut p);
    assert!((p.last() - 1.35).abs() < 1e-5, "the sound prepared from state comes back with it: {}", p.last());
    assert!(p.host().failure().is_empty(), "no failure reported once recovered: {}", p.host().failure());
    let _ = std::fs::remove_dir_all(&directory);
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    Ok(())
}

#[test]
fn a_plugin_that_keeps_crashing_is_given_up_and_reported() -> Res {
    let Some([crash, worker]) = fixtures(["OSCAIRN_TEST_CRASH", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = setup(&worker)?;
    let mut p = Player::new(&crash, MIDI)?;
    let mut reason = String::new();
    for _ in 0..1500 {
        if reason.contains("not restarted") {
            break;
        }
        p.play(&[note(true, 60, 0)]);
        reason = p.host().failure();
    }
    assert!(reason.contains("crashed") && reason.contains("not restarted: 3 restarts"), "gave up and reported: {reason}");
    for _ in 0..50 {
        p.play(&[]);
    }
    assert_eq!(p.host().failure(), reason, "no more restarts once given up");
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    Ok(())
}

/// The sustain pedal held when the worker is killed, a panic (or none) reaching the restarted node before its first block: the pedal is
/// still down after it, as without the panic (a key struck and released keeps sounding). The restart is waited for without blocks, so
/// the first one after it is the one the panic meets.
fn pedal_after_restart(crash: &str, panic: bool) -> Res {
    let what = if panic { "a panic before the restarted worker's first block" } else { "no panic" };
    let mut p = Player::new(crash, MIDI)?;
    p.play(&[Event::midi(0xb0, 64, 127, 0)]);
    p.play(&[]);
    assert!(kill_workers() > 0, "a worker to kill");
    for _ in 0..1500 {
        if p.restarts() >= 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
        p.g.graph.service();
    }
    assert!(p.restarts() >= 1, "{what}: restarted");
    if panic {
        p.host().panic();
    }
    p.play(&[]); // the first block: the pedal replayed in it
    for _ in 0..10 {
        p.play(&[]); // past the fade-in
    }
    p.play(&[Event::note(true, 60, 1.0, 0, 0, 0)]);
    p.play(&[Event::note(false, 60, 0.0, 0, 0, 0)]);
    let mut heard = 0f32;
    for _ in 0..4 {
        p.play(&[]);
        heard = heard.max(p.last().abs());
    }
    assert!(heard > 0.1, "{what}: the pedal is still down after the restart, so the released key sounds on ({heard})");
    Ok(())
}
#[test]
fn the_pedal_is_still_down_after_a_restart() -> Res {
    let Some([crash, worker]) = fixtures(["OSCAIRN_TEST_NOTE_CRASH", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = setup(&worker)?;
    pedal_after_restart(&crash, false)?;
    pedal_after_restart(&crash, true)?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    Ok(())
}

/// A control request that outlasts its reply timeout fails the worker, which is restarted, so the requests after it get their own
/// replies (before, the late reply was read as the next request's).
#[test]
fn a_late_reply_is_not_read_as_the_next_requests() -> Res {
    let Some([crash, worker]) = fixtures(["OSCAIRN_TEST_NOTE_CRASH", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = setup(&worker)?;
    let directory = std::env::temp_dir().join(format!("oscairn-recovery-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let (state, marker) = (directory.join("slow-state"), directory.join("slow-once"));
    let policy = oscairn_engine_core::placement_policy();
    let load = || oscairn_engine_core::load_in_worker(&policy, &crash, MIDI, RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message);
    {
        let raw = load()?;
        raw.set_parameter(GAIN, 0.6);
        raw.service();
        raw.save_state(&state.to_string_lossy()).map_err(|f| f.message)?;
    }
    fixture_env("KICK_FIXTURE_SLOW_LOAD_ONCE", Some(&marker.to_string_lossy()));
    fixture_env("OSCAIRN_PLUGIN_WRITES", directory.to_str()); // the fixture removes the marker
    fixture_env("OSCAIRN_WORKER_REPLY_SECONDS", Some("3")); // short of the 6 s load, with room for ordinary requests under sanitizers
    let host = load()?;
    fixture_env("OSCAIRN_WORKER_REPLY_SECONDS", None); // read when the worker was made; later ones use the default
    host.set_parameter(GAIN, 0.25);
    host.service();
    std::fs::write(&marker, "once").map_err(|e| e.to_string())?;
    let timed_out = host.load_state(&state.to_string_lossy()).is_err_and(|f| f.message.contains("stopped answering"));
    assert!(timed_out, "a load that outlasts the reply timeout fails the request");
    for _ in 0..500 {
        if host.statistics().restarts != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(host.statistics().restarts, 1, "the worker is restarted: {}", host.failure());
    // The slow worker is gone, so no late reply is waiting: each request gets its own.
    std::thread::sleep(Duration::from_secs(4)); // past when the slow load would have answered
    assert!(host.set_parameter(GAIN, 0.3), "a parameter set after the restart");
    host.service();
    assert!((host.parameter_value(GAIN) - 0.3).abs() < 1e-9, "and read back: {}", host.parameter_value(GAIN));
    host.load_state(&state.to_string_lossy()).map_err(|f| f.message)?;
    host.service();
    assert!((host.parameter_value(GAIN) - 0.6).abs() < 1e-9 && host.failure().is_empty(), "a state load answered as its own: {}", host.parameter_value(GAIN));
    fixture_env("KICK_FIXTURE_SLOW_LOAD_ONCE", None);
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    let _ = std::fs::remove_dir_all(&directory);
    Ok(())
}

fn sounds(host: &oscairn_engine_core::pool::Host) -> Vec<(u32, Vec<u8>)> {
    host.sound_contexts().iter().map(|c| (c.id, c.name.iter().take_while(|&&b| b != 0).flat_map(|b| b.to_ne_bytes()).collect())).collect()
}
fn await_restart(p: &mut Player, restarts: u64) {
    for _ in 0..1500 {
        if p.restarts() >= restarts {
            break;
        }
        p.play(&[]);
    }
    assert!(p.restarts() >= restarts, "restarted");
    for _ in 0..10 {
        p.play(&[]); // past the fade-in
    }
}
/// Renders the same notes in both, block by block; true when every sample matches. A block a worker missed (the machine held it past
/// the allowance) is silent or late in one of them, so a difference from there on compares nothing: `missed`.
fn same(a: &mut Player, b: &mut Player, notes: &[Event], blocks: usize, missed: &mut bool) -> bool {
    let (mut equal, mut energy) = (true, 0f64);
    let misses = |a: &Player, b: &Player| a.host().statistics().deadline_misses + b.host().statistics().deadline_misses;
    let before = misses(a, b);
    *missed = false;
    for i in 0..blocks {
        let events = if i == 0 { notes } else { &[] };
        a.play(events);
        b.play(events);
        for f in 0..FRAMES {
            equal = equal && (a.l[f] - b.l[f]).abs() < 1e-6 && (a.r[f] - b.r[f]).abs() < 1e-6;
            energy += f64::from(a.l[f].abs());
        }
        if !equal {
            *missed = misses(a, b) > before;
            eprintln!("differs from block {i} on, {} blocks missed by then", misses(a, b) - before);
            return false;
        }
    }
    energy > 0.0
}

#[test]
fn the_basic_synth_comes_back_whole_with_its_sounds_and_selections() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = setup(&worker)?;
    let prepare = |p: &Player| -> Res<(u32, u32)> {
        let h = p.host();
        let warm = h.prepare_sound("Warm", &[value(4, 1.0)], "", "", "", "", "").map_err(|f| f.message)?;
        let bright = h.prepare_sound("Bright", &[value(4, 2.0), value(6, 18.0), value(7, 70.0)], "", "", "", "", "").map_err(|f| f.message)?;
        h.select_sound(warm, 0).map_err(|f| f.message)?;
        h.select_sound(bright, 1).map_err(|f| f.message)?;
        Ok((warm, bright))
    };
    let notes = [Event::note(true, 60, 0.8, 0, 0, 0), Event::note(true, 67, 0.8, 0, 1, 0)];
    // Basic Synth: two prepared sounds on two channels. Again when a worker missed a block of the comparison, five times at most.
    for attempt in 1.. {
        let mut p = Player::new(&synth, "")?;
        let (warm, bright) = prepare(&p)?;
        p.play(&[]);
        let before = sounds(p.host());
        assert!(kill_workers() > 0, "a worker to kill");
        await_restart(&mut p, 1);
        assert_eq!(sounds(p.host()), before, "Basic Synth: the prepared sounds come back with their IDs and names");
        let mut reference = Player::new(&synth, "")?;
        prepare(&reference)?;
        let mut missed = false;
        let equal = same(&mut p, &mut reference, &notes, 40, &mut missed);
        if missed && attempt < 5 {
            continue;
        }
        assert!(equal, "Basic Synth: both channels play their sounds as before the crash");
        let later = p.host().prepare_sound("Later", &[value(4, 0.0)], "", "", "", "", "").map_err(|f| f.message)?;
        assert!(later != warm && later != bright && later != 0, "Basic Synth: a sound prepared after the restart gets a new ID");
        break;
    }
    Ok(())
}

/// A snapshot's sounds prepared beside the playing ones (RFC 0021) go into the recovery record with the instance's other sounds, so a
/// restart brings back every sound it had then, the outgoing one discarded since excepted.
#[test]
fn a_snapshots_sounds_beside_the_playing_ones_come_back_and_the_limits_outlast_restarts() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = setup(&worker)?;
    let directory = std::env::temp_dir().join(format!("oscairn-recovery-test-{}/natives", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let snapshot = directory.join("beside").to_string_lossy().into_owned();
    {
        let reference = Player::new(&synth, "")?;
        let h = reference.host();
        let w = h.prepare_sound("Warm", &[value(4, 1.0)], "", "", "", "", "").map_err(|f| f.message)?;
        let b = h.prepare_sound("Bright", &[value(4, 2.0), value(6, 18.0), value(7, 70.0)], "", "", "", "", "").map_err(|f| f.message)?;
        h.select_sound(w, 0).map_err(|f| f.message)?;
        h.select_sound(b, 1).map_err(|f| f.message)?;
        h.save_snapshot(&snapshot).map_err(|f| f.message)?;
    }
    let mut p = Player::new(&synth, "")?;
    let old = p.host().prepare_sound("Old", &[value(4, 0.0)], "", "", "", "", "").map_err(|f| f.message)?;
    p.host().select_sound(old, -1).map_err(|f| f.message)?;
    p.play(&[]);
    let selected = p.host().prepare_snapshot(&snapshot).map_err(|f| f.message)?;
    for (ch, &sound) in selected.iter().enumerate().take(16) {
        p.host().select_sound(sound, ch as i16).map_err(|f| f.message)?;
    }
    p.play(&[]);
    assert!(p.host().discard_sound(old, false).map_err(|f| f.message)?, "Basic Synth: the outgoing sound goes once idle");
    let had = sounds(p.host());
    assert_eq!(had.iter().filter(|s| s.0 != 0).count(), 3, "Basic Synth: the snapshot's three sounds prepared beside the Default");
    assert!(kill_workers() > 0, "a worker to kill");
    await_restart(&mut p, 1);
    assert_eq!(sounds(p.host()), had, "Basic Synth: the sounds prepared beside and the Default come back with their IDs and names");
    let mut energy = 0f64;
    p.play(&[Event::note(true, 60, 0.8, 0, 0, 0), Event::note(true, 67, 0.8, 0, 1, 0)]);
    for _ in 0..20 {
        p.play(&[]);
        energy += p.l.iter().map(|x| f64::from(x.abs())).sum::<f64>();
    }
    assert!(energy > 0.0, "Basic Synth: the restored sounds play");
    // oscairn.voice-budget names sounds by the engine's IDs, which the restored worker gives other IDs of its own: within one voice,
    // channel 1's held key, its sound marked mono, outlasts channel 2's louder ones.
    p.play(&[note(true, 70, 1), note(true, 72, 1), note(true, 74, 1)]);
    let mono = [oscairn_clap_sys::oscairn_voice_budget_context_t { context: selected[0], limit: 0, reserve: 0, priority: 0, flags: 1 }];
    p.host().set_voice_limits(1, &mono);
    let voices = |p: &Player| {
        let all = p.host().sound_contexts();
        let of = |id: u32| all.iter().find(|c| c.id == id).map_or(0, |c| c.active_voices);
        format!("{} and {}", of(selected[0]), of(selected[1]))
    };
    // Until the fades end; a loaded machine misses blocks, which then render no fade.
    let settle = |p: &mut Player| {
        for _ in 0..400 {
            if voices(p) == "1 and 0" {
                break;
            }
            p.play(&[]);
        }
    };
    settle(&mut p);
    assert_eq!(voices(&p), "1 and 0", "Basic Synth: a voice limit after the restart keeps the mono sound's key");
    // A worker restarted again is given the limits again.
    assert!(kill_workers() > 0, "a worker to kill");
    await_restart(&mut p, 2);
    p.play(&[Event::note(true, 60, 0.5, 0, 0, 0), note(true, 70, 1), note(true, 72, 1), note(true, 74, 1)]);
    settle(&mut p);
    assert_eq!(voices(&p), "1 and 0", "Basic Synth: the limits outlast a restart");
    let _ = std::fs::remove_dir_all(directory.parent().unwrap_or(&directory));
    Ok(())
}

/// Delay: a root and an effect context in one worker; the context comes back with its values and sounds like a fresh delay with them.
#[test]
fn a_delay_context_comes_back_with_its_values() -> Res {
    let Some([delay, worker]) = fixtures(["OSCAIRN_TEST_EFFECT", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = setup(&worker)?;
    let port = || oscairn_engine_core::graph::Port { id: 0, channels: 2 };
    let make = |context: bool| -> Res<(oscairn_engine_core::graph::Graph, oscairn_engine_core::graph::GraphAudio, u32)> {
        let (mut g, audio) = oscairn_engine_core::graph::Graph::with_layout(RATE, FRAMES as u32, vec![port()], vec![port()]).map_err(|r| r.0.to_owned())?;
        let root = g.add(&delay, "")?;
        let node = if context { g.add_effect_context(root)? } else { root };
        let h = &g.node(node).ok_or("no node")?.host;
        h.set_parameter(1, 0.25);
        h.set_parameter(3, 0.9);
        let wire = |from, to| oscairn_engine_core::graph::Connection { from: (from, 0, 0), to: (to, 0, 0), channels: 2, gain: 1.0, live: [0; 4] };
        g.connect_audio(&wire(oscairn_engine_core::graph::GRAPH_INPUT, node)).map_err(|r| r.0.to_owned())?;
        g.connect_audio(&wire(node, OUT)).map_err(|r| r.0.to_owned())?;
        g.commit(true).map_err(|r| r.0.to_owned())?;
        Ok((g, audio, node))
    };
    let (mut g, mut audio, node) = make(true)?;
    let (mut alone, mut alone_audio, _) = make(false)?;
    let mut input = vec![0f32; FRAMES];
    let play = |g: &mut oscairn_engine_core::graph::Graph, audio: &mut oscairn_engine_core::graph::GraphAudio, input: &[f32], l: &mut [f32], r: &mut [f32]| {
        std::thread::sleep(Duration::from_secs_f64(FRAMES as f64 / RATE));
        audio.begin_block();
        audio.process_with_listener(&[input.as_ptr(), input.as_ptr()], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, None, &[], None, None);
        g.service();
    };
    let (mut l, mut r, mut rl, mut rr) = (vec![0f32; FRAMES], vec![0f32; FRAMES], vec![0f32; FRAMES], vec![0f32; FRAMES]);
    for _ in 0..10 {
        play(&mut g, &mut audio, &input, &mut l, &mut r);
    }
    assert!(kill_workers() > 0, "a worker to kill");
    let restarts = |g: &oscairn_engine_core::graph::Graph| g.node(node).map_or(0, |h| h.host.statistics().restarts);
    for _ in 0..1500 {
        if restarts(&g) >= 1 {
            break;
        }
        play(&mut g, &mut audio, &input, &mut l, &mut r);
    }
    assert!(restarts(&g) >= 1, "Delay: restarted");
    for _ in 0..10 {
        play(&mut g, &mut audio, &input, &mut l, &mut r);
    }
    let h = &g.node(node).ok_or("no node")?.host;
    assert!(h.parameter_value(1) == 0.25 && h.parameter_value(3) == 0.9, "Delay: the context's values come back");
    assert_eq!(h.effect_resources().map(|e| e.prepared), Some(2), "Delay: the root and the context share one engine again");
    // The delay time glides from its default at up to half a sample per sample: let both settle.
    for _ in 0..400 {
        play(&mut g, &mut audio, &input, &mut l, &mut r);
        play(&mut alone, &mut alone_audio, &input, &mut rl, &mut rr);
    }
    let (mut equal, mut energy) = (true, 0f64);
    for i in 0..200 {
        input.fill(0.0);
        if i == 0 {
            input[0] = 0.5;
        }
        play(&mut g, &mut audio, &input, &mut l, &mut r);
        play(&mut alone, &mut alone_audio, &input, &mut rl, &mut rr);
        for f in 0..FRAMES {
            equal = equal && (l[f] - rl[f]).abs() < 1e-6;
            energy += f64::from(l[f].abs());
        }
    }
    assert!(equal && energy > 0.0, "Delay: the restored context sounds like a fresh delay with its values (energy {energy})");
    Ok(())
}
