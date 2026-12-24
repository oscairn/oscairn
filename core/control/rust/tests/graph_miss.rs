// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_miss.cpp on the Rust engine's Graph alone: RFC 0045's miss policy. One long block in a worker (the fixture's
//! KICK_FIXTURE_STALL: 150 ms in its 30th block, against a 30 ms allowance) costs only a dropout of that part. The block it stalls
//! in is silenced after the allowance and the blocks after it while it is busy are not handed over, but no panic follows: a note
//! held through it sounds afterwards; a note off sent while it is busy takes effect afterwards (a release tail that decays); a note
//! on sent then sounds afterwards; the dropout fades out and in with no step larger than about 1 ms's share of the sound; with the
//! extra block too. The carry of a busy worker's events is one block's: past it, the oldest events that are not releases go and a
//! release kept takes effect, and only a release lost makes the block one whose events were lost.
//! (Two parts sharing one Basic Synth through the stalling worker are in shared_parts.rs's neighborhood: not here.)
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::Event;
use std::time::Duration;

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
const GAIN: f32 = 0.5; // the fixture's sound while a note is held, in its own output
const SYNTH: &str = "org.kick.test.synth";
const TAIL: &str = "org.kick.test.tail";

/// One block of a run: its left channel, and whether the worker was busy (the block not handed over) or silenced.
struct Block {
    l: Vec<f32>,
    busy: bool,
    silent: bool,
}
struct Run {
    blocks: Vec<Block>,
    busy: u64,
    silent: u64,
    miss_panics: u64,
    dropped: u64,
    first_busy: i32,
    last_busy: i32,
}
fn peak(b: &Block) -> f32 {
    b.l.iter().fold(0.0, |p, x| p.max(x.abs()))
}
/// The node's statistics as the worker keeps them: (busy blocks, silent blocks, panics after a miss, dropped events).
fn counts(g: &GraphRig, n: u32) -> (u64, u64, u64, u64) {
    let s = g.graph.node(n).map(|h| h.host.worker_statistics()).expect("the node is there");
    (s.busyBlocks, s.silentBlocks, s.missPanics, s.droppedEvents)
}

/// 200 blocks of a graph's node, about 1 ms apart so the stall's real time passes; `events` gives each block's, knowing whether the
/// worker was busy in the two blocks before (in the stall, not a stray miss). The stall is the longest row of blocks not handed
/// over (first_busy to last_busy): a loaded machine may miss another block or two besides.
fn play(g: &mut GraphRig, node: u32, events: impl FnMut(i32, bool) -> Vec<Event>) -> Run {
    play_with(g, node, events, |_, _| {})
}
/// `play`, with `between` called before each block with the graph (the block's number first).
fn play_with(g: &mut GraphRig, node: u32, mut events: impl FnMut(i32, bool) -> Vec<Event>, mut between: impl FnMut(i32, &mut GraphRig)) -> Run {
    let (mut blocks, mut row, mut first, mut last) = (Vec::new(), 0, -1, -1);
    for i in 0..200 {
        between(i, g);
        let before = counts(g, node);
        let e = events(i, row >= 2);
        let (_, l, _) = g.block(FRAMES, &e);
        g.graph.service();
        let after = counts(g, node);
        let b = Block { l, busy: after.0 > before.0, silent: after.1 > before.1 };
        row = if b.busy { row + 1 } else { 0 };
        if row > last - first + 1 || (row != 0 && last < 0) {
            first = i - row + 1;
            last = i;
        }
        blocks.push(b);
        std::thread::sleep(Duration::from_millis(1));
    }
    let s = counts(g, node);
    Run { blocks, busy: s.0, silent: s.1, miss_panics: s.2, dropped: s.3, first_busy: first, last_busy: last }
}
fn single(worker: &str, fixture: &str, id: &str, events: impl FnMut(i32, bool) -> Vec<Event>) -> Res<Run> {
    place(worker, 0);
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    let n = g.graph.add(fixture, id)?;
    g.feed(n, None)?;
    g.wire(n, 0xFFFF_FFFF)?;
    g.commit()?;
    Ok(play(&mut g, n, events))
}
/// The stall happened as set: a block silenced after waiting, then blocks not handed over, then blocks heard again.
fn stalled(r: &Run, name: &str) -> bool {
    // A loaded machine sleeps long between blocks at times.
    let ok = r.first_busy > 0 && r.busy >= 3 && r.silent > r.busy && r.last_busy - r.first_busy >= 2 && r.last_busy < 180;
    eprintln!("{name}: silent {}, busy {}, panics after a miss {}, dropped events {}", r.silent, r.busy, r.miss_panics, r.dropped);
    assert!(ok, "{name}: the stall silenced a block and the worker was busy for the next: silent {}, busy {}", r.silent, r.busy);
    ok
}
/// The run's last block heard whole: neither it nor the two before it missed (a loaded machine may miss another block besides the
/// stall; with the extra block a miss is heard a block later and fades in after).
fn last(r: &Run) -> &Block {
    (2..r.blocks.len()).rev().find(|&i| !r.blocks[i - 2..=i].iter().any(|b| b.busy || b.silent)).map_or_else(|| &r.blocks[r.blocks.len() - 1], |i| &r.blocks[i])
}
/// The largest step between neighboring samples from block `from` on.
fn steepest(r: &Run, from: usize) -> f32 {
    let (mut step, mut previous) = (0f32, r.blocks[from].l[0]);
    for b in &r.blocks[from..] {
        for &x in &b.l {
            step = step.max((x - previous).abs());
            previous = x;
        }
    }
    step
}

