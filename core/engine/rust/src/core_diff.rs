// SPDX-License-Identifier: AGPL-3.0-or-later
//! engine-core-diff: the engine core (lib.rs's rust_core_* functions), driven by random plans and event streams, and
//! every result compared bit for bit with the recorded outputs (core/engine/tests/vectors/engine-core.vec): the events each step
//! is sent, its overflow, each route's notes, pedals and held keys, every activity counter, the voice limits, what taps and
//! harmonies route, what a plan change's retired routes send, and the pedals each part takes by its receive setting. The
//! plugins' side is modeled here: block times from the notes each holds, NOTE_ENDs after a tail (one in 13 never), lost and
//! reset blocks, silence for the note-end watchdog, a plugin that gives up its own voices. The core's rules the C++ reference did
//! not have (RFC 0045's guard past 12a: lost blocks, the chain after a step, the callback's slack) get no input here: no block
//! reported lost, no audio links, no slack; the guard's own test covers them.

use crate::bindings::*;
use crate::event::{Event, CORE_SPACE, NOTE_CHOKE, NOTE_END, NOTE_EXPRESSION, NOTE_OFF, NOTE_ON, NOTE_SIZE, PARAM_MOD, PARAM_SIZE, PARAM_VALUE};
use crate::notes::{Key, Timing, VoiceNote};
use crate::route::{Zone, Zones, SLOTS};
use crate::vectors::{event_bytes, Tape, Xor};
use crate::*;
use std::ffi::c_void;

const FRAMES: u32 = 128;
const CAPACITY: usize = 2 * SLOTS + 1 + 32; // Host::maxProcessEvents

pub(crate) fn note(kind: u16, time: u32, channel: i16, key: i16, velocity: f64, id: i32, port: i16) -> Event {
    let mut e = Event::header(NOTE_SIZE, time, CORE_SPACE, kind, 0);
    e.set_address(event::NOTE_ID, id, port, channel, key);
    e.set_f64(event::NOTE_VELOCITY, velocity);
    e
}
pub(crate) fn midi(time: u32, status: u8, a: u8, b: u8) -> Event {
    Event::midi_at(status, a, b, time, 0)
}
fn expression(time: u32, id: i32, channel: i16, key: i16, which: i32, value: f64) -> Event {
    let mut e = Event::header(NOTE_SIZE, time, CORE_SPACE, NOTE_EXPRESSION, 0);
    e.set_i32(event::EXPR_ID, which);
    e.set_address(event::EXPR_NOTE, id, 0, channel, key);
    e.set_f64(event::EXPR_VALUE, value);
    e
}
pub(crate) fn parameter(time: u32, id: i32, channel: i16, key: i16, modulation: bool) -> Event {
    let mut e = Event::header(PARAM_SIZE, time, CORE_SPACE, if modulation { PARAM_MOD } else { PARAM_VALUE }, 0);
    e.set_u32(16, 7);
    e.set_address(event::PARAM_NOTE, id, 0, channel, key);
    e.set_f64(48, 0.25);
    e
}

