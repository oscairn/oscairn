// SPDX-License-Identifier: AGPL-3.0-or-later
//! voice_scenario.cpp on the Rust engine's Graph alone: RFC 0046 step 5, the owner's scenario through real workers, in every
//! placement and in process. A piano part holding 30 notes under the sustain pedal and an expensive lead holding two keys, each a
//! voice fixture giving up its own voices and reporting its least important (draft 2; its voices on channel 1 cost what a lead's do),
//! played paced on a real-time thread. The owner's rule: a voice goes only where taking it frees the time that is short.
//!   - same thread (a pool with one process, in process): the lane over its time gives up piano voices, the lead none;
//!   - apart (a worker per plugin, a chain with an insert after the lead, a pool with two processes), the device out of core time
//!     (OSCAIRN_AUDIO_CORES=1 and a budget under the lanes' sum, each lane within its own): piano voices go, the lead's none;
//!   - apart, the lead's own lane over its time: the lead gives up its own voices and keeps its held keys; the piano loses nothing;
//!   - a piano without the report (the host's notes), apart, the device short: its notes give way, the lead's do not;
//!   - a pool with one process, 2,000 blocks, a new piano note every 25: the lead never touched, no part silent, no flapping;
//!   - the unit's take: 30 piano keys struck and never let go under the pedal, then a key every 40 blocks, the lane rising from 70 %
//!     to some 90 % of its limit: no voice given up while the lane's measured time stays within its limit; then with a real
//!     overload in the middle the limit comes back after it, so the keys struck after it sound.
//!
//! In every case no part goes silent and every plugin keeps to its caps. A claim a slow machine could fail by itself is checked only
//! when the guard counted no lost block on the part it is about. Timed: run alone by control-rust-timing.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::{placement_groups, PlacementScope, Event};

const FRAMES: usize = 128;
const COSTLY: &str = "org.oscairn.test.costly-effect";
const OUT: u32 = 0xFFFF_FFFF;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Plugin,
    Chain,
    PoolTogether,
    PoolApart,
    InProcess,
}
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Plugin => "plugin",
            Mode::Chain => "chain",
            Mode::PoolTogether => "pool, one process",
            Mode::PoolApart => "pool, two processes",
            Mode::InProcess => "in process",
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Case {
    SameThread,
    Device,
    OwnLane,
    NoReport,
    Held,
    Unit,
    UnitOverload,
}

