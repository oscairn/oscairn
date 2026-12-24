// SPDX-License-Identifier: AGPL-3.0-or-later
//! voice_budget.cpp on the Rust engine's Graph (RFC 0018 step 3): the shared budget, rendered offline. Three parts play a chart that asks
//! for more than the budget, a note every other block: first B's loud notes (priority 5, reserving 8), the oldest; then A's bass and
//! melody, notes A releases, its quiet notes and loud ones, and C's loud ones. Released notes are newer and as loud as the held ones, so
//! neither age nor velocity alone puts them first. Without the budget the plugins' time passes it in most blocks; with it, they stay
//! under, and the notes given up (faded, or choked at the hard limit) are the released and quiet ones before any loud held note (A's bass
//! and melody spared), B's last; a note struck under 50 ms ago counts as held (RFC 0046). The budget is the plugins at rest and half of
//! what the notes add; the voice fixture (OSCAIRN_FIXTURE_VOICE_US) costs a fixed time per voice. Run in the engine, and in one plugin host
//! (the three parts one lane, as the budget's total takes them). The C++ test's parallel variant has no counterpart: the Rust engine has no
//! audio helpers yet, so its parallel and serial renders are the same for plugins in the engine.
//! Timed: run alone by control-rust-timing; where CI says so, only the states are claimed.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::graph::{Listener, NoteCost, Zone, GRAPH_OUTPUT};
use oscairn_engine_core::Event;
use std::collections::BTreeMap;

const FRAMES: usize = 64;
const FIRST: u32 = 150;
const LAST: u32 = 230; // the measured window: every note sounding

#[derive(Clone, Copy, Default)]
struct Steal {
    node: u32,
    id: i32,
    hard: bool,
    block: u32,
}
#[derive(Default, Clone, Copy)]
struct Note {
    key: i16,
    velocity: f64,
    released: bool,
    block: u32, // when it started
}
/// What each node receives: note IDs to keys and velocities, which were released, and the notes given up in order.
struct Recorder {
    notes: BTreeMap<(u32, i32), Note>,
    fading: BTreeMap<(u32, i32), bool>,
    steals: Vec<Steal>,
    pending: [Steal; 256],
    count: usize, // audio thread: no allocation; drained after each block
    seen: [(u32, i32, i16, f64, bool); 256],
    seen_count: usize,
}
fn at<const N: usize>(e: &Event, from: usize) -> [u8; N] {
    e.0[from..from + N].try_into().unwrap()
}
impl Listener for Recorder {
    fn events(&mut self, node: u32, events: &[Event], emitted: bool) {
        if emitted {
            return;
        }
        for e in events {
            let (space, kind) = (u16::from_le_bytes(at(e, 8)), u16::from_le_bytes(at(e, 10)));
            if space != 0 {
                continue;
            }
            match kind {
                0 | 1 if self.seen_count < self.seen.len() => {
                    // CLAP_EVENT_NOTE_ON, NOTE_OFF: note_id at 16, key at 24, velocity at 32
                    self.seen[self.seen_count] = (node, i32::from_le_bytes(at(e, 16)), i16::from_le_bytes(at(e, 24)), f64::from_le_bytes(at(e, 32)), kind == 1);
                    self.seen_count += 1;
                }
                4 if self.count < self.pending.len() => {
                    // CLAP_EVENT_NOTE_EXPRESSION: expression_id at 16 (volume is 0), note_id at 20
                    if i32::from_le_bytes(at(e, 16)) == 0 {
                        self.pending[self.count] = Steal { node, id: i32::from_le_bytes(at(e, 20)), hard: false, block: 0 };
                        self.count += 1;
                    }
                }
                2 if self.count < self.pending.len() => {
                    // CLAP_EVENT_NOTE_CHOKE
                    self.pending[self.count] = Steal { node, id: i32::from_le_bytes(at(e, 16)), hard: true, block: 0 };
                    self.count += 1;
                }
                _ => {}
            }
        }
    }
}
impl Recorder {
    fn new() -> Recorder {
        Recorder { notes: BTreeMap::new(), fading: BTreeMap::new(), steals: Vec::new(), pending: [Steal::default(); 256], count: 0, seen: [(0, 0, 0, 0.0, false); 256], seen_count: 0 }
    }
    fn drain(&mut self, block: u32) {
        for i in 0..self.seen_count {
            let (node, id, key, velocity, released) = self.seen[i];
            let note = self.notes.entry((node, id)).or_default();
            if released {
                note.released = true;
            } else {
                (note.key, note.velocity, note.block) = (key, velocity, block);
            }
        }
        self.seen_count = 0;
        // A fade's first step is a steal; a choke not after a fade a hard one.
        for i in 0..self.count {
            let mut p = self.pending[i];
            p.block = block;
            let f = self.fading.entry((p.node, p.id)).or_default();
            if (!p.hard && !*f) || (p.hard && !*f) {
                self.steals.push(p);
            }
            *f = true;
        }
        self.count = 0;
    }
}
/// Each node's notes given up (stolen or choked), as the engine counts them deciding, after each block.
struct Run {
    nodes: [u32; 3],
    totals: Vec<f32>,
    resting: Vec<f32>,
    misses: u64,
    costs: [NoteCost; 3],
    decided: [Vec<u64>; 3],
    recorder: Recorder,
}