// Random events, small key and channel ranges so notes collide; floods that fill the 512 slots. Every draw from rng is its own
// statement, in the order the vectors were recorded with.
fn events(rng: &mut Xor, block: u32, out: &mut Vec<Event>, tags: &mut Vec<u8>) {
    let flood = block % 997 < 12;
    let n = if flood { 48 } else { rng.below(7) };
    for _ in 0..n {
        let span = if rng.below(20) != 0 { FRAMES } else { FRAMES + 8 }; // now and then past the block (passed on as is)
        let t = rng.below(span);
        let c = rng.below(4) as i16;
        let k = (36 + rng.below(if flood { 30 } else { 14 })) as i16;
        let id = if rng.below(3) != 0 { -1 } else { rng.below(20) as i32 };
        let what = if flood { 0 } else { rng.below(19) };
        match what {
            0..=3 => {
                let v = if rng.below(8) != 0 { rng.unit() } else { 1.0 };
                out.push(note(NOTE_ON, t, c, k, v, id, 0));
            }
            4..=6 => {
                let ch = if rng.below(8) != 0 { c } else { -1 };
                let key = if rng.below(8) != 0 { k } else { -1 };
                let v = rng.unit();
                out.push(note(NOTE_OFF, t, ch, key, v, id, 0));
            }
            7 => {
                let key = if rng.below(4) != 0 { k } else { -1 };
                out.push(note(NOTE_CHOKE, t, c, key, 0.0, id, 0));
            }
            8 => {
                let ch = if rng.below(6) != 0 { c } else { -1 };
                let key = if rng.below(6) != 0 { k } else { -1 };
                let which = if rng.below(3) != 0 { 0 } else { rng.below(7) as i32 };
                let v = rng.unit() * 2.0;
                out.push(expression(t, id, ch, key, which, v));
            }
            9 | 10 => {
                let v = if rng.below(4) != 0 { 1 + rng.below(127) } else { 0 };
                out.push(midi(t, 0x90 | c as u8, k as u8, v as u8));
            }
            11 => {
                let v = rng.below(128);
                out.push(midi(t, 0x80 | c as u8, k as u8, v as u8));
            }
            12 => {
                let cc = [64u8, 64, 66, 67][rng.below(4) as usize];
                let v = [0u8, 37, 63, 64, 127][rng.below(5) as usize];
                out.push(midi(t, 0xb0 | c as u8, cc, v)); // the pedals
            }
            13 => {
                let cc = if rng.below(2) != 0 { 120 } else { 123 };
                out.push(midi(t, 0xb0 | c as u8, cc, 0));
            }
            14 => out.push(if rng.below(2) != 0 { note(NOTE_ON, t, c, k, 2.0, -1, 0) } else { note(NOTE_ON, t, c, k, 0.5, -1, 1) }), // invalid; another port
            15 => {
                let v = rng.below(128);
                out.push(midi(t, 0xd0 | c as u8, v as u8, 0)); // channel pressure
            }
            16 => {
                let v = rng.below(128);
                out.push(midi(t, 0xa0 | c as u8, k as u8, v as u8)); // key pressure
            }
            17 => {
                let pid = if rng.below(2) != 0 { id } else { -1 };
                let ch = if rng.below(3) != 0 { c } else { -1 };
                let key = if rng.below(2) != 0 { k } else { -1 };
                let modulation = rng.below(2) != 0;
                out.push(parameter(t, pid, ch, key, modulation));
            }
            _ => {
                let v = rng.below(128);
                out.push(midi(t, 0xb0 | c as u8, 1, v as u8)); // a controller: passed on
            }
        }
        tags.push(if rng.below(4) != 0 { rng.below(3) as u8 } else { 0xff });
    }
}

/// A node's activity at a fixed address, its padding zeroed, so two can be compared byte for byte (graph.h's defaults).
pub(crate) struct Act(Box<Activity>);
impl Act {
    pub(crate) fn new(seed_rest: f32, seed_note: f32) -> Act {
        // SAFETY: every field of an Activity is an atomic, for which all-zero bytes are a value.
        let a: Box<Activity> = unsafe { Box::<Activity>::new_zeroed().assume_init() };
        a.rest.set(-1.0);
        a.per_note.set(-1.0);
        a.per_note_scale.set(1.0);
        a.seed_rest.set(seed_rest);
        a.seed_note.set(seed_note);
        Act(a)
    }
    pub(crate) fn get(&self) -> &Activity {
        &self.0
    }
    pub(crate) fn core(&self) -> *mut Activity {
        (&*self.0 as *const Activity).cast_mut()
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        // SAFETY: the activity's own bytes (zeroed at the start, only atomics written since).
        unsafe { std::slice::from_raw_parts(self.core().cast::<u8>(), std::mem::size_of::<Activity>()) }
    }
}
use crate::budget::Activity;

struct Side {
    routes: Vec<*mut NoteRoute>, // per source, then the tap's and the harmony's
    activities: Vec<Act>,        // per step, then per context
    notes: *mut Notes,
    pending: Vec<Vec<(u32, Event)>>, // per step: due block, NOTE_END
    next_id: u32,
    released: u32,
}
impl Drop for Side {
    fn drop(&mut self) {
        // SAFETY: made by rust_core_notes_new and rust_core_route_new, freed once.
        unsafe {
            rust_core_notes_free(self.notes);
            for &r in &self.routes {
                rust_core_route_free(r);
            }
        }
    }
}

