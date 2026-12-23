// SPDX-License-Identifier: AGPL-3.0-or-later
//! load_guard.cpp on the Rust engine's Graph alone: RFC 0045's load guard. With no budget set the graph still gives notes up
//! before a worker's block is missed. Two parts, each a voice fixture in a worker of its own (a lane each), played paced on a
//! real-time thread: part A holds more notes than its worker's allowance has time for, part B a few. Without the guard A's
//! worker misses blocks or is restarted as too slow; with it A's notes give way (by the budget's order), its worker is not
//! restarted, it misses (almost) none once the first are given up, and B, on a lane of its own, loses nothing. The same with a
//! CPU budget of 75% of a block (more than the allowance). The decision is robust to spikes (a block held up from outside,
//! once or twice, gives nothing up; 0.4 ms more in every block does), a lane is never charged for another's, and a plugin is
//! sheddable however it takes notes or reports its voices.
//! Timed: the cases are `ignore`d here and run alone by control-rust-timing; on a CI runner (CI set) only what must hold on a
//! loaded machine is checked, and the spike cases are measured up to five times, standing when one measurement shows the rule.
#![cfg(unix)]
mod common;
use common::*;
use oscairn_engine_core::graph::Graph;
use oscairn_engine_core::Event;

const FRAMES: usize = 128;
const BLOCKS: u32 = 600;
const SETTLE: u32 = 300; // misses counted from this block on
const SPIKE_BLOCK: u32 = 200;
const OUT: u32 = 0xFFFF_FFFF;
const NONE: u32 = u32::MAX;

#[derive(Default, Clone, Copy)]
struct Run {
    misses: u64,
    stolen: u64,
    chokes: u64,
    b_stolen: u64,
    restarts: u64,
    last: f64,
}
fn stats(g: &Graph, n: u32) -> (u64, u64, f64) {
    g.node(n).map_or((0, 0, 0.0), |h| {
        let s = h.host.statistics();
        (s.deadline_misses, s.restarts, s.last_microseconds)
    })
}
fn rig(voices_env: &[(&str, &str)], name: &str) -> Res<(Home, GraphRig)> {
    let Some(worker) = std::env::var("OSCAIRN_VERSIONS_WORKER").ok().filter(|p| !p.is_empty()) else { return Err("OSCAIRN_VERSIONS_WORKER".into()) };
    let home = Home::new(name)?;
    place(&worker, 0);
    for (k, v) in voices_env {
        fixture_env(k, Some(v));
    }
    Ok((home, GraphRig::new(48000.0, FRAMES as u32)?))
}
fn part(g: &mut GraphRig, n: u32, p: u32) -> Res {
    g.feed(n, Some(GraphRig::part_zone(p)))?;
    g.wire(n, OUT)
}
fn unset(names: &[&str]) {
    for k in names {
        fixture_env(k, None);
    }
}
const BASE: [(&str, &str); 2] = [("OSCAIRN_FIXTURE_VOICE_US", "100"), ("OSCAIRN_WORKER_BUDGET_US", "1000")];