fn setup(extra: bool) {
    // Times far from a busy machine's noise: a 30 ms allowance, a 150 ms stall (under the 250 ms hang limit).
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("30000"));
    fixture_env("KICK_FIXTURE_STALL", Some("30:150000"));
    // The extra block plays each block a period later and waits a period more: the same policy.
    fixture_env("OSCAIRN_WORKER_EXTRA_BLOCK", extra.then_some("org.kick.test.synth,org.kick.test.tail"));
}
fn rig(name: &str, extra: bool) -> Res<Option<(Home, String, String)>> {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(None) };
    let home = Home::new(name)?;
    setup(extra);
    Ok(Some((home, fixture, worker)))
}

/// A note held through the stall sounds after it, with no panic, faded out and in.
fn held(extra: bool) -> Res {
    let name = if extra { "held, extra block" } else { "held" };
    let Some((_home, fixture, worker)) = rig("miss-held", extra)? else { return Ok(()) };
    let r = single(&worker, &fixture, SYNTH, |i, _| if i == 5 { vec![Event::note(true, 60, 0.8, 0, 0, 0)] } else { Vec::new() })?;
    if !stalled(&r, name) {
        return Ok(());
    }
    assert_eq!(r.miss_panics, 0, "{name}: no panic after the missed blocks");
    let level = peak(&r.blocks[20]); // the note's level in the graph's output, before the stall
    assert!(level > 0.0 && peak(last(&r)) == level && last(&r).l[0] == level, "{name}: the note held through the stall sounds after it: {}", peak(last(&r)));
    // 1 ms is 48 frames: the fade's steps are the sound's 48th, against the whole sound for a cut.
    let (bound, step) = (level / 48.0 * 1.01, steepest(&r, 10)); // past the note on and the worker's 10 ms first fade-in
    assert!(step <= bound, "{name}: the dropout fades out and in, no step larger than {bound}: {step}");
    // In the block silenced after waiting, played in the first busy block with the extra block.
    let faded = [r.first_busy - 1, r.first_busy].iter().any(|&i| r.blocks[i as usize].l.iter().any(|&x| x > 0.0 && x < level));
    assert!(faded, "{name}: the silenced block fades the sound out");
    Ok(())
}
#[test]
fn a_note_held_through_a_stall_sounds_after_it_faded_out_and_in() -> Res {
    held(false)
}
#[test]
fn a_note_held_through_a_stall_sounds_after_it_with_the_extra_block() -> Res {
    held(true)
}