struct Source {
    route: u32,
    zones: Zones,
    channel: i16,
    draining: bool,
    peers: Vec<u32>,
}
#[derive(Default)]
struct StepPlan {
    lane: u32,
    in_process: bool,
    late_lane: bool,
    own_voices: bool,
    honors: bool,
    sources: Vec<Source>,
    contexts: Vec<i16>,
    rest: f32,
    per_note: f32,
    seed_rest: f32,
}

fn zone(rng: &mut Xor) -> Zone {
    // Struct fields are drawn in the order written: the order the vectors were recorded with.
    Zone {
        low_key: (36 + rng.below(8)) as u8,
        high_key: (44 + rng.below(20)) as u8,
        low_velocity: if rng.below(4) != 0 { 0.0 } else { 0.2 },
        high_velocity: 1.0,
        channels: if rng.below(2) != 0 { 0xFFFF } else { 1 + rng.below(15) as u16 },
        transpose: (rng.below(5) as i32 - 2) as i8,
        curve: if rng.below(3) != 0 { 1.0 } else { 2.0 },
        fixed_velocity: if rng.below(6) != 0 { 0.0 } else { 0.6 },
        sources: if rng.below(8) != 0 { !0 } else { 0 },
        max_notes: if rng.below(3) != 0 { 0 } else { 1 + rng.below(6) as u16 },
        part: rng.below(3),
        reserve: rng.below(4) as u16,
        priority: rng.below(11) as u8,
        pedals: if rng.below(2) != 0 { 0 } else { rng.below(64) as u8 }, // each pedal's receive: all, none or own (3 also reads as all)
        functions: 0,
        ports: 0,
    }
}

unsafe extern "C-unwind" fn collect(context: *mut c_void, event: *const Event) -> bool {
    // SAFETY: the context is the Vec the caller passed, the event live for the call.
    unsafe { (*context.cast::<Vec<Event>>()).push(*event) };
    true
}

/// A key before its event's address is taken: (time, order, an extra's index or an input's, source, tag, after notes).
type Pending = (u32, u32, Result<usize, usize>, i16, u8, bool);

fn build(side: &mut Side, plan: &[StepPlan], source_count: u32, tape: &mut Tape) {
    let mut sources: Vec<Vec<oscairn_source>> = plan.iter().map(|_| Vec::new()).collect();
    let mut contexts: Vec<Vec<oscairn_context>> = plan.iter().map(|_| Vec::new()).collect();
    let mut peers: Vec<Vec<*mut NoteRoute>> = (0..source_count).map(|_| Vec::new()).collect();
    for (i, st) in plan.iter().enumerate() {
        for s in &st.sources {
            for &p in &s.peers {
                peers[s.route as usize].push(side.routes[p as usize]);
            }
        }
        for s in &st.sources {
            let p = &peers[s.route as usize];
            sources[i].push(oscairn_source { route: side.routes[s.route as usize], zones: &s.zones, peers: p.as_ptr(), peer_count: p.len() as u32, channel: s.channel, draining: s.draining, from: 0 });
        }
    }
    let mut context = plan.len();
    let mut steps = Vec::new();
    for (i, st) in plan.iter().enumerate() {
        for &c in &st.contexts {
            contexts[i].push(oscairn_context { channel: c, activity: side.activities[context].core(), id: 0 });
            context += 1;
        }
        steps.push(oscairn_step {
            activity: side.activities[i].core(),
            sources: sources[i].as_ptr(),
            source_count: sources[i].len() as u32,
            contexts: contexts[i].as_ptr(),
            context_count: contexts[i].len() as u32,
            lane: st.lane,
            in_process: st.in_process,
            late_lane: st.late_lane,
            next: std::ptr::null(),
            next_count: 0,
            host: std::ptr::null(),
            id: 0,
            harmony: 0,
            lane_routes: std::ptr::null(),
            lane_route_count: 0,
            lanes_in: false,
            may_rest: false,
        });
    }
    let mut budgeted = vec![false; plan.len()];
    // SAFETY: the steps' arrays and routes live until the notes are freed (the next build, or the side's drop); `budgeted` has a bool a step.
    unsafe {
        rust_core_notes_free(side.notes);
        side.notes = rust_core_notes_new(steps.as_ptr(), steps.len() as u32, 3, budgeted.as_mut_ptr());
    }
    tape.see(&budgeted.iter().map(|&b| b as u8).collect::<Vec<_>>());
}