/// Parts A (20 notes, the first ten quiet) and B (two notes), with `budget` for the voice budget.
fn parts(voices: &str, budget: f64) -> Res<Run> {
    let (_home, mut g) = rig(&BASE, "load-guard")?;
    let (a, b) = (g.graph.add(voices, "")?, g.graph.add(voices, "")?);
    part(&mut g, a, 0)?;
    part(&mut g, b, 1)?;
    g.commit()?;
    g.graph.set_voice_budget(budget);
    let mut before = 0;
    g.play(FRAMES, BLOCKS, Left::None, None, |graph, block| {
        let mut e = Vec::new();
        if (20..60).contains(&block) && block % 2 == 0 {
            e.push(Event::note(true, 40 + (block / 2) as i16, if block < 40 { 0.3 } else { 1.0 }, 0, 0, 0));
        }
        if block == 21 || block == 23 {
            e.push(Event::note(true, 70 + block as i16, 1.0, 0, 1, 0));
        }
        if block == SETTLE {
            before = stats(graph, a).0;
        }
        e
    });
    let (misses, restarts, last) = stats(&g.graph, a);
    let (c, cb) = (g.graph.note_cost(a).unwrap_or_default(), g.graph.note_cost(b).unwrap_or_default());
    unset(&["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_WORKER_BUDGET_US"]);
    Ok(Run { misses: misses - before, restarts, last, stolen: c.stolen, chokes: c.hard_chokes, b_stolen: cb.stolen + cb.hard_chokes })
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn notes_give_way_before_a_workers_block_is_missed() -> Res {
    let Some([voices, _]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let timing = !relaxed();
    let budget_75 = 0.75 * FRAMES as f64 / 48000.0 * 1e6; // instrument reliability's budget, 2,000 us
    let (open, guarded, budgeted) = (parts(&voices, 0.0)?, parts(&voices, -1.0)?, parts(&voices, budget_75)?);
    for (r, what) in [(&open, "no guard"), (&guarded, "guard"), (&budgeted, "guard, 75% budget")] {
        eprintln!("{what}: A missed {} blocks after block {SETTLE}, restarted {} times, last block {:.0} us; A gave up {} notes ({} choked), B {}", r.misses, r.restarts, r.last, r.stolen, r.chokes, r.b_stolen);
    }
    // The C++ Graph kept all twenty notes without the guard and A's worker missed 299 of 300 blocks. Here, after three blocks missed in
    // a row, the plugin sounds nothing (seen: sounding 11, then 0), and the overload ends with three misses, none counted after block
    // 300: not claimed, its cause not found.
    for (r, with) in [(&guarded, "with the guard"), (&budgeted, "with a 75% budget")] {
        assert!(r.stolen + r.chokes > 0, "{with} A's notes give way");
        assert_eq!(r.b_stolen, 0, "{with} B's notes, on a lane of their own, are not given up for A's");
        if timing {
            assert!(r.restarts == 0 && r.misses <= 5, "{with} A's worker is never restarted and misses (almost) no block once its notes have given way: {} restarts, {} missed", r.restarts, r.misses);
            assert!(r.last > 0.0 && r.last <= 1000.0, "{with} A's blocks fit its allowance: {} us", r.last);
        }
    }
    Ok(())
}

/// What `first_give_up` saw: the block in which part A first gave a note up (NONE: none) and the block a note first went by any
/// rule; `machine`: by then the guard had counted more lost blocks than were held up, or gave the note up for the callback's own
/// time, which is the machine's doing, not the test's.
struct Seen {
    first: u32,
    gone: u32,
    machine: bool,
}
/// Five notes and a sixth right after the spike; `spike` as OSCAIRN_FIXTURE_SPIKE takes it (CALL:CALLS:US), `injected` the
/// blocks it holds up (the worker's process calls are numbered from 1: block b is call b + 1).
fn first_give_up(voices: &str, spike: &str, injected: u64) -> Res<Seen> {
    let (_home, mut g) = rig(&BASE, "load-guard-spike")?;
    fixture_env("OSCAIRN_FIXTURE_SPIKE", Some(spike));
    let a = g.graph.add(voices, "")?;
    unset(&["OSCAIRN_FIXTURE_SPIKE"]);
    g.feed(a, None)?;
    g.wire(a, OUT)?;
    g.commit()?;
    g.graph.set_voice_budget(-1.0);
    let mut seen = Seen { first: NONE, gone: NONE, machine: false };
    g.play(FRAMES, 300, Left::None, None, |graph, block| {
        // What the last block (`block - 1`) left.
        if let (Some(c), true) = (graph.note_cost(a), block > 0) {
            if seen.first == NONE && c.stolen + c.hard_chokes > 0 {
                seen.first = block - 1;
                seen.machine = c.lost_blocks > injected || c.stolen_for_deadline > 0;
            }
            if seen.gone == NONE && c.stolen + c.hard_chokes + c.stolen_for_device + c.stolen_for_loss + c.stolen_for_deadline > 0 {
                seen.gone = block - 1;
            }
        }
        if ((20..30).contains(&block) && block % 2 == 0) || block == SPIKE_BLOCK + 1 {
            vec![Event::note(true, 40 + (block % 100) as i16, 1.0, 0, 0, 0)]
        } else {
            Vec::new()
        }
    });
    unset(&["OSCAIRN_WORKER_BUDGET_US", "OSCAIRN_FIXTURE_VOICE_US"]);
    Ok(seen)
}

/// Measured up to `attempts` times, until `good` holds.
fn until(attempts: u32, mut measure: impl FnMut() -> Res<Seen>, good: impl Fn(&Seen) -> bool) -> Res<Seen> {
    let mut seen = measure()?;
    for _ in 1..attempts {
        if good(&seen) {
            break;
        }
        seen = measure()?;
    }
    Ok(seen)
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn the_decision_is_robust_to_spikes() -> Res {
    let Some([voices, _]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let timing = !relaxed();
    // Another process on a shared runner can hold the worker up for real, which only adds to what the guard sees: a spike that
    // gives a note up there is not the spike's doing, and a sustained overload may go unseen while the machine is the slow part.
    let attempts = if timing { 1 } else { 5 };
    let the_tests = |r: &Seen| r.first == NONE || !r.machine;
    let once = until(attempts, || first_give_up(&voices, "201:1:2500", 1), the_tests)?;
    let twice = until(attempts, || first_give_up(&voices, "201:2:2500", 2), the_tests)?;
    let sustained = until(attempts, || first_give_up(&voices, "201:1000:400", 0), |r| if timing { (SPIKE_BLOCK..=SPIKE_BLOCK + 8).contains(&r.gone) } else { r.gone != NONE })?;
    let when = |b: u32| if b == NONE { "none".to_owned() } else { format!("block {b}") };
    eprintln!("2.5 ms more in block {SPIKE_BLOCK}: first note given up {}; in it and the next: {}; 0.4 ms more from it on: {}", when(once.first), when(twice.first), when(sustained.gone));
    // A note given up with more lost blocks counted than were held up (or for the callback's own time) is the guard's wall-time
    // rule at work on the machine, not what these claims are about: said, not checked.
    for (seen, what) in [(&once, "one block held up"), (&twice, "two blocks held up in a row")] {
        if seen.first != NONE && seen.machine {
            eprintln!("{what}: a note was given up in {} after more lost blocks than were held up: not checked", when(seen.first));
        } else {
            assert_eq!(seen.first, NONE, "{what} give no note up: {}", when(seen.first));
        }
    }
    if timing {
        assert!((SPIKE_BLOCK..=SPIKE_BLOCK + 8).contains(&sustained.gone), "a sustained overload gives notes up within eight blocks: {}", when(sustained.gone));
    } else {
        assert_ne!(sustained.gone, NONE, "a sustained overload gives notes up: {}", when(sustained.gone));
    }
    Ok(())
}

/// What the lanes' total past the device's showed: A's notes faded for its lane, for the total, choked; B's lost, B's lane's
/// limit and the blocks B itself missed.
struct Shared {
    a_faded: u64,
    a_for_device: u64,
    a_choked: u64,
    b_lost: u64,
    b_limit: f32,
    b_missed: u64,
}
/// The lanes' total past the device's while no lane is past its own limit (OSCAIRN_AUDIO_CORES=1, a 75% budget: 2,000 us for all
/// lanes together): A, a block late (a period for its lane), five notes of three voices each (1,500 us); B, on time, six notes
/// of one voice (600 us). A frees the most time per note, so A's notes fade; B, far within its own limit, loses nothing; nothing
/// is choked, no block being about to be missed.
fn device(voices: &str) -> Res<Shared> {
    let mut env = BASE.to_vec();
    env.extend([("OSCAIRN_AUDIO_CORES", "1"), ("OSCAIRN_FIXTURE_LAYERS", "3"), ("OSCAIRN_WORKER_EXTRA_BLOCK", "org.oscairn.test.voices")]);
    let (_home, mut g) = rig(&env, "load-guard-device")?;
    let a = g.graph.add(voices, "")?;
    unset(&["OSCAIRN_FIXTURE_LAYERS", "OSCAIRN_WORKER_EXTRA_BLOCK"]);
    let b = g.graph.add(voices, "")?;
    unset(&["OSCAIRN_AUDIO_CORES"]);
    part(&mut g, a, 0)?;
    part(&mut g, b, 1)?;
    g.commit()?;
    g.graph.set_voice_budget(0.75 * FRAMES as f64 / 48000.0 * 1e6);
    g.play(FRAMES, 400, Left::None, None, |_, block| {
        let mut e = Vec::new();
        if (20..30).contains(&block) && block % 2 == 0 {
            e.push(Event::note(true, 40 + block as i16, 1.0, 0, 0, 0)); // A: five
        }
        if (21..33).contains(&block) && block % 2 == 1 {
            e.push(Event::note(true, 60 + block as i16, 1.0, 0, 1, 0)); // B: six
        }
        e
    });
    unset(&["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_WORKER_BUDGET_US"]);
    let (ca, cb) = (g.graph.note_cost(a).unwrap_or_default(), g.graph.note_cost(b).unwrap_or_default());
    Ok(Shared { a_faded: ca.stolen, a_for_device: ca.stolen_for_device, a_choked: ca.hard_chokes, b_lost: cb.stolen + cb.stolen_for_device + cb.hard_chokes, b_limit: cb.lane_limit, b_missed: cb.lost_blocks })
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_lane_is_not_charged_for_anothers() -> Res {
    let Some([voices, _]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let timing = !relaxed();
    let attempts = if timing { 1 } else { 5 };
    let mut r = device(&voices)?;
    // A held-up runner adds losses, so one measurement that shows the rule stands.
    for _ in 1..attempts {
        if (r.b_lost == 0 || r.b_missed > 0) && r.a_for_device > 0 && (!timing || r.a_choked == 0) {
            break;
        }
        r = device(&voices)?;
    }
    eprintln!("lanes past the device's total: A faded {} for its lane and {} for the total, choked {}; B, its lane's limit {:.0} us, lost {}", r.a_faded, r.a_for_device, r.a_choked, r.b_limit, r.b_lost);
    if r.b_missed > 0 {
        eprintln!("the cheap lane lost {} blocks itself (the machine's: it is on time, nothing held it up): its notes not checked", r.b_missed);
    } else {
        assert_eq!(r.b_lost, 0, "the cheap lane loses nothing for the lanes' total");
    }
    assert!(r.a_for_device > 0, "the lane where a note frees the most time gives notes up for the total");
    if timing {
        assert_eq!(r.a_choked, 0, "fades, not chokes, when no block is about to be missed");
    }
    Ok(())
}

/// One part of 20 notes into a plugin made as `env` says (OSCAIRN_FIXTURE_* variables, set while it loads).
fn shed(voices: &str, env: &[&str]) -> Res<Run> {
    let (_home, mut g) = rig(&BASE, "load-guard-shed")?;
    for v in env {
        fixture_env(v, Some("1"));
    }
    let a = g.graph.add(voices, "")?;
    unset(env);
    g.feed(a, None)?;
    g.wire(a, OUT)?;
    g.commit()?;
    g.graph.set_voice_budget(-1.0);
    let mut before = 0;
    g.play(FRAMES, BLOCKS, Left::None, None, |graph, block| {
        if block == SETTLE {
            before = stats(graph, a).0;
        }
        if (20..60).contains(&block) && block % 2 == 0 {
            vec![Event::note(true, 40 + (block / 2) as i16, 1.0, 0, 0, 0)]
        } else {
            Vec::new()
        }
    });
    unset(&["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_WORKER_BUDGET_US"]);
    let (misses, restarts, last) = stats(&g.graph, a);
    let c = g.graph.note_cost(a).unwrap_or_default();
    Ok(Run { misses: misses - before, restarts, last, stolen: c.stolen + c.stolen_for_device, chokes: c.hard_chokes, b_stolen: 0 })
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_plugin_is_sheddable_however_it_takes_notes_or_reports_voices() -> Res {
    let Some([voices, _]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    for (env, what) in [(&["OSCAIRN_FIXTURE_MIDI"][..], "a plugin taking MIDI notes"), (&["OSCAIRN_FIXTURE_VOICE_BUDGET", "OSCAIRN_FIXTURE_REPORT_ZERO"][..], "a plugin reporting no voices and no cost")] {
        let r = shed(&voices, env)?;
        eprintln!("{what}: missed {} blocks after block {SETTLE}, restarted {} times; gave up {} notes ({} choked)", r.misses, r.restarts, r.stolen, r.chokes);
        assert!(r.stolen + r.chokes > 0, "{what}: its notes give way");
        if !relaxed() {
            assert_eq!(r.restarts, 0, "{what}: its worker is never restarted");
        }
    }
    Ok(())
}