/// A note off sent while the worker is busy takes effect after it: the tail instrument's release decays to silence.
fn released(extra: bool) -> Res {
    let name = if extra { "released, extra block" } else { "released" };
    let Some((_home, fixture, worker)) = rig("miss-released", extra)? else { return Ok(()) };
    let mut sent = -1;
    let r = single(&worker, &fixture, TAIL, |i, busy| {
        if i == 5 {
            return vec![Event::note(true, 60, 0.8, 0, 0, 0)];
        }
        if busy && sent < 0 {
            sent = i;
            return vec![Event::note(false, 60, 0.0, 17, 0, 0)];
        }
        Vec::new()
    })?;
    if !stalled(&r, name) {
        return Ok(());
    }
    assert!(sent > 0 && r.blocks[sent as usize].busy, "{name}: the note off went into a block not handed over");
    assert_eq!(r.miss_panics, 0, "{name}: no panic after the missed blocks");
    // The tail decays over 1,024 frames from the block heard after the stall.
    let level = peak(&r.blocks[20]);
    let from = r.last_busy as usize + 1;
    let decaying = r.blocks[from..r.blocks.len().min(from + 11)].iter().any(|b| b.l.iter().any(|&x| x > level * 0.02 && x < level * 0.9));
    assert!(decaying, "{name}: the release decays after the stall, not cut by a panic");
    assert_eq!(peak(last(&r)), 0.0, "{name}: and ends");
    Ok(())
}
#[test]
fn a_note_off_sent_while_busy_takes_effect_after_the_stall() -> Res {
    released(false)
}
#[test]
fn a_note_off_sent_while_busy_takes_effect_after_the_stall_with_the_extra_block() -> Res {
    released(true)
}

/// A note on sent while the worker is busy sounds after it.
fn started(extra: bool) -> Res {
    let name = if extra { "started, extra block" } else { "started" };
    let Some((_home, fixture, worker)) = rig("miss-started", extra)? else { return Ok(()) };
    let mut sent = -1;
    let r = single(&worker, &fixture, SYNTH, |i, busy| {
        if busy && sent < 0 {
            sent = i;
            return vec![Event::note(true, 60, 0.8, 90, 0, 0)];
        }
        Vec::new()
    })?;
    if !stalled(&r, name) {
        return Ok(());
    }
    assert!(sent > 0 && r.blocks[sent as usize].busy, "{name}: the note on went into a block not handed over");
    assert_eq!(r.miss_panics, 0, "{name}: no panic after the missed blocks");
    assert!(peak(last(&r)) > 0.0 && last(&r).l[0] == peak(last(&r)), "{name}: the note on sent during the stall sounds after it: {}", peak(last(&r)));
    Ok(())
}
#[test]
fn a_note_on_sent_while_busy_sounds_after_the_stall() -> Res {
    started(false)
}
#[test]
fn a_note_on_sent_while_busy_sounds_after_the_stall_with_the_extra_block() -> Res {
    started(true)
}

