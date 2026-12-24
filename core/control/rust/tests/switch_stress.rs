// SPDX-License-Identifier: AGPL-3.0-or-later
//! performance_switch_stress.cpp on the Rust Session: Performances switched as the engine does it, with the audio thread
//! rendering on a thread of its own, keys held and played into each block, while the control thread opens, prepares and
//! refuses Performances in quick succession, so one change comes while the last still rings out. And with plugins in
//! workers: a pedaled chord ringing on through changes among the unit's shapes, workers killed or stopped at the moment of
//! a switch, and workers given up. Every run is bounded to a few seconds; the random one prints its seed
//! (OSCAIRN_STRESS_SEED names one to repeat, OSCAIRN_STRESS=N switches N times as often, OSCAIRN_RINGOUT_RUNS the race's runs).
//! The three plugins are the C++'s Basic Synth, Delay and kick fixture (plain instrument, and its effect for the unit's chains).
#![allow(clippy::indexing_slicing)] // the tests index what they have just checked the size of
mod common;
use common::*;
use oscairn_control::session::{Budget, ChainPlace, InputKind, NoteZone, PartInput};
use oscairn_control::Session;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

const EFFECT: &str = "org.kick.test.effect";

/// xorshift: the seed makes a run repeatable.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}
fn seed() -> u64 {
    let seed = std::env::var("OSCAIRN_STRESS_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(17, |d| d.as_nanos() as u64 & 0xFFFF_FFFF) | 1
    });
    println!("seed {seed} (OSCAIRN_STRESS_SEED={seed} repeats it)");
    seed
}

struct Fx {
    home: Home,
    synth: String,
    delay: String,
    instrument: String,
}
fn fx(name: &str) -> Res<Option<Fx>> {
    let Some(plugins) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(None) };
    let home = Home::new(name)?; // a budget's measurements, not the user's
    let [synth, delay, instrument] = bundle(&home, plugins)?; // a worker killed as its plugin loads has the bundled ones looked through
    std::env::set_var("OSCAIRN_SHARING", "memory");
    std::env::remove_var("OSCAIRN_WORKER_REPLY_SECONDS");
    Ok(Some(Fx { home, synth, delay, instrument }))
}
fn set(s: &mut Session, node: u32, param: u32, value: f64) -> Res {
    assert!(s.set_parameter(node, param, value)?, "parameter {param} of node {node} set");
    Ok(())
}
fn sound(s: &mut Session, node: u32, name: &str, values: &[(u32, f64)]) -> Res {
    let id = s.prepare_sound(node, name, values, "", "", "", "", "").map_err(|e| e.message)?;
    s.select_sound(node, id, -1).map_err(|e| e.message)?;
    Ok(())
}
fn bus() -> PartInput {
    PartInput { kind: InputKind::Bus, ..PartInput::default() }
}
fn zone(low: u8, high: u8) -> PartInput {
    PartInput { zones: vec![NoteZone { low_key: low, high_key: high, ..NoteZone::default() }], ..PartInput::default() }
}