fn run(seed: u32, blocks: u32, tape: &mut Tape, totals: &mut [u64; 3]) {
    tape.plan(seed, blocks);
    let mut rng = Xor((seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1));
    // The plan: steps on up to three lanes, note connections with zones, parts sharing note limits, a shared engine's contexts,
    // one plugin giving up its own voices.
    let mut plan: Vec<StepPlan> = (0..1 + rng.below(6)).map(|_| StepPlan::default()).collect();
    let (mut clap, mut fade) = (Vec::new(), Vec::new());
    let mut source_count = 0u32;
    for st in &mut plan {
        st.lane = rng.below(3);
        st.in_process = rng.below(4) == 0;
        st.late_lane = rng.below(6) == 0;
        st.rest = 20.0 + rng.below(300) as f32;
        st.per_note = 1.0 + rng.below(80) as f32;
        st.seed_rest = if rng.below(6) != 0 { st.rest } else { -1.0 };
        if rng.below(5) == 0 {
            st.contexts = vec![0, 1];
        }
        let n = if rng.below(5) != 0 { 1 + rng.below(2) } else { 0 }; // an effect takes no notes
        for i in 0..n {
            let mut s = Source { route: source_count, zones: Zones::default(), channel: -1, draining: false, peers: Vec::new() };
            source_count += 1;
            s.zones.count = if rng.below(4) != 0 { 1 + rng.below(2) as usize } else { 0 };
            for z in 0..s.zones.count {
                s.zones.zones[z] = zone(&mut rng);
            }
            if s.zones.count == 2 {
                s.zones.zones[1] = s.zones.zones[0];
                s.zones.zones[1].transpose = 12;
                s.zones.zones[1].channels = 0xFFFF;
            }
            s.draining = rng.below(8) == 0;
            if !st.contexts.is_empty() {
                s.channel = st.contexts[i as usize % 2];
            }
            st.sources.push(s);
            clap.push(if rng.below(5) != 0 { if rng.below(4) != 0 { 1u32 } else { 3 } } else { 0 });
            fade.push([0u32, 64, 256, 1000][rng.below(4) as usize]);
        }
    }
    let own = rng.below(plan.len() as u32) as usize;
    plan[own].own_voices = rng.below(3) == 0;
    if plan[own].own_voices && rng.below(2) == 0 && !plan[own].sources.is_empty() && plan[own].contexts.is_empty() {
        plan[own].contexts = vec![0, 1];
        for (i, s) in plan[own].sources.iter_mut().enumerate() {
            s.channel = (i % 2) as i16;
        }
    }
    for st in &mut plan {
        st.honors = rng.below(2) != 0;
    }
    // a part's connections share its note limit
    let all: Vec<(u32, usize, u32, bool)> = plan.iter().flat_map(|st| st.sources.iter().map(|s| (s.route, s.zones.count, s.zones.zones[0].part, s.draining))).collect();
    for st in &mut plan {
        for s in &mut st.sources {
            if s.zones.count != 0 && s.zones.zones[0].part != 0 && !s.draining {
                for &(route, count, part, draining) in &all {
                    if count != 0 && part == s.zones.zones[0].part && !draining {
                        s.peers.push(route);
                    }
                }
            }
        }
    }
    let budget = [0.0f32, -1.0, 150.0, 400.0, 900.0][rng.below(5) as usize];
    let audio_cores = (1 + rng.below(3)) as f32;
    let mut tap_zones = Zones { count: rng.below(2) as usize, ..Zones::default() };
    tap_zones.zones[0] = zone(&mut rng);
    let end_tail = 1 + rng.below(40);

    let mut side = Side { routes: Vec::new(), activities: Vec::new(), notes: std::ptr::null_mut(), pending: vec![Vec::new(); plan.len()], next_id: 0, released: 0 };
    for r in 0..source_count as usize {
        side.routes.push(rust_core_route_new(1, clap[r] as u16, fade[r]));
    }
    side.routes.push(rust_core_route_new(16, 0, 0));
    side.routes.push(rust_core_route_new(16, 0, 0)); // a tap's, a harmony's
    for st in &plan {
        side.activities.push(Act::new(st.seed_rest, st.per_note));
    }
    for st in &plan {
        for _ in &st.contexts {
            side.activities.push(Act::new(-1.0, -1.0));
        }
    }
    build(&mut side, &plan, source_count, tape);

    let mut input: Vec<Event> = Vec::new();
    let mut tags: Vec<u8> = Vec::new();
    let mut merged = vec![Event::default(); CAPACITY];
    let mut heard = vec![0i16; CAPACITY];
    let mut sent: Vec<Event> = Vec::new();
    for b in 0..blocks {
        input.clear();
        tags.clear();
        events(&mut rng, b, &mut input, &mut tags);
        totals[0] += 1;
        totals[1] += input.len() as u64;
        let timing = Timing {
            budget,
            period: 2666.67f32,
            deadline: 2666.67f32 * 0.85f32,
            allowance: if rng.below(2) != 0 { 1333.33f32 } else { 1000.0f32 },
            cores: audio_cores,
            quiet_after: if rng.below(3) != 0 { 96000 } else { 256 },
            low_slack: 0.0,
        };
        // Each step's events: the beat, a release or two, parameter lane events through a source, every source's input.
        let lost_now = rng.below(300) == 0; // a block that did not fit (keys past the merged room, a lost release)
        // SAFETY: live notes and a timing.
        unsafe { rust_core_notes_begin(side.notes, &timing) };
        for s in 0..plan.len() {
            let mut extra: Vec<Event> = Vec::with_capacity(16);
            let mut keys: Vec<Pending> = Vec::new();
            let mut order = 0u32;
            extra.push(note(NOTE_OFF, 0, 0, 0, 0.0, -1, 0)); // stands in for the beat: passed on as is
            keys.push((0, order, Ok(0), -1, 0xff, false));
            order += 1;
            let n = rng.below(3);
            for _ in 0..n {
                if plan[s].sources.is_empty() {
                    break;
                }
                let time = rng.below(FRAMES);
                let pid = rng.below(20) as i32;
                let ch = rng.below(4) as i16;
                let key = if rng.below(2) != 0 { (36 + rng.below(14)) as i16 } else { -1 };
                let modulation = rng.below(2) != 0;
                extra.push(parameter(time, pid, ch, key, modulation));
                let source = rng.below(plan[s].sources.len() as u32) as i16;
                keys.push((time, order, Ok(extra.len() - 1), source, 0xff, true));
                order += 1;
            }
            for c in 0..plan[s].sources.len() as i16 {
                for (i, e) in input.iter().enumerate() {
                    keys.push((e.time(), order, Err(i), c, tags[i], false));
                    order += 1;
                }
            }
            let mut keys: Vec<Key> = keys
                .into_iter()
                .map(|(time, order, at, source, tag, after_notes)| Key { time, order, event: Shared::new(match at { Ok(i) => &extra[i], Err(i) => &input[i] }), source, tag, after_notes })
                .collect();
            let mut overflow = lost_now;
            // SAFETY: live notes; keys, merged (CAPACITY events) and heard (CAPACITY channels, or none) as long as stated; the ID and the flag writable.
            let n = unsafe {
                rust_core_notes_route(
                    side.notes,
                    s as u32,
                    keys.as_mut_ptr(),
                    keys.len() as u32,
                    FRAMES,
                    &mut side.next_id,
                    merged.as_mut_ptr(),
                    CAPACITY as u32,
                    if plan[s].contexts.is_empty() { std::ptr::null_mut() } else { heard.as_mut_ptr() },
                    &mut overflow,
                )
            } as usize;
            tape.u32(n as u32);
            tape.bool(overflow);
            tape.see(&event_bytes(&merged[..n]));
            if !plan[s].contexts.is_empty() {
                tape.see(&heard[..n].iter().flat_map(|h| h.to_ne_bytes()).collect::<Vec<_>>());
            }
            totals[2] += n as u64;
            // The plugin: its time from the notes it holds, its NOTE_ENDs, sometimes a lost block, a reset, silence.
            let processed = rng.below(50) != 0;
            let reset = rng.below(400) == 0;
            let silent = rng.below(3) == 0;
            let spike = rng.below(200) == 0;
            let mut sound_limits = [0u32; 2]; // the limits for the step's sound contexts
            let loudness = rng.below(100);
            let live: u32 = plan[s].sources.iter().map(|src| route_live(side.routes[src.route as usize])).sum();
            {
                let a = side.activities[s].get();
                a.quiet.store(if silent { a.quiet.load(Relaxed) + FRAMES as u64 } else { 0 }, Relaxed);
                for c in 0..plan[s].contexts.len() {
                    let x = side.activities[plan.len() + c].get();
                    x.quiet.store(if silent { x.quiet.load(Relaxed) + FRAMES as u64 } else { 0 }, Relaxed);
                }
            }
            sent.clear();
            let p = &mut side.pending[s];
            let mut keep = 0;
            for i in 0..p.len() {
                if p[i].0 <= b {
                    sent.push(p[i].1);
                } else {
                    p[keep] = p[i];
                    keep += 1;
                }
            }
            p.truncate(keep);
            if loudness == 0 {
                sent.push(note(NOTE_END, 0, -1, (36 + b % 30) as i16, 0.0, -1, -1)); // one naming only a key
            }
            let mut voices: Vec<VoiceNote> = Vec::new();
            for (i, e) in merged[..n].iter().enumerate() {
                if e.space() != CORE_SPACE || e.size() != NOTE_SIZE {
                    continue;
                }
                let (id, port, channel, key) = e.address(event::NOTE_ID);
                let kind = e.kind();
                if kind == NOTE_ON && voices.len() < 8 {
                    voices.push(VoiceNote { note_id: if voices.len() % 2 == 1 { -1 } else { id }, port_index: port, channel, key, voices: 2, loudness: (loudness + i as u32) as f32 / 100.0 }); // by ID, or by channel and key
                }
                if (kind != NOTE_OFF && kind != NOTE_CHOKE) || id < 0 {
                    continue;
                }
                side.released += 1;
                if side.released.is_multiple_of(13) {
                    continue;
                }
                p.push((b + if kind == NOTE_CHOKE { 1 } else { end_tail }, note(NOTE_END, 0, channel, key, 0.0, id, port)));
            }
            let took = (plan[s].rest + plan[s].per_note * live as f32) * if spike { 3.0f32 } else { 1.0f32 };
            // Draft 2's importance report (RFC 0046), now and then none (draft 1): a list per context, its sound ID 7 and up, or one
            // for a plugin without contexts; each voice's tier, age and level drawn.
            let mut lists: Vec<oscairn_voice_budget_importance_t> = Vec::new();
            let ids = [7u32, 8];
            let reports = plan[s].own_voices && rng.below(4) != 0;
            let mut c = 0;
            while reports && c < plan[s].contexts.len().max(1) {
                let mut l = oscairn_voice_budget_importance_t {
                    context: if plan[s].contexts.is_empty() { u32::MAX } else { ids[c] },
                    voices: 0,
                    count: 0,
                    weight: 0.0,
                    least: [oscairn_voice_budget_least_t { tier: 0, flags: 0, age_ms: 0, level_db: 0.0, weight: 0.0 }; 16],
                };
                let voices_now = rng.below(2 * live + 1);
                let listed = rng.below(17);
                l.voices = voices_now as u16;
                l.count = listed.min(voices_now) as u16;
                for i in 0..l.count as usize {
                    let tier = rng.below(4);
                    let age = rng.below(3000);
                    let level = rng.below(120);
                    l.least[i] = oscairn_voice_budget_least_t { tier: tier as u8, flags: 0, age_ms: age as u16, level_db: -(level as f32), weight: 0.0 };
                }
                lists.push(l);
                c += 1;
            }
            let f = oscairn_finish {
                took,
                processed,
                reset,
                missed: false,
                own_voices: plan[s].own_voices,
                honors_volume: plan[s].honors,
                voices: 2 * live,
                voice_cost: plan[s].per_note as f64 * 0.5,
                notes: voices.as_ptr(),
                note_count: voices.len() as u32,
                sent: sent.as_ptr(),
                sent_count: sent.len() as u32,
                importance: lists.as_ptr(),
                importance_count: lists.len() as u32,
                contexts: ids.as_ptr(),
                context_count: plan[s].contexts.len().min(2) as u32,
                cpu: 0.0,
                wait: 0.0,
            };
            // SAFETY: live notes; the finish and its arrays live for the call.
            unsafe { rust_core_notes_finish(side.notes, s as u32, &f) };
            if plan[s].own_voices {
                // SAFETY: live notes and room for the step's contexts' limits.
                let limit = unsafe { rust_core_notes_voice_limit(side.notes, s as u32, 2 * live, sound_limits.as_mut_ptr(), plan[s].contexts.len() as u32) };
                side.activities[s].get().voice_limit.store(limit, Relaxed);
                tape.u32(side.activities[s].get().voice_limit.load(Relaxed));
                tape.see(&sound_limits.iter().flat_map(|l| l.to_ne_bytes()).collect::<Vec<_>>());
            }
        }
        // A MIDI tap and a harmony: the input through each one's route alone.
        sent.clear();
        let mut held = vec![[0u64; 2]; input.len()];
        // SAFETY: live routes and zones; the events and their tags as many as stated; the context a Vec of events; `held` a pair a event.
        unsafe {
            rust_core_route_events(side.routes[source_count as usize], &tap_zones, input.as_ptr(), input.len() as u32, tags.as_ptr(), true, &mut side.next_id, Some(collect), (&mut sent as *mut Vec<Event>).cast(), std::ptr::null_mut());
            rust_core_route_events(side.routes[source_count as usize + 1], &tap_zones, input.as_ptr(), input.len() as u32, std::ptr::null(), false, &mut side.next_id, None, std::ptr::null_mut(), held.as_mut_ptr());
        }
        tape.see(&event_bytes(&sent));
        tape.see(&held.iter().flat_map(|h| h.iter().flat_map(|w| w.to_ne_bytes())).collect::<Vec<_>>());
        // SAFETY: live notes.
        unsafe { rust_core_notes_end(side.notes, f32::NAN) };
        // Every route's state and every activity, compared.
        for &r in &side.routes {
            let mut p = [[0u8; 16]; 16];
            let mut h = [0u64; 2];
            // SAFETY: a live route, 256 writable bytes and two writable words.
            unsafe {
                rust_core_route_pedals(r, &mut p);
                rust_core_route_held_keys(r, &mut h);
            }
            tape.u32(route_live(r));
            tape.see(&p.concat());
            tape.see(&h.iter().flat_map(|w| w.to_ne_bytes()).collect::<Vec<_>>());
        }
        for a in &side.activities {
            tape.see(a.bytes());
        }
        tape.u32(side.next_id);
        // Now and then the plan is replaced: a connection leaves (retired, its pedals to those staying), the tap goes, the rest go on.
        if b % 500 == 499 && source_count != 0 {
            let gone = rng.below(source_count) as usize;
            let mut remaining = [[0u8; 16]; 16];
            for r in 0..source_count as usize {
                if r != gone {
                    let mut pedals = [[0u8; 16]; 16];
                    // SAFETY: a live route and 256 writable bytes.
                    unsafe { rust_core_route_pedals(side.routes[r], &mut pedals) };
                    for (x, p) in remaining.iter_mut().flatten().zip(pedals.iter().flatten()) {
                        *x = (*x).max(*p);
                    }
                }
            }
            sent.clear();
            let context: *mut c_void = (&mut sent as *mut Vec<Event>).cast();
            // SAFETY: live routes, 256 bytes of pedals and a context the emit callback takes.
            let ok = unsafe {
                let ok = rust_core_route_retire(side.routes[gone], &remaining, Some(collect), context);
                rust_core_route_let_go(side.routes[source_count as usize], Some(collect), context);
                ok
            };
            tape.bool(ok);
            tape.see(&event_bytes(&sent));
            build(&mut side, &plan, source_count, tape);
        }
        tape.block();
    }
}

fn route_live(route: *const NoteRoute) -> u32 {
    // SAFETY: a live route.
    unsafe { rust_core_route_live(route) }
}
use std::sync::atomic::Ordering::Relaxed;

#[test]
fn the_engine_core_gives_the_recorded_outputs() {
    let mut tape = Tape::open("engine-core.vec");
    let mut totals = [0u64; 3];
    for p in 0..tape.plans() {
        let blocks = tape.blocks();
        run(p, blocks, &mut tape, &mut totals);
    }
    println!("engine core differential: {} plans, {} blocks, {} input events, {} events sent", tape.plans(), totals[0], totals[1], totals[2]);
}