/// The carry is one block's events. Past it the oldest that are not releases go, and the release kept takes effect; a release that
/// does not fit is a block whose events were lost.
#[test]
#[allow(unsafe_code)] // the worker plugin's process, on this one thread
fn the_carry_of_a_busy_worker_is_one_blocks_events() -> Res {
    let Some((_home, fixture, worker)) = rig("miss-carry", false)? else { return Ok(()) };
    let mut policy = oscairn_engine_core::placement_policy();
    policy.worker = worker;
    for releases in [false, true] {
        let name = if releases { "carry full of releases" } else { "carry overflowing" };
        let h = oscairn_engine_core::load_in_worker(&policy, &fixture, TAIL, RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message)?;
        let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
        let out = [l.as_mut_ptr(), r.as_mut_ptr()];
        let (mut busy_blocks, mut heard_after, mut lost, mut decaying) = (0, 0, false, false);
        for i in 0..200 {
            let mut e = Vec::new();
            if i == 5 {
                e.push(Event::note(true, 60, 0.8, 0, 0, 0));
            }
            let busy = busy_blocks > 0 && busy_blocks < 4;
            if busy && busy_blocks == 1 && !releases {
                e.push(Event::note(false, 60, 0.0, 3, 0, 0)); // first, so the oldest
            }
            if busy {
                for k in 0..600u32 {
                    e.push(if releases { Event::midi_at(0x80, (k % 128) as u8, 0, 5, 0) } else { Event::midi_at(0xb0, 1, (k % 128) as u8, 5, 0) });
                }
            }
            let before = h.worker_statistics().busyBlocks;
            // SAFETY: two channels of FRAMES, the events as many as the count says; this thread alone calls it.
            let ok = unsafe { h.process(std::ptr::null(), 0, out.as_ptr(), 2, FRAMES as u32, e.as_ptr().cast(), e.len() as u32, std::ptr::null()) };
            if h.worker_statistics().busyBlocks > before {
                busy_blocks += 1;
            } else if busy_blocks > 0 {
                heard_after += 1;
                decaying = decaying || (heard_after < 12 && l.iter().any(|&x| x > 0.01 && x < GAIN * 0.9));
            }
            if !ok && busy && !h.events_kept() {
                lost = true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let dropped = h.worker_statistics().droppedEvents;
        eprintln!("{name}: busy {busy_blocks}, dropped events {dropped}");
        assert!(busy_blocks >= 4, "{name}: the events went into blocks not handed over");
        assert!(dropped >= 1800 - 1057, "{name}: the carry holds one block's events, the rest dropped: {dropped}");
        if releases {
            assert!(lost, "{name}: a release that does not fit makes a block whose events were lost");
        } else {
            assert!(!lost, "{name}: dropping events that are not releases loses nothing a reset is due for");
            assert!(decaying && l[FRAMES - 1] == 0.0, "{name}: the note off kept takes effect after the stall, the oldest of the rest dropped");
        }
    }
    Ok(())
}

/// Two parts sharing one Basic Synth in a worker that stalls a block: both keep their notes.
#[test]
fn two_parts_sharing_one_synth_in_a_stalling_worker_keep_their_notes() -> Res {
    use oscairn_engine_core::context::{Engine, SoundContext};
    use oscairn_engine_core::graph::Zone;
    use oscairn_engine_core::pool::Host;
    let Some([synth, stalling]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_STALLING_WORKER"]) else { return Ok(()) };
    let _home = Home::new("miss-shared")?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("30000"));
    fixture_env("OSCAIRN_WORKER_EXTRA_BLOCK", None);
    fixture_env("OSCAIRN_TEST_WORKER_STALL", Some("30:150000"));
    place(&stalling, 0);
    let mut loader = GraphRig::new(RATE, FRAMES as u32)?;
    let plugin = loader.graph.add(&synth, "")?;
    fixture_env("OSCAIRN_TEST_WORKER_STALL", None);
    let host = loader.graph.node(plugin).expect("the node is there").host.clone();
    let bus = SoundContext::bus_parameter(&host).ok_or("the Basic Synth has no output bus parameter")?;
    let engine = Engine::new(host.clone(), bus);
    host.set_active_outputs(0b111); // main and the two buses, as a Session tells a shared instance
    let sound = |name: &str| host.prepare_sound(name, &[], "", "", "", "", "").map_err(|f| f.message);
    let (sa, sb) = (sound("A")?, sound("B")?);
    let (ca, cb) = (SoundContext::new(engine.clone(), 0, 1, Some(sa), false)?, SoundContext::new(engine, 1, 2, Some(sb), false)?);
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    let (a, b) = (g.graph.add_host(std::sync::Arc::new(Host::Context(ca)))?, g.graph.add_host(std::sync::Arc::new(Host::Context(cb)))?);
    g.feed(a, Some(Zone::new([0, 63], [0.0, 1.0], 0xFFFF, 0, 1.0, 0.0)))?;
    g.feed(b, Some(Zone::new([64, 127], [0.0, 1.0], 0xFFFF, 0, 1.0, 0.0)))?;
    g.wire(a, 0xFFFF_FFFF)?;
    g.wire(b, 0xFFFF_FFFF)?;
    g.commit()?;
    let r = play_with(
        &mut g,
        a,
        |i, _| if i == 5 { vec![Event::note(true, 40, 0.8, 0, 0, 0), Event::note(true, 90, 0.8, 0, 0, 0)] } else { Vec::new() },
        |i, g| {
            if i == 150 {
                g.graph.take_peaks(a); // from here on, well after the stall
                g.graph.take_peaks(b);
            }
        },
    );
    let peaks = (g.graph.take_peaks(a)[0], g.graph.take_peaks(b)[0]);
    if !stalled(&r, "shared") {
        return Ok(());
    }
    assert_eq!(r.miss_panics, 0, "shared: no panic after the missed blocks");
    assert!(peaks.0 > 0.0 && peaks.1 > 0.0, "shared: both parts' held notes sound after the stall: {}, {}", peaks.0, peaks.1);
    Ok(())
}