impl Fx {
    fn fresh(&self, name: &str) -> String {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        self.home.path(&format!("{name}-{}", NEXT.fetch_add(1, SeqCst)))
    }
    /// `parts` parts, each a quarter of the keyboard, alternately a Basic Synth playing a sound of its own and a plain
    /// instrument, each through a Delay.
    fn save(&self, variant: u32, parts: u8) -> Res<String> {
        let file = self.fresh("p");
        let mut s = session(FRAMES)?;
        let v = f64::from(variant);
        for i in 0..parts {
            let name = format!("{variant}-{i}");
            let n = s.add(&format!("instrument {name}"), if i % 2 == 1 { &self.instrument } else { &self.synth }, "")?;
            let fx = s.add(&format!("delay {name}"), &self.delay, "")?;
            let part = s.add_part(&format!("Part {name}"), zone(32 * (i % 4), 32 * (i % 4) + 31), None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            s.insert_into_part(part, 1, fx, ChainPlace::default())?;
            s.commit()?;
            if i % 2 == 1 {
                set(&mut s, n, 7, 0.3 + 0.1 * v)?;
            } else {
                sound(&mut s, n, &format!("Saw {name}"), &[(4, f64::from(variant % 3)), (5, f64::from(3 + i % 4))])?;
            }
            set(&mut s, fx, 1, 0.1 + 0.03 * v)?;
            set(&mut s, fx, 2, 0.6)?;
            set(&mut s, fx, 3, 0.5)?;
        }
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
    /// The unit's ST Final: four Basic Synth parts alone on their engines (read, they share one instance), the first through a
    /// Delay, the last sending to a Reverb bus (a Delay); a plain instrument through the fixture's effect; and the converter's
    /// empty bus, muted.
    fn big(&self) -> Res<String> {
        let file = self.fresh("big");
        let mut s = session(FRAMES)?;
        let reverb = s.add_part("Reverb", bus(), None)?;
        let rfx = s.add("reverb", &self.delay, "")?;
        s.insert_into_part(reverb, 0, rfx, ChainPlace::default())?;
        let empty = s.add_part("Variation (type 03 00, not built yet)", bus(), None)?;
        s.set_part_level(empty, 0.57, true)?;
        let mut synths = Vec::new();
        for i in 0..4u32 {
            let n = s.add(&format!("pad {i}"), &self.synth, "")?;
            let part = s.add_part(&format!("Pad {i}"), PartInput::default(), None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            if i == 0 {
                let fx = s.add("pad delay", &self.delay, "")?;
                s.insert_into_part(part, 1, fx, ChainPlace::default())?;
                s.commit()?;
                set(&mut s, fx, 1, 0.2)?;
                set(&mut s, fx, 2, 0.4)?;
                set(&mut s, fx, 3, 0.4)?;
            }
            if i == 3 {
                s.set_send(part, reverb, Some(0.056))?;
            }
            s.set_part_level(part, 0.85, false)?;
            synths.push(n);
        }
        let (n, fx) = (s.add("keys", &self.instrument, "")?, s.add("keys effect", &self.instrument, EFFECT)?);
        let part = s.add_part("Keys", PartInput::default(), None)?;
        s.insert_into_part(part, 0, n, ChainPlace::default())?;
        s.insert_into_part(part, 1, fx, ChainPlace::default())?;
        s.commit()?;
        for (node, param, value) in [(n, 7, 0.3), (fx, 7, 0.8), (rfx, 1, 0.3), (rfx, 2, 0.5), (rfx, 3, 0.5)] {
            set(&mut s, node, param, value)?;
        }
        for (i, node) in synths.into_iter().enumerate() {
            sound(&mut s, node, &format!("Pad {i}"), &[(1, 0.3 + 0.1 * i as f64), (4, (i % 3) as f64)])?;
        }
        s.commit()?;
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
    /// The unit's # Organ: two Basic Synth parts (they join a playing engine), each through the fixture's effect and a Delay, a
    /// Variation bus (a Delay), and the empty bus the parts send to at 0.0003 and 0.00025.
    fn organ(&self) -> Res<String> {
        let file = self.fresh("organ");
        let mut s = session(FRAMES)?;
        let empty = s.add_part("Reverb (type 01 21, not built yet)", bus(), None)?;
        s.set_part_level(empty, 0.57, true)?;
        let variation = s.add_part("Variation", bus(), None)?;
        let vfx = s.add("variation", &self.delay, "")?;
        s.insert_into_part(variation, 0, vfx, ChainPlace::default())?;
        let mut synths = Vec::new();
        for i in 0..2u32 {
            let n = s.add(&format!("organ {i}"), &self.synth, "")?;
            let a = s.add(&format!("rotary {i}"), &self.instrument, EFFECT)?;
            let b = s.add(&format!("amp {i}"), &self.delay, "")?;
            let part = s.add_part(&format!("Organ {i}"), PartInput::default(), None)?;
            for (at, node) in [n, a, b].into_iter().enumerate() {
                s.insert_into_part(part, at as u32, node, ChainPlace::default())?;
            }
            s.commit()?;
            s.set_send(part, empty, Some(if i == 1 { 0.00025 } else { 0.0003 }))?;
            s.set_part_level(part, if i == 1 { 0.62 } else { 0.86 }, false)?;
            for (node, param, value) in [(a, 7, 0.9), (b, 1, 0.1), (b, 2, 0.2), (b, 3, 0.2)] {
                set(&mut s, node, param, value)?;
            }
            synths.push(n);
        }
        s.commit()?;
        for (param, value) in [(1, 0.3), (2, 0.3), (3, 0.3)] {
            set(&mut s, vfx, param, value)?;
        }
        for (i, node) in synths.into_iter().enumerate() {
            sound(&mut s, node, &format!("Organ {i}"), &[(1, 0.8), (4, ((4 + i) % 3) as f64)])?;
        }
        s.set_master(0.497, 0.0)?;
        s.commit()?;
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
    /// The unit's Nameless Piano: one Basic Synth part and two empty buses.
    fn piano(&self) -> Res<String> {
        let file = self.fresh("piano");
        let mut s = session(FRAMES)?;
        let n = s.add("piano", &self.synth, "")?;
        let part = s.add_part("Piano", PartInput::default(), None)?;
        s.insert_into_part(part, 0, n, ChainPlace::default())?;
        for name in ["Reverb (type 01 02, not built yet)", "Variation (type 03 00, not built yet)"] {
            let b = s.add_part(name, bus(), None)?;
            s.set_part_level(b, 0.25, true)?;
        }
        s.commit()?;
        s.set_part_level(part, 0.89, false)?;
        s.set_master(0.63, 0.0)?;
        sound(&mut s, n, "Piano", &[(1, 0.5), (4, 1.0)])?;
        s.commit()?;
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
}

/// The audio thread, as the engine's: a block every `pace`, its peak kept by block number; `keys` plays random notes into it.
struct Audio {
    block: Arc<AtomicUsize>,
    peaks: Arc<Vec<AtomicU32>>,
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Audio {
    fn start(mut audio: oscairn_control::session::SessionAudio, pace: Duration, keys: Option<u64>) -> Audio {
        let (block, done) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let peaks: Arc<Vec<AtomicU32>> = Arc::new((0..1 << 16).map(|_| AtomicU32::new(0)).collect());
        let (b, d, p) = (block.clone(), done.clone(), peaks.clone());
        let thread = std::thread::spawn(move || {
            let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
            let mut rng = Rng(keys.unwrap_or(1));
            let mut held = [false; 128];
            let mut next = Instant::now();
            while !d.load(SeqCst) {
                let mut events = Vec::new();
                if keys.is_some() {
                    for _ in 0..rng.below(4) {
                        let key = rng.below(128) as usize;
                        events.push(oscairn_engine_core::Event::note(!held[key], key as i16, 0.01 + 0.99 * (rng.below(127) as f64 / 127.0), rng.below(FRAMES as u64) as u32, 0, 0));
                        held[key] = !held[key];
                    }
                    events.sort_by_key(|e| e.time());
                }
                audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, &events, &[], &[]);
                let peak = l.iter().chain(&r).fold(0f32, |m, v| m.max(v.abs()));
                let at = b.load(SeqCst);
                if let Some(slot) = p.get(at % p.len()) {
                    slot.store(peak.to_bits(), SeqCst);
                }
                b.store(at + 1, SeqCst);
                next += pace;
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Audio { block, peaks, done, thread: Some(thread) }
    }
    fn now(&self) -> usize {
        self.block.load(SeqCst)
    }
    fn peak(&self, from: usize, to: usize) -> f32 {
        (from..to).filter_map(|b| self.peaks.get(b % self.peaks.len())).fold(0f32, |m, p| m.max(f32::from_bits(p.load(SeqCst))))
    }
    /// Service ticks every `tick` until block `until`, or 30 s.
    fn serve(&self, s: &mut Session, until: usize, tick: Duration) -> Res {
        let end = Instant::now() + Duration::from_secs(30);
        while self.now() < until && Instant::now() < end {
            s.service()?;
            std::thread::sleep(tick);
        }
        Ok(())
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        self.done.store(true, SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const TICK: Duration = Duration::from_millis(10);

/// The record deferred: the workers killed while ST Final's chord still rings in the shared engine Into Yesterday 2's parts
/// joined restart with the engine's last record and those parts' snapshot prepared again: no failure listed, their sounds
/// there, selected on their channels, and they play.
#[test]
#[cfg(unix)] // killed by a signal
fn workers_killed_in_a_ring_out_restart_with_their_sounds() -> Res {
    let Some(fx) = fx("stress-restart")? else { return Ok(()) };
    let Some(worker) = std::env::var("OSCAIRN_VERSIONS_WORKER").ok().filter(|p| !p.is_empty()) else { return Ok(()) };
    place(&worker, 0);
    let (big, organ) = (fx.big()?, fx.organ()?);
    let Rig { audio, mut s } = session(FRAMES)?;
    let audio = Audio::start(audio, Duration::from_micros(300), None);
    s.load_performance(&big, false)?;
    audio.serve(&mut s, audio.now() + 100, TICK)?;
    s.controller(64, 127, 0)?;
    s.note(true, 60, 0.8, 0)?;
    audio.serve(&mut s, audio.now() + 40, TICK)?;
    s.note(false, 60, 0.0, 0)?;
    s.load_performance(&organ, false)?;
    audio.serve(&mut s, audio.now() + 10, TICK)?;
    kill_workers()?;
    s.controller(64, 0, 0)?;
    // Restarted: no failure listed, and each organ node's sounds readable (a worker still restarting refuses them).
    let (mut why, mut there) = (String::new(), std::collections::BTreeMap::new());
    for i in 0..800 {
        s.service()?;
        std::thread::sleep(Duration::from_millis(5));
        why = s.session_status().failures.first().map(|f| f.reason.clone()).unwrap_or_default();
        if !why.is_empty() || i < 60 {
            continue; // a supervisor sees its worker's death within a tick, then restarts it
        }
        let names: Vec<(u32, String)> = s.graph().nodes().filter_map(|(id, _)| s.node_name(id).map(|n| (id, n.to_owned()))).collect();
        there.clear();
        let mut readable = true;
        for (id, name) in names.iter().filter(|(_, n)| n.starts_with("organ ")) {
            match s.sounds(*id) {
                Ok(sounds) => {
                    let want = format!("Organ {}", &name[6..]);
                    there.insert(name.clone(), sounds.contexts.iter().any(|c| c.name == want && c.selected_channels != 0));
                }
                Err(e) => {
                    why = e;
                    readable = false;
                }
            }
        }
        if readable {
            why.clear();
            break;
        }
    }
    assert!(why.is_empty() && there.len() == 2, "the workers killed restart: {why}, {there:?}");
    assert!(there.values().all(|ok| *ok), "after the restart each organ's sound is there, selected: {there:?}");
    let from = audio.now();
    s.note(true, 60, 0.8, 0)?;
    audio.serve(&mut s, audio.now() + 200, TICK)?;
    s.note(false, 60, 0.0, 0)?;
    assert!(audio.peak(from + 100, from + 200) > 0.0, "after the restart the new Performance plays");
    Ok(())
}

/// The unit's intermittent cut to digital zero (ST Final -> Into Yesterday 2, # Organ -> Nameless Piano): one engine all along,
/// each run opening its first Performance, then a chord held by the pedal, then the change at any point of a control tick; the
/// audio thread rendering on its own, blocks paced faster than a device's. The chord must ring on: it still sounds 0.8 s after.
#[test]
fn a_pedaled_chord_rings_on_through_every_change_among_the_units_shapes() -> Res {
    let Some(fx) = fx("stress-race")? else { return Ok(()) };
    let mut rng = Rng(seed());
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (big, organ, organ2, piano) = (fx.big()?, fx.organ()?, fx.organ()?, fx.piano()?);
        let cases = [("ST Final -> Into Yesterday 2", &big, &organ), ("# Organ -> Nameless Piano", &organ2, &piano), ("Nameless Piano -> # Organ", &piano, &organ2), ("ST Final -> Nameless Piano", &big, &piano), ("Nameless Piano -> ST Final", &piano, &big)];
        let runs: usize = std::env::var("OSCAIRN_RINGOUT_RUNS").ok().and_then(|r| r.parse().ok()).unwrap_or(10).max(1);
        let Rig { audio, mut s } = session(FRAMES)?;
        let audio = Audio::start(audio, Duration::from_micros(300), None);
        let mut cuts = 0;
        for run in 0..runs {
            let (what, a, b) = cases[run % cases.len()];
            let tick = Duration::from_millis(2 + rng.below(24));
            s.set_budget(if run % 3 != 0 { Budget { cpu: 4.0, ..Budget::default() } } else { Budget::default() })?; // mostly with a budget, as on a device
            s.load_performance(a, false).map_err(|e| format!("{name}, {what}: the first Performance opens: {e}"))?;
            audio.serve(&mut s, audio.now() + 100, tick)?;
            s.all_notes_off();
            audio.serve(&mut s, audio.now() + 40, tick)?;
            s.controller(64, 127, 0)?;
            for k in [48, 60, 64, 67] {
                s.note(true, k, 0.8, 0)?;
            }
            audio.serve(&mut s, audio.now() + 60, tick)?;
            for k in [48, 60, 64, 67] {
                s.note(false, k, 0.0, 0)?;
            }
            audio.serve(&mut s, audio.now() + 40 + rng.below(8) as usize, tick)?;
            std::thread::sleep(Duration::from_micros(rng.below(tick.as_micros() as u64)));
            let at = audio.now();
            let refused = s.load_performance(b, false).err();
            let loaded = audio.now();
            audio.serve(&mut s, loaded + 375, tick)?;
            assert!(refused.is_none(), "{name}, {what}: the change opens: {refused:?}");
            let (before, after) = (audio.peak(at - 20, at), audio.peak(loaded + 300, loaded + 375));
            if before == 0.0 || after == 0.0 {
                cuts += 1;
                eprintln!("{name}, {what}, run {run} (tick {tick:?}): level before {before:.5}, 300 blocks after the change {after:.5}: {:?}", s.session_status().notices);
            }
            s.controller(64, 0, 0)?;
            audio.serve(&mut s, audio.now() + 20, tick)?;
        }
        println!("{name}: {cuts} of {runs} changes cut a pedaled chord");
        assert_eq!(cuts, 0, "{name}: a pedaled chord rings on through every change");
    }
    Ok(())
}

/// The pids of this process's workers, killed, then waited for until they are dead and not yet reaped (WNOWAIT: their
/// supervisor reaps them), before a supervisor's tick (every 10 ms) can have seen it.
#[cfg(unix)]
#[allow(unsafe_code)] // libc's waitid; the crate denies unsafe elsewhere
fn kill_and_wait_for_death() -> Res {
    let pids: Vec<i32> = workers().iter().filter_map(|p| p.parse().ok()).collect();
    assert!(!pids.is_empty(), "the Performance plays in workers");
    kill_workers()?;
    for pid in pids {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            // SAFETY: a zeroed siginfo is valid input; waitid fills it.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: our own child's pid, a siginfo of ours.
            let found = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
            // SAFETY: si_pid is read after a successful waitid.
            if found != 0 || unsafe { info.si_pid() } == pid || Instant::now() > end {
                break;
            }
            std::thread::yield_now();
        }
    }
    Ok(())
}

/// What a switch after a worker's death or stop must have done: its plugins hold the document's state (each delay's time and
/// each plain instrument's gain, save's values for variant 1), a notice says they had stopped, and it sounds.
fn opened_with_the_documents_state(g: &mut Rig, how: &str) -> Res {
    let names: Vec<(u32, String)> = g.graph().nodes().filter_map(|(id, _)| g.node_name(id).map(|n| (id, n.to_owned()))).collect();
    for (id, name) in &names {
        if name.starts_with("delay 1-") {
            assert!((g.parameter(*id, 1)? - 0.13).abs() < 1e-6, "{how}: {name} holds the document's state");
        }
        if name == "instrument 1-1" || name == "instrument 1-3" {
            assert!((g.parameter(*id, 7)? - 0.4).abs() < 1e-6, "{how}: {name} holds the document's state");
        }
    }
    assert!(g.session_status().notices.iter().any(|n| n.contains("had stopped")), "{how}: a notice says the plugins had stopped: {:?}", g.session_status().notices);
    g.note(true, 40, 0.9, 0)?;
    let mut peak = 0f32;
    for _ in 0..400 {
        if peak >= 1e-4 {
            break;
        }
        let (l, _) = block(g, FRAMES)?;
        peak = peak.max(l.iter().fold(0f32, |m, v| m.max(v.abs())));
        if peak < 1e-4 {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    assert!(peak >= 1e-4, "{how}: and it sounds: peak {peak}");
    Ok(())
}

/// Every worker killed at the moment of a switch, before a supervisor's tick has seen it: the next Performance opens all the
/// same, its plugins loaded afresh where it would have taken over the dead instances, with the document's state, it sounds,
/// and a notice says which had stopped. Before, the restore into a dead instance threw "connection lost".
#[test]
#[cfg(unix)]
fn a_switch_at_every_workers_death_opens() -> Res {
    let Some(fx) = fx("stress-kill")? else { return Ok(()) };
    for (name, worker, hosts) in placements().into_iter().filter(|p| !p.1.is_empty()) {
        place(&worker, hosts);
        let p = [fx.save(0, 4)?, fx.save(1, 4)?];
        for round in 0..3 {
            let mut g = session(FRAMES)?;
            g.load_performance(&p[0], false)?;
            blocks(&mut g, FRAMES, 8)?;
            kill_and_wait_for_death()?;
            let began = Instant::now();
            g.load_performance(&p[1], false).map_err(|e| format!("{name}: a switch at a worker's death opens (round {round}): {e}"))?;
            assert!(began.elapsed() < Duration::from_secs(30), "{name}: and it waited out no reply timeout");
            opened_with_the_documents_state(&mut g, &format!("{name}, round {round}"))?;
        }
    }
    Ok(())
}

/// Every worker STOPPED at the moment of a switch, alive and not answering: the restore into its instance gets no reply (round
/// 0), or its connection drops as it is then killed while the open waits on it (round 1). The open fails that worker as its
/// supervisor would, loads its plugins afresh with the document's state, and opens, with the notice, and sounds; it waits out no
/// reply timeout (30 s).
#[test]
#[cfg(unix)]
fn a_switch_at_every_worker_stopped_opens() -> Res {
    let Some(fx) = fx("stress-stop")? else { return Ok(()) };
    for (name, worker, hosts) in placements().into_iter().filter(|p| !p.1.is_empty()) {
        place(&worker, hosts);
        let p = [fx.save(0, 4)?, fx.save(1, 4)?];
        for round in 0..2 {
            // Not round 0 with plugin hosts: a fresh load picked into a stopped host waits out a load's full 30 s (no audio runs here
            // to fail it for blocks missed), which is how any load into a hung host fares, not this case.
            if round == 0 && hosts > 0 {
                continue;
            }
            let mut g = session(FRAMES)?;
            g.load_performance(&p[0], false)?;
            blocks(&mut g, FRAMES, 8)?;
            let pids = workers();
            assert!(!pids.is_empty(), "{name}: the Performance plays in workers");
            assert!(std::process::Command::new("kill").arg("-STOP").args(&pids).status().map_err(|e| e.to_string())?.success());
            let killer = (round == 1).then(|| {
                let pids = pids.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(300));
                    let _ = std::process::Command::new("kill").arg("-9").args(&pids).stderr(std::process::Stdio::null()).status();
                })
            });
            let asked = Instant::now();
            let opened = g.load_performance(&p[1], false);
            let took = asked.elapsed();
            if let Some(k) = killer {
                let _ = k.join();
            }
            let _ = std::process::Command::new("kill").arg("-CONT").args(&pids).stderr(std::process::Stdio::null()).status(); // those the open did not fail answer again
            opened.map_err(|e| format!("{name}: a switch at a worker stopped (round {round}) opens: {e}"))?;
            println!("{name}: a switch at {} workers stopped (round {round}) opened in {took:.2?}", pids.len());
            assert!(took < Duration::from_secs(30), "{name}: and it waited out no reply timeout (30 s): {took:?}");
            opened_with_the_documents_state(&mut g, &format!("{name}, stopped, round {round}"))?;
        }
    }
    Ok(())
}

/// A Performance whose workers were given up (on the unit: failed as too slow, again and again): the next one opens on
/// instances of its own, not into the failed shared engines, which refused every later Performance using those plugins
/// ("cannot restore ... not restarted").
#[test]
#[cfg(unix)] // killed by a signal
fn a_performance_whose_workers_were_given_up_does_not_refuse_the_next() -> Res {
    let Some(fx) = fx("stress-given-up")? else { return Ok(()) };
    for (name, worker, hosts) in placements().into_iter().filter(|p| !p.1.is_empty()) {
        place(&worker, hosts);
        let p = [fx.save(0, 4)?, fx.save(1, 4)?];
        let mut g = session(FRAMES)?;
        g.load_performance(&p[0], false)?;
        let mut why = String::new();
        for _ in 0..8 {
            if why.contains("not restarted") {
                break;
            }
            kill_workers()?;
            for i in 0..300 {
                if why.contains("not restarted") {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
                why = g.session_status().failures.first().map(|f| f.reason.clone()).unwrap_or_default();
                if i > 20 && why.is_empty() {
                    break;
                }
            }
        }
        assert!(why.contains("not restarted"), "{name}: the first Performance's workers given up: {why}");
        g.load_performance(&p[1], false).map_err(|e| format!("{name}: the next Performance opens past its failed instances: {e}"))?;
    }
    Ok(())
}

/// Many switches, prepares and refusals at random, with the budget changed between, under a rendering audio thread that plays
/// random keys into each block; with workers, a thread also kills one now and then, so failures and restarts race the loads.
/// Most changes open, and the audio thread rendered. The count is bounded (30 switches, times OSCAIRN_STRESS).
#[test]
fn a_random_run_of_switches_prepares_and_refusals() -> Res {
    let Some(fx) = fx("stress-random")? else { return Ok(()) };
    let mut rng = Rng(seed());
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut performances = vec![fx.save(0, 4)?, fx.save(1, 4)?, fx.save(2, 4)?];
        performances.push(fx.save(3, 12)?); // heavy: more than the budget's cores
        let Rig { audio, mut s } = session(FRAMES)?;
        let audio = Audio::start(audio, Duration::from_micros(300), Some(rng.next() | 1));
        let stop = Arc::new(AtomicBool::new(false));
        let killed = Arc::new(AtomicUsize::new(0));
        let killer = (!worker.is_empty()).then(|| {
            let (stop, killed, mut krng) = (stop.clone(), killed.clone(), Rng(rng.next() | 1));
            std::thread::spawn(move || {
                while !stop.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(300 + krng.below(1200)));
                    let pids = workers();
                    if let Some(pid) = pids.get(krng.below(pids.len() as u64) as usize) {
                        if std::process::Command::new("kill").args(["-9", pid]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success()) {
                            killed.fetch_add(1, SeqCst);
                        }
                    }
                }
            })
        });
        let switches = 30 * std::env::var("OSCAIRN_STRESS").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).max(1);
        let (mut opened, mut refused, mut prepared) = (0, 0, 0);
        let serve = |s: &mut Session, ms: u64| -> Res {
            let end = Instant::now() + Duration::from_millis(ms);
            loop {
                s.service()?;
                std::thread::sleep(Duration::from_millis(2));
                if Instant::now() >= end {
                    return Ok(());
                }
            }
        };
        for _ in 0..switches {
            let to = &performances[rng.below(performances.len() as u64) as usize];
            let step = (|| -> Res {
                match rng.below(6) {
                    0 => s.set_budget(Budget::default())?,
                    1 => s.set_budget(Budget { cpu: 4.0, ..Budget::default() })?, // generous: changes overlap, ringing out
                    2 => {
                        let both = s.estimate("")?.memory + s.estimate(to)?.memory - 1;
                        s.set_budget(Budget { cpu: 4.0, memory: both, ..Budget::default() })?; // a cut: opened at once
                    }
                    3 => s.set_budget(Budget { cpu: 0.02, ..Budget::default() })?, // the heavy one, and maybe the others, refused
                    _ => {}
                }
                if rng.below(3) == 0 && s.prepare_performance(to)? {
                    prepared += 1;
                    serve(&mut s, rng.below(20))?;
                }
                s.load_performance(to, false)
            })();
            match step {
                Ok(()) => opened += 1,
                Err(e) => {
                    refused += 1;
                    if std::env::var("OSCAIRN_STRESS_VERBOSE").is_ok() {
                        eprintln!("refused: {e}");
                    }
                }
            }
            if rng.below(4) == 0 {
                s.note(true, rng.below(128) as i32, 0.9, 0)?;
            }
            serve(&mut s, rng.below(40))?; // the next change often comes while this one still rings out
        }
        s.set_budget(Budget::default())?;
        serve(&mut s, 200)?;
        stop.store(true, SeqCst);
        if let Some(k) = killer {
            let _ = k.join();
        }
        let rendered = audio.now();
        assert!(opened > switches / 4, "{name}: most changes opened: {opened} of {switches}");
        assert!(rendered > 0, "{name}: the audio thread rendered");
        println!("{name}: {switches} switches: {opened} opened ({prepared} prepared ahead), {refused} refused, {rendered} blocks, {} workers killed", killed.load(SeqCst));
    }
    Ok(())
}