#[derive(Default)]
struct Seen {
    piano_before: u32,
    piano_left: u32,
    lead_left: u32,
    fewest_piano: u32,
    fewest_lead: u32,
    piano_gave: u64,
    lead_gave: u64,
    held_off: u64,
    mismatch: u64,
    piano_lost: u64,
    lead_lost: u64,
    piano_deadline: u64,
    lead_deadline: u64,
    piano_across: u64,
    piano_own: u64,
    piano_held: u64,
    lead_held: u64,
    apart: bool,
    estimate_over: bool,
    lane_most: f64,
    lane_limit: f64,
    piano_after: u32,
}
impl Seen {
    /// The machine lost no block on either part.
    fn calm(&self) -> bool {
        self.piano_lost + self.lead_lost + self.piano_deadline + self.lead_deadline == 0
    }
}
fn gave(c: &oscairn_engine_core::graph::NoteCost) -> u64 {
    c.stolen + c.stolen_for_device + c.hard_chokes + c.stolen_for_loss + c.stolen_for_deadline
}
fn run(fixture: &str, worker: &str, mode: Mode, case: Case) -> Res<Seen> {
    let _home = Home::new("scenario")?;
    place(if mode == Mode::InProcess { "" } else { worker }, if mode == Mode::PoolTogether { 1 } else if mode == Mode::PoolApart { 2 } else { 0 });
    let mut policy = oscairn_engine_core::placement_policy();
    policy.chain = mode == Mode::Chain;
    oscairn_engine_core::set_placement_policy(policy);
    // A piano voice 15 us a block, a lead voice 180 (in the engine's process, whose lane has the callback's time, 37.5 and 450): 30
    // pedaled and two held, 810 us, past a lane's limit (80 % of a 1,000 us allowance); five lead voices, 900.
    let here = mode == Mode::InProcess;
    let unit = matches!(case, Case::Unit | Case::UnitOverload);
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("1000"));
    fixture_env("OSCAIRN_FIXTURE_VOICE_US", Some(if here { "37.5" } else if unit { "12" } else { "15" }));
    fixture_env("OSCAIRN_FIXTURE_CHANNEL_US", Some(if here { "1:450" } else { "1:180" }));
    // The unit's take: the piano's lane at rest 200 us, 30 keys 560 (70 % of 800), 43 at the end 716 (90 %); the overload: 250 us
    // more a block for 100 blocks from its block 300 (past its limit, not its allowance).
    if unit {
        fixture_env("OSCAIRN_FIXTURE_BLOCK_US", Some("200"));
    }
    if case == Case::UnitOverload {
        fixture_env("OSCAIRN_FIXTURE_SPIKE", Some("300:100:250"));
    }
    fixture_env("OSCAIRN_FIXTURE_SUSTAIN", Some("1"));
    fixture_env("OSCAIRN_FIXTURE_DECAY_S", Some("8"));
    fixture_env("OSCAIRN_FIXTURE_EFFECT_US", Some("20"));
    let device = matches!(case, Case::Device | Case::NoReport);
    if device {
        fixture_env("OSCAIRN_AUDIO_CORES", Some("1"));
    }
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    // Chain: the lead's insert joins its worker (placement_groups, as a Session places a Performance's plugins).
    let names: Vec<String> = ["piano", "lead", "insert"].iter().map(|s| (*s).to_owned()).collect();
    let groups = placement_groups(&names, &[("lead".into(), "insert".into())], &format!("scenario-{}-{:?}/", std::process::id(), mode));
    let add = |g: &mut GraphRig, node: &str, id: &str, report: bool| -> Res<u32> {
        fixture_env("OSCAIRN_FIXTURE_VOICE_BUDGET", report.then_some("1"));
        let _scope = PlacementScope::new(groups[node].clone());
        g.graph.add(fixture, id)
    };
    let piano = add(&mut g, "piano", "", case != Case::NoReport)?;
    let lead = add(&mut g, "lead", "", true)?;
    let insert = if mode == Mode::Chain { add(&mut g, "insert", COSTLY, false)? } else { 0 };
    for v in [
        "OSCAIRN_FIXTURE_BLOCK_US",
        "OSCAIRN_FIXTURE_SPIKE",
        "OSCAIRN_FIXTURE_VOICE_US",
        "OSCAIRN_FIXTURE_CHANNEL_US",
        "OSCAIRN_FIXTURE_SUSTAIN",
        "OSCAIRN_FIXTURE_DECAY_S",
        "OSCAIRN_FIXTURE_EFFECT_US",
        "OSCAIRN_FIXTURE_VOICE_BUDGET",
        "OSCAIRN_AUDIO_CORES",
    ] {
        fixture_env(v, None);
    }
    for p in 0..2u32 {
        let mut z = GraphRig::part_zone(p);
        z.priority = if p == 1 { 10 } else { 8 };
        g.feed(if p == 1 { lead } else { piano }, Some(z))?;
    }
    g.wire(piano, OUT)?;
    if mode == Mode::Chain {
        g.wire(lead, insert)?;
        g.wire(insert, OUT)?;
    } else {
        g.wire(lead, OUT)?;
    }
    g.commit()?;
    // The device's time: one core, a budget each lane is within (piano 450 us, lead 360) but not their sum (810).
    g.graph.set_voice_budget(if device { 700.0 } else { -1.0 });
    let lane_of = |g: &GraphRig, n: u32| g.graph.node(n).map_or(std::ptr::null(), |h| h.host.lane());
    let mut seen = Seen { fewest_piano: u32::MAX, fewest_lead: u32::MAX, apart: lane_of(&g, piano) != lane_of(&g, lead) || matches!(mode, Mode::Plugin | Mode::Chain), ..Seen::default() };
    let blocks = if case == Case::Held { 2000 } else if unit { 700 } else { 400 };
    let mut intended = 0u32;
    let mut after_last = false;
    g.play(FRAMES, blocks + 1, if unit { Left::Whole } else { Left::None }, None, |graph, b| {
        // What block b - 1 left (the voice reports are the audio thread's, read between blocks).
        let node_voices = |n: u32| {
            if graph.node(n).is_some_and(|h| h.host.voice_budget()) {
                let (v, _, _, _) = graph.node(n).map_or((0, 0.0, std::ptr::null(), 0), |h| h.host.voice_report());
                v
            } else {
                graph.sounding(n)
            }
        };
        if b > 0 {
            let last = b - 1;
            if unit {
                if let Some(cost) = graph.note_cost(piano) {
                    seen.lane_most = seen.lane_most.max(f64::from(cost.lane_took));
                    seen.lane_limit = f64::from(cost.lane_limit);
                    if intended > 0 && cost.rest >= 0.0 && cost.per_note >= 0.0 && cost.lane_limit > 0.0 {
                        seen.estimate_over = seen.estimate_over || cost.rest + cost.per_note * f64::from(intended) > f64::from(cost.lane_limit);
                    }
                }
                if last == 460 {
                    seen.piano_after = node_voices(piano);
                }
                if last >= 30 {
                    seen.fewest_piano = seen.fewest_piano.min(node_voices(piano));
                }
                seen.fewest_lead = 1; // no lead in this take
                if last + 1 == blocks {
                    seen.piano_left = node_voices(piano);
                }
            } else {
                if last == 99 {
                    seen.piano_before = node_voices(piano);
                }
                let first = if case == Case::OwnLane { 106 } else { 100 };
                if last >= first + 10 {
                    seen.fewest_piano = seen.fewest_piano.min(node_voices(piano));
                    seen.fewest_lead = seen.fewest_lead.min(node_voices(lead));
                }
                if last + 1 == blocks {
                    seen.piano_left = node_voices(piano);
                    seen.lead_left = node_voices(lead);
                }
            }
        }
        if b >= blocks || after_last {
            after_last = true;
            return Vec::new();
        }
        let mut e = Vec::new();
        // The pedal down; 30 piano notes struck and let go, one each two blocks, softer as they go.
        if b == 10 {
            e.push(Event::midi(0xb0, 64, 127, 0));
        }
        if (20..80).contains(&b) && b % 2 == 0 {
            e.push(Event::note(true, 30 + ((b - 20) / 2) as i16, 0.9 - 0.01 * f64::from((b - 20) / 2), 0, 0, 0));
            if unit {
                intended += 1;
            }
        }
        if !unit && (21..81).contains(&b) && b % 2 == 1 {
            e.push(Event::note(false, 30 + ((b - 21) / 2) as i16, 0.0, 0, 0, 0));
        }
        if unit {
            if (100..=580).contains(&b) && b % 40 == 20 {
                e.push(Event::note(true, 70 + ((b - 100) / 40) as i16, 0.6, 0, 0, 0)); // never let go
                intended += 1;
            }
            return e;
        }
        // The lead from block 100: its own lane over, three struck and let go first; then two keys held.
        let first = if case == Case::OwnLane { 106 } else { 100 };
        if case == Case::OwnLane && (100..106).contains(&b) && b % 2 == 0 {
            e.push(Event::note(true, 90 + (b - 100) as i16, 0.8, 0, 1, 0));
            e.push(Event::note(false, 90 + (b - 100) as i16, 0.0, 1, 1, 0));
        }
        if b == first || b == first + 2 {
            e.push(Event::note(true, 80 + (b - first) as i16, 0.8, 0, 1, 0));
        }
        if case == Case::Held && b >= 200 && b % 25 == 0 {
            let k = 70 + (b / 25 % 10) as i16;
            e.push(Event::note(true, k, 0.9, 0, 0, 0));
            e.push(Event::note(false, k, 0.0, 2, 0, 0));
        }
        e
    });
    let (cp, cl) = (g.graph.note_cost(piano).unwrap_or_default(), g.graph.note_cost(lead).unwrap_or_default());
    seen.piano_gave = gave(&cp);
    seen.lead_gave = gave(&cl);
    seen.held_off = cp.held_off + cl.held_off;
    seen.mismatch = cp.importance_mismatch + cl.importance_mismatch;
    seen.piano_lost = cp.lost_blocks;
    seen.lead_lost = cl.lost_blocks;
    seen.piano_deadline = cp.stolen_for_deadline;
    seen.lead_deadline = cl.stolen_for_deadline;
    seen.piano_across = cp.stolen_for_device + cp.stolen_for_loss + cp.stolen_for_deadline;
    seen.piano_own = cp.stolen + cp.hard_chokes;
    seen.piano_held = cp.held_off;
    seen.lead_held = cl.held_off;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    Ok(seen)
}