fn play(plugin: &str, n: u32, budget: f64, run: &mut Run) -> Res {
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let mut node = [0u32; 3];
    for (p, slot) in node.iter_mut().enumerate() {
        *slot = g.graph.add(plugin, "")?;
        let mut z = Zone::new([0, 127], [0.0, 1.0], 1 << p, 0, 1.0, 0.0);
        z.part = p as u32 + 1;
        if p == 1 {
            z.priority = 5;
            z.reserve = 8; // each part on its own channel
        }
        g.feed(*slot, Some(z))?;
        g.wire(*slot, GRAPH_OUTPUT)?;
    }
    run.nodes = node;
    g.commit()?;
    g.graph.set_voice_budget(budget);
    // The chart: (block, on, key, velocity, part), a note every other block.
    struct Played {
        block: u32,
        on: bool,
        key: i16,
        velocity: f64,
        part: i16,
    }
    let mut chart: Vec<Played> = Vec::new();
    let at = std::cell::Cell::new(20u32); // after 20 blocks at rest, measured
    let add = |chart: &mut Vec<Played>, key: i16, velocity: f64, part: i16| {
        chart.push(Played { block: at.get(), on: true, key, velocity, part });
        at.set(at.get() + 2);
    };
    for i in 0..2 * n {
        add(&mut chart, 60 + i as i16, 1.0, 1); // B's loud notes
    }
    add(&mut chart, 24, 1.0, 0);
    add(&mut chart, 108, 1.0, 0); // A's bass and melody
    for i in 0..n {
        chart.push(Played { block: at.get() + 1, on: false, key: 36 + i as i16, velocity: 0.0, part: 0 });
        add(&mut chart, 36 + i as i16, 1.0, 0); // A's notes released, each a block after it starts
    }
    for i in 0..n {
        add(&mut chart, 48 + i as i16, 0.2, 0); // A's quiet notes
    }
    for i in 0..3 * n {
        add(&mut chart, 60 + (i / 3) as i16, 1.0, if i % 3 == 0 { 0 } else { 2 }); // A's loud notes, and twice as many of C's
    }
    assert!(at.get() < FIRST, "the chart is played before the measured window");
    let hosts: Vec<_> = node.iter().map(|&id| g.graph.node(id).unwrap().host.clone()).collect();
    let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
    for block in 0..=LAST {
        // Built before rendering; the block itself allocates nothing.
        let events: Vec<Event> = chart.iter().filter(|p| p.block == block).map(|p| Event::note(p.on, p.key, p.velocity, 0, p.part, 0)).collect();
        let outs = [l.as_mut_ptr(), r.as_mut_ptr()];
        g.audio.begin_block();
        let recorder = &mut run.recorder;
        let ok = forbid_allocation(|| g.audio.process_with_listener(&[], &outs, FRAMES as u32, None, &events, None, Some(recorder)));
        assert!(ok, "rendered");
        g.graph.service();
        run.recorder.drain(block);
        for p in 0..3 {
            let c = g.graph.note_cost(node[p]).unwrap_or_default();
            run.decided[p].push(c.stolen + c.hard_chokes);
        }
        let total: f32 = hosts.iter().map(|h| h.statistics().last_microseconds as f32).sum();
        if block >= FIRST {
            run.totals.push(total);
        }
        if (5..20).contains(&block) {
            run.resting.push(total);
        }
    }
    for p in 0..3 {
        run.costs[p] = g.graph.note_cost(node[p]).unwrap_or_default();
        run.misses += hosts[p].statistics().deadline_misses;
    }
    Ok(())
}

fn fresh() -> Run {
    Run { nodes: [0; 3], totals: Vec::new(), resting: Vec::new(), misses: 0, costs: [NoteCost::default(); 3], decided: [Vec::new(), Vec::new(), Vec::new()], recorder: Recorder::new() }
}
/// On a real-time thread, as the engine renders: on another a loaded machine holds blocks up, which the budget counts as the plugins'
/// cost (the workers' plugins are on real-time threads already).
fn render(plugin: &str, n: u32, budget: f64, run: &mut Run) -> Res {
    std::thread::scope(|s| {
        s.spawn(|| {
            realtime(std::time::Duration::from_secs_f64(FRAMES as f64 / 48000.0));
            play(plugin, n, budget, run)
        })
        .join()
        .unwrap()
    })
}