struct Check {
    worker: String,
    fixture: String,
    failures: Vec<String>,
}
impl Check {
    fn check(&mut self, ok: bool, what: String) {
        if !ok {
            eprintln!("FAIL: {what}");
            self.failures.push(what);
        }
    }
    fn measure(&mut self, m: Mode, c: Case, what: &str) -> Res<Seen> {
        let s = run(&self.fixture, &self.worker, m, c)?;
        eprintln!(
            "{:<20} {:<26} {}>{} gave {} lead {} gave {} silent {} heldOff {} lost {}/{}",
            m.name(), what, s.piano_before, s.piano_left, s.piano_gave, s.lead_left, s.lead_gave,
            if s.fewest_piano == 0 || s.fewest_lead == 0 { "yes" } else { "no" }, s.held_off, s.piano_lost, s.lead_lost
        );
        // Always: no part silent, every plugin kept to its caps.
        self.check(s.fewest_piano >= 1 && s.fewest_lead >= 1, format!("{}, {what}: no part silent", m.name()));
        // A worker that lost blocks has its caps late, so only with none lost.
        if s.piano_lost + s.lead_lost == 0 {
            self.check(s.mismatch == 0, format!("{}, {what}: every plugin kept to its caps", m.name()));
        } else {
            eprintln!("{}, {what}: every plugin kept to its caps: the machine lost blocks: not checked", m.name());
        }
        Ok(s)
    }
    /// A claim a slow machine could fail by itself, checked only when its premise holds.
    fn premised(&mut self, premise: bool, ok: bool, what: String) {
        if premise {
            self.check(ok, what);
        } else {
            eprintln!("{what}: the machine lost blocks on that part, or slowed it past its lane: not checked");
        }
    }
    /// The lead's claim is not checked in a sanitizer build: the machine's own time per call raises the lead's measured lane past
    /// its limit, and the rule for a lane over its time takes one of its voices.
    fn lead_kept(&mut self, m: Mode, s: &Seen, what: &str) {
        self.check(s.piano_gave >= 1, format!("{}, {what}: the piano's voices give way", m.name()));
        if cfg!(feature = "sanitized") {
            eprintln!("{}, {what}: the lead keeps both keys, gives up nothing: a sanitizer build: not checked", m.name());
        } else {
            self.premised(s.calm(), s.lead_gave == 0 && s.lead_left == 2, format!("{}, {what}: the lead keeps both keys, gives up nothing", m.name()));
        }
    }
}
fn checker() -> Option<Check> {
    let [fixture, worker] = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"])?;
    Some(Check { worker, fixture, failures: Vec::new() })
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn the_lane_over_its_time_gives_up_piano_voices_the_lead_none() -> Res {
    let Some(mut c) = checker() else { return Ok(()) };
    for m in [Mode::PoolTogether, Mode::InProcess] {
        let s = c.measure(m, Case::SameThread, "same thread over")?;
        c.lead_kept(m, &s, "same thread over");
    }
    assert!(c.failures.is_empty(), "{:?}", c.failures);
    Ok(())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn apart_the_device_short_piano_voices_go_and_the_leads_own_lane_gives_up_its_own() -> Res {
    let Some(mut c) = checker() else { return Ok(()) };
    for m in [Mode::Plugin, Mode::Chain, Mode::PoolApart] {
        let d = c.measure(m, Case::Device, "device out of core time")?;
        c.check(d.apart, format!("{}: the parts on lanes of their own", m.name()));
        c.lead_kept(m, &d, "device out of core time");
        // The lead's own lane is over its time by design, so its voices go by its measured time: a machine that starved the
        // piano's worker (lost blocks, a lane held off a core) slows the lead's too, unseen by the lead's own counters. Measured
        // again, up to twice, until neither part was starved.
        let mut o = c.measure(m, Case::OwnLane, "lead's own lane over")?;
        for _ in 0..2 {
            if o.calm() && o.held_off == 0 {
                break;
            }
            o = c.measure(m, Case::OwnLane, "lead's own lane over, again")?;
        }
        c.check(o.lead_gave >= 1, format!("{}: the lead gives up its own voices for its own lane", m.name()));
        eprintln!("  piano gave up {} for its own lane, {} across lanes; held off a core: piano {}, lead {} blocks", o.piano_own, o.piano_across, o.piano_held, o.lead_held);
        c.premised(o.piano_lost + o.lead_lost + o.piano_held + o.lead_held == 0, o.piano_across == 0, format!("{}: the piano, on another lane, loses nothing for the lead's", m.name()));
        c.premised(o.calm() && o.held_off == 0, o.lead_left >= 2, format!("{}: the lead keeps its held keys", m.name()));
    }
    assert!(c.failures.is_empty(), "{:?}", c.failures);
    Ok(())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_piano_without_the_report_gives_notes_up_the_lead_none() -> Res {
    let Some(mut c) = checker() else { return Ok(()) };
    let s = c.measure(Mode::Plugin, Case::NoReport, "piano without the report")?;
    c.lead_kept(Mode::Plugin, &s, "piano without the report");
    assert!(c.failures.is_empty(), "{:?}", c.failures);
    Ok(())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn the_units_take_gives_nothing_up_within_the_limit_and_the_limit_comes_back() -> Res {
    let Some(mut c) = checker() else { return Ok(()) };
    let u = c.measure(Mode::Plugin, Case::Unit, "the unit's take")?;
    eprintln!("  the unit's take: lane at most {:.0} of {:.0} us, piano {} voices at the end, {} given up", u.lane_most, u.lane_limit, u.piano_left, u.piano_gave);
    // A note-on's admission uses the intended chord's rest + per-note estimate, which a sanitizer can inflate while the median lane
    // time is still within the limit: only there does an estimate over it leave the claim unchecked. The estimate is the engine's own.
    c.premised(
        u.calm() && !(cfg!(feature = "sanitized") && u.estimate_over) && u.lane_most <= u.lane_limit,
        u.piano_gave == 0 && u.piano_left == 43,
        "the unit's take: nothing given up with the lane within its limit, all 43 keys sound".into(),
    );
    let o = c.measure(Mode::Plugin, Case::UnitOverload, "the unit's take, overload")?;
    eprintln!("  overload: piano {} voices after it, {} at the end, {} given up", o.piano_after, o.piano_left, o.piano_gave);
    c.check(o.piano_gave >= 1, "the unit's take, overload: the overload gives piano voices up".into());
    // After it, a key every 40 blocks from block 460 to 580: four, each kept (the limit comes back).
    c.premised(
        o.piano_lost == 0 && o.piano_deadline == 0,
        o.piano_left + 1 >= o.piano_after + 4,
        format!("the unit's take, overload: the limit comes back, the keys struck after it sound: {} to {}", o.piano_after, o.piano_left),
    );
    assert!(c.failures.is_empty(), "{:?}", c.failures);
    Ok(())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn two_thousand_blocks_with_new_notes_do_not_flap() -> Res {
    let Some(mut c) = checker() else { return Ok(()) };
    let h = c.measure(Mode::PoolTogether, Case::Held, "2,000 blocks, new notes")?;
    // The first excess (some 12 voices) and at most two for each of the 72 new notes.
    c.premised(h.calm(), h.lead_gave == 0 && h.lead_left == 2 && h.piano_gave <= 30 + 2 * 72, format!("held 2,000 blocks: the lead never touched, no flapping: {} piano voices given up", h.piano_gave));
    assert!(c.failures.is_empty(), "{:?}", c.failures);
    Ok(())
}