fn chart_under_the_budget(plugin: &str, name: &str) -> Res {
    let n = 8u32;
    let mut open = fresh();
    render(plugin, n, 0.0, &mut open)?;
    // The plugins at rest, and a share of what the chart's notes add, by the median block (a loaded machine's spikes aside).
    let median = |v: &[f32]| {
        let mut v = v.to_vec();
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    let (mean, rest) = (median(&open.totals), median(&open.resting));
    let budget = f64::from(rest) + f64::from(mean - rest) * 0.5;
    let mut held = fresh();
    render(plugin, n, budget, &mut held)?;
    let over = |r: &Run| r.totals.iter().filter(|t| f64::from(**t) > budget).count();
    let block = FRAMES as f64 / 48000.0 * 1e6;
    let late = |r: &Run| r.totals.iter().filter(|t| f64::from(**t) > block).count();
    eprintln!("{name}: budget {budget:.0} us a {FRAMES}-frame block ({block:.0} us); without it the plugins took {mean:.0} us in the median block, {rest:.0} us at rest");
    for (what, r) in [("without the budget", &open), ("with the budget", &held)] {
        eprintln!("{what}: {} of {} blocks over the budget, {} past the block's time, {} plugin deadline misses", over(r), r.totals.len(), late(r), r.misses);
    }
    for p in 0..3 {
        eprintln!("part {}: {:.1} us at rest, {:.1} us per note, {} stolen, {} hard chokes", ["A", "B", "C"][p], held.costs[p].rest, held.costs[p].per_note, held.costs[p].stolen, held.costs[p].hard_chokes);
    }
    // Most blocks over the budget without it; hardly any with it.
    assert!(over(&open) * 10 >= open.totals.len() * 8, "{name}: without the budget the chart passes it in most blocks");
    // A loaded machine holds blocks up whatever plays; the budget still clears most of them.
    assert!(over(&held) * 4 <= over(&open), "{name}: with the budget the plugins stay under it, but for a quarter of the blocks at most");
    // The notes given up: released and quiet ones before any loud held note; B, reserving 8 at a higher priority, loses the fewest and
    // keeps its reserve.
    let (mut last_quiet, mut first_loud) = (-1i64, -1i64);
    let (mut lost, mut order) = ([0usize; 3], String::new());
    let (mut loud_at, mut passed_over) = (u32::MAX, false); // a released or quiet note sounding when a loud held one was given up, given up only later
    // A plugin hears a note given up when its step next runs: a part's notes given up for a later part's note, or choked after the block,
    // reach it in the next block, where a choke can replace a fade not yet begun. So a note heard given up in a block may have been decided
    // before it: at the earliest, when the first of its node's notes not yet heard given up was.
    let decided_from = |p: usize, heard: u32| {
        let before = held.recorder.steals.iter().filter(|t| t.node == held.nodes[p] && t.block < heard).count() as u64;
        let mut b = 0u32;
        while b < heard && held.decided[p][b as usize] <= before {
            b += 1;
        }
        b
    };
    for (i, s) in held.recorder.steals.iter().enumerate() {
        let note = held.recorder.notes[&(s.node, s.id)];
        let loud = !note.released && note.velocity >= 0.5;
        order.push(match (s.hard, loud) {
            (true, true) => 'L',
            (true, false) => 'Q',
            (false, true) => 'l',
            (false, false) => 'q',
        });
        let part = held.nodes.iter().position(|&x| x == s.node).unwrap_or(0);
        order.push(['a', 'b', 'c'][part]);
        order.push(' ');
        lost[part] += 1;
        if loud {
            if first_loud < 0 {
                first_loud = i as i64;
            }
            loud_at = loud_at.min(s.block);
        } else {
            // RFC 0046: a note struck under 50 ms (38 blocks) before the loud one went was protected as just struck.
            last_quiet = i as i64;
            passed_over |= note.block < loud_at && loud_at - note.block >= 38 && decided_from(part, s.block) > loud_at;
        }
    }
    let cut = held.recorder.steals.iter().filter(|s| s.hard).count();
    eprintln!(
        "given up: {} (A {}, B {}, C {}), {cut} of them choked before any fade; the last released or quiet one at {last_quiet}, the first loud held one at {first_loud}",
        held.recorder.steals.len(),
        lost[0],
        lost[1],
        lost[2]
    );
    eprintln!("in order (q released or quiet, l loud, then the part; capitals choked before any fade): {order}");
    assert!(last_quiet >= 0, "{name}: released and quiet notes were given up");
    assert!(!passed_over, "{name}: released and quiet notes before any loud held note (of those sounding then)");
    assert!(lost[1] <= lost[0] && lost[1] <= lost[2] && lost[1] <= (2 * n - (2 * n).min(8)) as usize, "{name}: the part of higher priority loses the fewest, never its reserve");
    Ok(())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn the_shared_budget_keeps_the_chart_under_it_giving_up_released_and_quiet_notes_first() -> Res {
    let Some([voice, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("voice-budget")?;
    fixture_env("OSCAIRN_FIXTURE_VOICE_US", Some("60"));
    fixture_env("OSCAIRN_GRAPH_SERIAL", Some("1"));
    place("", 0);
    chart_under_the_budget(&voice, "engine")?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("50000"));
    place(&worker, 1); // one plugin host: the three parts one lane, as the budget's total takes them
    chart_under_the_budget(&voice, "one plugin host")?;
    place("", 0);
    Ok(())
}
