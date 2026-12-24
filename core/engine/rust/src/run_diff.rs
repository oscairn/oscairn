// SPDX-License-Identifier: AGPL-3.0-or-later
//! engine-run-diff: a plan's block (the rust_core_run_* functions) over its notes, audio and routes, driven by
//! random plans and modeled plugins, and compared after every block with the recorded outputs (core/engine/tests/vectors/
//! engine-run.vec): every call the run makes on the plugins (in order, with what it hands them: the merged events, voice limits,
//! listener events, deadlines), the graph's audio out, MIDI out, event drops, note IDs, every route's state, every activity and the
//! parts' harmonies. Plans are replaced under it (retired connections, stranded plugins, taps gone, gains carried). The plugins are
//! modeled: what each sends is a function of what it was handed (notes on and off as an arpeggiator's, NOTE_ENDs, parameter-target
//! lane events, MIDI), blocks lost, late, reset, a clock that advances with each call. The core's guard rules the reference lacked get
//! no input: no missed blocks, no audio links, the callback's slack never low.

use crate::bindings::*;
use crate::core_diff::{midi, note, Act};
use crate::event::{Event, CORE_SPACE, NOTE_CHOKE, NOTE_END, NOTE_OFF, NOTE_ON, NOTE_SIZE, PARAM_SIZE, PARAM_VALUE};
use crate::route::{Zone, Zones};
use crate::run::Harmony;
use crate::vectors::{Tape, Xor};
use crate::*;
use std::ffi::c_void;

const FRAMES: u32 = 128;
const HOSTS: u32 = 24;
const PARAM_TARGET_SPACE: u16 = 1000;

fn param(time: u32, id: u32, v: f64) -> Event {
    let mut e = Event::header(PARAM_SIZE, time, CORE_SPACE, PARAM_VALUE, 0);
    e.set_u32(16, id);
    e.set_address(event::PARAM_NOTE, -1, -1, -1, -1);
    e.set_f64(48, v);
    e
}
fn lane(time: u32, lane: u32, set: bool, v: f64, id: i32, channel: i16, key: i16) -> Event {
    let mut e = Event::header(48, time, PARAM_TARGET_SPACE, 0, 0);
    e.set_u32(16, lane);
    e.set_u32(20, if set { 0 } else { 1 });
    e.set_address(24, id, 0, channel, key);
    e.set_f64(40, v);
    e
}
fn hash(bytes: &[u8], mut h: u64) -> u64 {
    for &b in bytes {
        h = (h ^ b as u64).wrapping_mul(1099511628211);
    }
    h
}
const HASH_BASIS: u64 = 1469598103934665603;

// A plan.
#[derive(Clone)]
struct PSource {
    from: i32,
    route: u32,
    zones: Zones,
    channel: i16,
    draining: bool,
}
#[derive(Clone)]
struct PStep {
    host: u32,
    worker: bool,
    late: bool,
    own_voices: bool,
    sources: Vec<PSource>,
    contexts: Vec<i16>,
    harmony: i32,
    lanes: Vec<oscairn_lane_route>,
    lanes_in: bool,
}
#[derive(Clone)]
struct PHarmony {
    route: u32,
    zones: Zones,
    input: bool,
    root: u8,
    scale: u16,
}
#[derive(Clone)]
struct PTap {
    step: i32,
    route: u32,
    zones: Zones,
    ports: u64,
    channel: u8,
}
#[derive(Clone)]
struct Plan {
    steps: Vec<PStep>,
    waves: Vec<u32>,
    harmonies: Vec<PHarmony>,
    taps: Vec<PTap>,
    paths: Vec<Vec<oscairn_curve>>,
    controls: Vec<(f64, bool)>,
    budget: f32,
    lossy: bool, // blocks lost and reset, with the budget off (the Rust core's guard reacts to losses)
}

fn zones(rng: &mut Xor, wide: bool) -> Zones {
    let mut z = Zones { count: if wide || rng.below(4) != 0 { 1 } else { 0 }, ..Zones::default() };
    z.zones[0] = Zone {
        low_key: if wide { 0 } else { (30 + rng.below(10)) as u8 },
        high_key: if wide { 127 } else { (60 + rng.below(40)) as u8 },
        high_velocity: 1.0,
        channels: 0xFFFF,
        curve: 1.0,
        sources: !0,
        max_notes: if rng.below(3) != 0 { 0 } else { 2 + rng.below(6) as u16 },
        part: rng.below(3),
        reserve: rng.below(4) as u16,
        priority: rng.below(11) as u8,
        ..Zone::default()
    };
    z
}

fn random_plan(rng: &mut Xor, routes: &mut u32) -> Plan {
    let lossy = rng.below(3) == 0;
    let budget = if lossy || rng.below(2) != 0 { 0.0 } else { -1.0 }; // no budget to shed for: its rules differ between the cores
    let mut p = Plan { steps: Vec::new(), waves: Vec::new(), harmonies: Vec::new(), taps: Vec::new(), paths: Vec::new(), controls: Vec::new(), budget, lossy };
    let mut ids: Vec<u32> = (0..HOSTS).collect();
    for h in (2..=HOSTS).rev() {
        let j = rng.below(h) as usize;
        ids.swap(h as usize - 1, j);
    }
    let n = 1 + rng.below(10);
    for i in 0..n {
        // A plugin giving up its own voices only with no budget: the Rust core's voice limits under a budget have rules the reference lacks.
        let mut s = PStep {
            host: ids[i as usize],
            worker: rng.below(3) == 0,
            late: rng.below(5) == 0,
            own_voices: p.budget == 0.0 && rng.below(4) == 0,
            sources: Vec::new(),
            contexts: Vec::new(),
            harmony: -1,
            lanes: Vec::new(),
            lanes_in: false,
        };
        if rng.below(6) == 0 {
            s.contexts = vec![0, 1];
        }
        let m = if rng.below(5) != 0 { 1 + rng.below(3) } else { 0 };
        for k in 0..m {
            let src = PSource {
                from: if i != 0 && rng.below(2) != 0 { rng.below(i) as i32 } else { -1 },
                route: {
                    *routes += 1;
                    *routes - 1
                },
                zones: zones(rng, false),
                channel: if s.contexts.is_empty() { -1 } else { s.contexts[k as usize % 2] },
                draining: rng.below(10) == 0,
            };
            s.sources.push(src);
        }
        p.steps.push(s);
    }
    // Waves: steps in order, a wave ending now and then (a step's sources are in earlier steps).
    for i in 1..n {
        if rng.below(2) != 0 {
            p.waves.push(i);
        }
    }
    p.waves.push(n);
    // Lanes: from a step to a later one, plain or through a control.
    for i in 0..n.saturating_sub(1) {
        let m = rng.below(3);
        for _ in 0..m {
            let target = (i + 1 + rng.below(n - i - 1)) as i32;
            let mut r = oscairn_lane_route {
                lane: rng.below(3),
                target,
                param: rng.below(4),
                minimum: if rng.below(2) != 0 { 0.0 } else { -24.0 },
                maximum: if rng.below(2) != 0 { 1.0 } else { 24.0 },
                stepped: rng.below(4) == 0,
                notes: -1,
                channel: if rng.below(4) != 0 { -1 } else { 1 },
                control: -1,
            };
            if !p.steps[target as usize].sources.is_empty() && rng.below(2) != 0 {
                r.notes = rng.below(p.steps[target as usize].sources.len() as u32) as i16;
            }
            if rng.below(2) == 0 {
                let mut path = Vec::new();
                let m2 = 1 + rng.below(3);
                for _ in 0..m2 {
                    path.push(oscairn_curve {
                        kind: rng.below(6) as u8,
                        start: rng.unit() * 0.3,
                        end: 0.5 + rng.unit() * 0.5,
                        shift: if rng.below(2) != 0 { 0.0 } else { rng.unit() * 2.0 - 1.0 },
                        low: -60.0 + rng.unit() * 20.0,
                        high: rng.unit() * 6.0 - 6.0,
                        exponent: 0.5 + rng.unit() * 3.0,
                        points: std::ptr::null(), // a table curve is newer than these vectors
                        point_count: 0,
                    });
                }
                r.control = p.paths.len() as i32;
                p.paths.push(path);
                let origin = rng.unit();
                p.controls.push((origin, rng.below(3) == 0));
            }
            p.steps[i as usize].lanes.push(r);
            p.steps[target as usize].lanes_in = true;
        }
    }
    let m = rng.below(3);
    for h in 0..m {
        let route = *routes;
        *routes += 1;
        let zones = zones(rng, true);
        let input = rng.below(4) != 0;
        let root = rng.below(12) as u8;
        p.harmonies.push(PHarmony { route, zones, input, root, scale: 0xAB5 | 1 });
        for s in &mut p.steps {
            if rng.below(3) == 0 {
                s.harmony = h as i32;
            }
        }
    }
    let m = rng.below(3);
    for _ in 0..m {
        let step = if rng.below(2) != 0 { -1 } else { rng.below(n) as i32 };
        let route = *routes;
        *routes += 1;
        let zones = zones(rng, true);
        let ports = 1 + rng.below(3) as u64;
        let channel = if rng.below(3) != 0 { 0 } else { 1 + rng.below(16) as u8 };
        p.taps.push(PTap { step, route, zones, ports, channel });
    }
    p
}
// A played change: the same plugins, some connections gone, the taps redone.
fn change(rng: &mut Xor, mut p: Plan, routes: &mut u32) -> Plan {
    for s in &mut p.steps {
        if !s.sources.is_empty() && rng.below(3) == 0 {
            let at = rng.below(s.sources.len() as u32) as usize;
            s.sources.remove(at);
        }
    }
    if !p.steps.is_empty() && rng.below(3) == 0 {
        p.steps.pop();
        *p.waves.last_mut().expect("a wave") = p.steps.len() as u32;
    }
    if p.steps.is_empty() {
        return random_plan(rng, routes);
    }
    while p.waves.len() > 1 && p.waves[p.waves.len() - 2] >= *p.waves.last().expect("a wave") {
        let at = p.waves.len() - 2;
        p.waves.remove(at);
    }
    let count = p.steps.len() as i32;
    for s in &mut p.steps {
        for src in &mut s.sources {
            if src.from >= count {
                src.from = -1;
            }
        }
        s.lanes.retain(|l| l.target < count);
    }
    p.taps.retain(|t| !(t.step >= count || rng.below(3) == 0));
    p
}

struct Built {
    notes: *mut Notes,
    audio: *mut Audio,
    run: *mut Run,
}
impl Built {
    const NONE: Built = Built { notes: std::ptr::null_mut(), audio: std::ptr::null_mut(), run: std::ptr::null_mut() };
    fn free(&mut self) {
        // SAFETY: made by rust_core_run_new, rust_core_audio_new and rust_core_notes_new, freed once (null ones are skipped).
        unsafe {
            if !self.run.is_null() {
                rust_core_run_free(self.run);
            }
            if !self.audio.is_null() {
                rust_core_audio_free(self.audio);
            }
            rust_core_notes_free(self.notes);
        }
        *self = Built::NONE;
    }
}

// A plan's routes, activities, notes, audio and run; the modeled plugins' state.
struct Side {
    routes: Vec<*mut NoteRoute>,
    activities: Vec<Act>, // a host's, then its two contexts'
    harmonies: [Harmony; 8],
    now: Built,
    was: Built,
    log: Vec<u64>, // every call on the plugins, hashed with what it carried
    clock: i64,
    drops: u64,
    next_id: u32,
    midi_count: u32,
    midi: Vec<u64>, // 1024 oscairn_midi, as zeroed words for their alignment
    sent: Vec<Vec<Event>>, // per step, what its plugin sent this block
    host_of: Vec<u32>,
    out: [Vec<f32>; 2],
    plan: *const Plan,
    block: u32,
    voices: [VoiceNote; 4],
    importance: [oscairn_voice_budget_importance_t; 2],
}
impl Drop for Side {
    fn drop(&mut self) {
        self.now.free();
        self.was.free();
        for &r in &self.routes {
            // SAFETY: made by rust_core_route_new, freed once.
            unsafe { rust_core_route_free(r) };
        }
    }
}
use crate::notes::VoiceNote;

impl Side {
    fn new() -> Box<Side> {
        let least = oscairn_voice_budget_least_t { tier: 0, flags: 0, age_ms: 0, level_db: 0.0, weight: 0.0 };
        let importance = oscairn_voice_budget_importance_t { context: 0, voices: 0, count: 0, weight: 0.0, least: [least; 16] };
        Box::new(Side {
            routes: Vec::new(),
            activities: (0..HOSTS * 3).map(|_| Act::new(-1.0, -1.0)).collect(),
            harmonies: [Harmony::default(); 8],
            now: Built::NONE,
            was: Built::NONE,
            log: Vec::new(),
            clock: 1_000_000_000,
            drops: 0,
            next_id: 0,
            midi_count: 0,
            midi: vec![0; 1024 * 3],
            sent: Vec::new(),
            host_of: Vec::new(),
            out: [vec![0.0; FRAMES as usize], vec![0.0; FRAMES as usize]],
            plan: std::ptr::null(),
            block: 0,
            voices: [VoiceNote { note_id: 0, port_index: 0, channel: 0, key: 0, voices: 0, loudness: 0.0 }; 4],
            importance: [importance; 2],
        })
    }
    fn route(&mut self, r: u32) -> *mut NoteRoute {
        while self.routes.len() <= r as usize {
            let n = self.routes.len();
            self.routes.push(rust_core_route_new(1, if n.is_multiple_of(3) { 0 } else { 1 }, if n.is_multiple_of(2) { 0 } else { 64 }));
        }
        self.routes[r as usize]
    }
    fn build(&mut self, p: &Plan, replace: bool) {
        let mut sources: Vec<Vec<oscairn_source>> = p.steps.iter().map(|_| Vec::new()).collect();
        let mut contexts: Vec<Vec<oscairn_context>> = p.steps.iter().map(|_| Vec::new()).collect();
        let mut steps = Vec::new();
        let mut audio = Vec::new();
        let mut outs = Vec::new();
        self.host_of.clear();
        for (i, s) in p.steps.iter().enumerate() {
            self.host_of.push(s.host);
            for src in &s.sources {
                let route = self.route(src.route);
                sources[i].push(oscairn_source { route, zones: &src.zones, peers: std::ptr::null(), peer_count: 0, channel: src.channel, draining: src.draining, from: src.from });
            }
            for (c, &channel) in s.contexts.iter().enumerate() {
                contexts[i].push(oscairn_context { channel, activity: self.activities[(s.host * 3 + 1) as usize + c].core(), id: 1000 + s.host * 3 + c as u32 });
            }
            let host = (s.host as usize + 1) as *const c_void;
            steps.push(oscairn_step {
                activity: self.activities[(s.host * 3) as usize].core(),
                sources: sources[i].as_ptr(),
                source_count: sources[i].len() as u32,
                contexts: contexts[i].as_ptr(),
                context_count: contexts[i].len() as u32,
                lane: if s.worker { 1 + s.host % 2 } else { 0 },
                in_process: !s.worker,
                late_lane: s.late,
                next: std::ptr::null(),
                next_count: 0,
                host,
                id: 100 + s.host,
                harmony: s.harmony,
                lane_routes: s.lanes.as_ptr(),
                lane_route_count: s.lanes.len() as u32,
                lanes_in: s.lanes_in,
                may_rest: s.host % 3 != 0,
            });
            audio.push(oscairn_audio_step {
                host,
                inputs: 0,
                outputs: 2,
                metered: 2,
                peaks: std::ptr::null_mut(),
                activity: self.activities[(s.host * 3) as usize].core(),
                routes: std::ptr::null(),
                route_count: 0,
                buses: std::ptr::null(),
                bus_count: 0,
            });
            for c in 0..2u32 {
                outs.push(oscairn_audio_route { source: i as i32, from: c, to: c, gain: 0.5, live: [(1 + i % 3) as u8, 0, 0, 0] });
            }
        }
        let mut budgeted = vec![false; steps.len() + 1];
        let mut harmonies = Vec::new();
        for (h, ph) in p.harmonies.iter().enumerate() {
            let route = self.route(ph.route);
            harmonies.push(oscairn_harmony_source { route, zones: &ph.zones, input: ph.input, root: ph.root, scale: ph.scale, last: &mut self.harmonies[h] });
        }
        let mut taps = Vec::new();
        for t in &p.taps {
            let route = self.route(t.route);
            taps.push(oscairn_tap { step: t.step, route, zones: &t.zones, ports: t.ports, channel: t.channel });
        }
        let controls: Vec<oscairn_control> =
            (0..p.paths.len()).map(|c| oscairn_control { path: p.paths[c].as_ptr(), count: p.paths[c].len() as u32, origin: p.controls[c].0, modulate: p.controls[c].1 }).collect();
        // SAFETY: the arrays and the objects they name (routes, activities, zones, curves, harmonies) live until the run is freed; every array is copied by the calls.
        let b = unsafe {
            let notes = rust_core_notes_new(steps.as_ptr(), steps.len() as u32, 3, budgeted.as_mut_ptr());
            let audio = rust_core_audio_new(audio.as_ptr(), audio.len() as u32, outs.as_ptr(), outs.len() as u32, 0, 2, FRAMES);
            let run = rust_core_run_new(
                notes,
                audio,
                steps.as_ptr(),
                budgeted.as_ptr(),
                steps.len() as u32,
                p.waves.as_ptr(),
                p.waves.len() as u32,
                harmonies.as_ptr(),
                harmonies.len() as u32,
                taps.as_ptr(),
                taps.len() as u32,
                controls.as_ptr(),
                controls.len() as u32,
            );
            Built { notes, audio, run }
        };
        if !self.now.run.is_null() && replace {
            // SAFETY: two live, different runs; `midi` holds 1024 messages and the counters are ours.
            unsafe { rust_core_run_adopt(b.run, self.now.run, true, 240, self.midi.as_mut_ptr().cast(), &mut self.midi_count, &mut self.drops) };
        }
        self.was.free();
        self.was = std::mem::replace(&mut self.now, b); // the plan replaced is kept a block, as Graph retires it
        self.plan = p;
        self.sent = vec![Vec::new(); p.steps.len()];
    }
}

// The plugins: what a step's plugin does with the events it is handed, a function of them and the block alone. Every draw is its own
// statement, as in core_diff.
fn side<'a>(c: *mut c_void) -> &'a mut Side {
    // SAFETY: the context is the live Side the block was run on; the core calls one plugin function at a time.
    unsafe { &mut *c.cast::<Side>() }
}
fn plan_of<'a>(c: *mut c_void) -> &'a Plan {
    // SAFETY: the plan the side was built from lives in the test's list of plans.
    unsafe { &*side(c).plan }
}
fn log(c: *mut c_void, what: u64, s: u32, bytes: &[u8]) {
    let x = side(c);
    x.log.push(hash(bytes, hash(&s.to_ne_bytes(), what)));
    let n = x.log.len() as i64;
    x.clock += 1000 + n * 7919 % 50000 + if n % 97 != 0 { 0 } else { 3_000_000 };
}
fn rng(c: *mut c_void, s: u32, salt: u32) -> Xor {
    let x = side(c);
    Xor((x.block as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((x.host_of[s as usize] as u64) << 20) ^ salt as u64 ^ 0x5555)
}
fn bytes_of(e: &[Event]) -> Vec<u8> {
    crate::vectors::event_bytes(e)
}
fn events_at<'a>(e: *const Event, n: u32) -> &'a [Event] {
    // SAFETY: the core hands `n` events.
    unsafe { slice(e, n) }
}
fn play(c: *mut c_void, s: u32, e: &[Event]) -> bool {
    log(c, 1, s, &bytes_of(e));
    let x = side(c);
    let mut r = rng(c, s, hash(&bytes_of(e), HASH_BASIS) as u32);
    let out = &mut x.sent[s as usize];
    out.clear();
    for k in e {
        if k.space() != CORE_SPACE || k.size() != NOTE_SIZE {
            continue;
        }
        let (id, _, channel, key) = k.address(event::NOTE_ID);
        let kind = k.kind();
        if kind == NOTE_ON && out.len() < 40 {
            let up = 127.min(key as i32 + 12) as i16;
            out.push(note(NOTE_ON, k.time(), channel, up, k.f64_at(event::NOTE_VELOCITY), -1, 0));
            out.push(note(NOTE_OFF, (FRAMES - 1).min(k.time() + 30), channel, up, 0.0, -1, 0));
        }
        if (kind == NOTE_OFF || kind == NOTE_CHOKE) && id >= 0 && r.below(3) != 0 {
            out.push(note(NOTE_END, 0, channel, key, 0.0, id, 0));
        }
    }
    let m = if r.below(40) != 0 { r.below(4) } else { 600 };
    for _ in 0..m {
        let time = r.below(FRAMES);
        let which = r.below(3);
        let set = r.below(2) != 0;
        let u = r.unit();
        let scale = if r.below(4) != 0 { 2.0 } else { 6.0 };
        let v = u * scale - if r.below(4) != 0 { 1.0 } else { 3.0 };
        let id = if r.below(4) != 0 { -1 } else { r.below(30) as i32 };
        let ch = r.below(4) as i16;
        let key = if r.below(4) != 0 { -1 } else { 60 };
        out.push(lane(time, which, set, v, id, ch, key));
    }
    if r.below(5) == 0 {
        let time = r.below(FRAMES);
        let status = (0xB0 | r.below(16)) as u8;
        let a = r.below(128) as u8;
        let b = r.below(128) as u8;
        out.push(midi(time, status, a, b));
    }
    if r.below(7) == 0 {
        let time = r.below(FRAMES);
        let ch = r.below(16) as i16;
        let key = (36 + r.below(40)) as i16;
        let v = r.unit();
        out.push(note(NOTE_ON, time, ch, key, v, -1, 0));
    }
    // SAFETY: the run's audio, a step's two output channels of FRAMES samples.
    let o = unsafe { rust_core_audio_buffers(if x.plan.is_null() { std::ptr::null_mut() } else { x.now.audio }, s as i32, true) };
    for ch in 0..2 {
        for f in 0..FRAMES as usize {
            let sample = (r.unit() - 0.5) as f32;
            // SAFETY: as above.
            unsafe { *(*o.add(ch)).add(f) = sample * if r.below(9) != 0 { 1.0 } else { 0.0 } };
        }
    }
    !plan_of(c).lossy || r.below(10) != 0
}

unsafe extern "C-unwind" fn p_sent(c: *mut c_void, s: u32, n: *mut u32) -> *const Event {
    log(c, 2, s, &[]);
    let x = side(c);
    // SAFETY: `n` is writable.
    unsafe { *n = x.sent[s as usize].len() as u32 };
    x.sent[s as usize].as_ptr()
}
unsafe extern "C-unwind" fn p_start(c: *mut c_void, s: u32, e: *const Event, n: u32) -> bool {
    let worker = plan_of(c).steps[s as usize].worker;
    log(c, 3, s, &[]);
    if worker {
        play(c, s, events_at(e, n));
    }
    worker
}
unsafe extern "C-unwind" fn p_render(c: *mut c_void, s: u32, e: *const Event, n: u32) -> bool {
    play(c, s, events_at(e, n))
}
unsafe extern "C-unwind" fn p_finish(c: *mut c_void, s: u32) -> bool {
    log(c, 4, s, &[]);
    !plan_of(c).lossy || rng(c, s, 4).below(8) != 0
}
unsafe extern "C-unwind" fn p_late(c: *mut c_void, s: u32) -> bool {
    log(c, 5, s, &[]);
    plan_of(c).steps[s as usize].late
}
unsafe extern "C-unwind" fn p_panic(c: *mut c_void, s: u32) {
    log(c, 6, s, &[]);
}
unsafe extern "C-unwind" fn p_kept(c: *mut c_void, s: u32) -> bool {
    log(c, 7, s, &[]);
    rng(c, s, 7).below(2) != 0
}
unsafe extern "C-unwind" fn p_was_reset(c: *mut c_void, s: u32) -> bool {
    log(c, 8, s, &[]);
    plan_of(c).lossy && rng(c, s, 8).below(20) == 0
}
unsafe extern "C-unwind" fn p_asleep(c: *mut c_void, s: u32) -> bool {
    log(c, 9, s, &[]);
    rng(c, s, 9).below(3) == 0
}
unsafe extern "C-unwind" fn p_own_voices(c: *mut c_void, s: u32) -> bool {
    log(c, 10, s, &[]);
    plan_of(c).steps[s as usize].own_voices
}
unsafe extern "C-unwind" fn p_honors_volume(c: *mut c_void, s: u32) -> bool {
    log(c, 11, s, &[]);
    rng(c, s, 11).below(2) != 0
}
unsafe extern "C-unwind" fn p_missed(c: *mut c_void, s: u32) -> u64 {
    log(c, 12, s, &[]);
    0 // no missed blocks (the Rust core's guard alone reads them)
}
unsafe extern "C-unwind" fn p_took(c: *mut c_void, s: u32) -> f64 {
    log(c, 13, s, &[]);
    5.0 + rng(c, s, 13).below(55) as f64 // under the deadline on every lane: its rule is the Rust core's alone
}
unsafe extern "C-unwind" fn p_voices(c: *mut c_void, s: u32, cost: *mut f64, notes: *mut *const VoiceNote, n: *mut u32) -> u32 {
    log(c, 14, s, &[]);
    let x = side(c);
    let mut r = rng(c, s, 14);
    for i in 0..4 {
        x.voices[i] = VoiceNote { note_id: r.below(30) as i32 - 1, port_index: 0, channel: r.below(2) as i16, key: (40 + r.below(30)) as i16, voices: 1 + r.below(3), loudness: r.unit() as f32 };
    }
    // SAFETY: `cost`, `notes` and `n` are writable.
    unsafe {
        *cost = 10.0 + r.below(40) as f64;
        *notes = x.voices.as_ptr();
        *n = r.below(5);
    }
    r.below(20)
}
unsafe extern "C-unwind" fn p_importance(c: *mut c_void, s: u32, lists: *mut *const oscairn_voice_budget_importance_t) -> u32 {
    // draft 2's report (RFC 0046): a list per context, by sound ID 7 and up
    log(c, 24, s, &[]);
    let x = side(c);
    let mut r = rng(c, s, 24);
    let n = r.below(3);
    for k in 0..n as usize {
        let least = oscairn_voice_budget_least_t { tier: 0, flags: 0, age_ms: 0, level_db: 0.0, weight: 0.0 };
        x.importance[k] = oscairn_voice_budget_importance_t { context: 7 + k as u32, voices: 0, count: 0, weight: 0.0, least: [least; 16] };
        let voices = r.below(20);
        let listed = r.below(17);
        x.importance[k].voices = voices as u16;
        x.importance[k].count = listed.min(voices) as u16;
        for i in 0..x.importance[k].count as usize {
            let tier = r.below(4);
            let age = r.below(3000);
            let level = r.below(120);
            x.importance[k].least[i] = oscairn_voice_budget_least_t { tier: tier as u8, flags: 0, age_ms: age as u16, level_db: -(level as f32), weight: 0.0 };
        }
    }
    // SAFETY: `lists` is writable.
    unsafe { *lists = x.importance.as_ptr() };
    n
}
unsafe extern "C-unwind" fn p_set_limits(c: *mut c_void, s: u32, limit: u32, p: *const oscairn_voice_budget_context_t, n: u32) {
    // SAFETY: `n` contexts, as the core says.
    let contexts = unsafe { slice(p, n) };
    log(c, 15, s, &context_bytes(contexts));
    log(c, 15, s, &limit.to_ne_bytes());
}
unsafe extern "C-unwind" fn p_sound(c: *mut c_void, s: u32, k: u32) -> u32 {
    log(c, 16, s, &k.to_ne_bytes());
    7 + k
}
unsafe extern "C-unwind" fn p_parameters(c: *mut c_void, s: u32, k: u32, emit: oscairn_emit, e: *mut c_void) {
    log(c, 17, s, &k.to_ne_bytes());
    let mut r = rng(c, s, 17 + k);
    let m = r.below(3);
    for _ in 0..m {
        let id = r.below(5);
        let v = r.unit();
        let p = param(0, id, v);
        // SAFETY: the core's emit callback and its context, for this call.
        unsafe { emit.expect("emit")(e, &p) };
    }
}
unsafe extern "C-unwind" fn p_listen(c: *mut c_void, node: u32, e: *const Event, n: u32, sent: bool) {
    log(c, 18 + sent as u64, node, &bytes_of(events_at(e, n)));
}
unsafe extern "C-unwind" fn p_now(c: *mut c_void) -> i64 {
    side(c).clock
}
unsafe extern "C-unwind" fn p_deadline(c: *mut c_void, at: i64, only: bool) {
    log(c, 20 + only as u64, 0, &at.to_ne_bytes());
}
unsafe extern "C-unwind" fn p_helpers(c: *mut c_void, n: u32, job: oscairn_job, context: *mut c_void) {
    log(c, 22, n, &[]);
    for i in 0..n {
        // SAFETY: the core's job and its context, for this call.
        unsafe { job.expect("job")(context, i) };
    }
}
unsafe extern "C-unwind" fn p_rest(c: *mut c_void, s: u32, frames: u32) -> bool {
    assert!(plan_of(c).steps[s as usize].host % 3 != 0, "rest asked of step {s}, which may not rest (no rest check, no input scan)");
    log(c, 23, s, &frames.to_ne_bytes());
    let slept = rng(c, s, 23).below(3) == 0;
    if slept {
        side(c).sent[s as usize].clear();
    }
    slept // a host taking the block sends nothing
}

fn context_bytes(contexts: &[oscairn_voice_budget_context_t]) -> Vec<u8> {
    // The struct's 16 bytes as the C++ hashed them, its padding as zeros: Rust leaves any bytes there.
    contexts.iter().flat_map(|c| [c.context, c.limit, c.reserve, u32::from_le_bytes([c.priority, c.flags, 0, 0])]).flat_map(u32::to_le_bytes).collect()
}

fn plugins(context: *mut c_void) -> oscairn_plugins {
    oscairn_plugins {
        context,
        sent: Some(p_sent),
        start: Some(p_start),
        render: Some(p_render),
        finish: Some(p_finish),
        late: Some(p_late),
        panic: Some(p_panic),
        kept: Some(p_kept),
        was_reset: Some(p_was_reset),
        asleep: Some(p_asleep),
        own_voices: Some(p_own_voices),
        honors_volume: Some(p_honors_volume),
        missed: Some(p_missed),
        took: Some(p_took),
        voices: Some(p_voices),
        importance: Some(p_importance),
        set_limits: Some(p_set_limits),
        sound: Some(p_sound),
        parameters: Some(p_parameters),
        listen: Some(p_listen),
        now: Some(p_now),
        deadline: Some(p_deadline),
        helpers: Some(p_helpers),
        rest: Some(p_rest),
        waited: None,
    }
}

fn input(rng: &mut Xor, out: &mut Vec<Event>, tags: &mut Vec<u8>) {
    out.clear();
    tags.clear();
    let flood = rng.below(50) == 0; // more harmony changes than a block holds
    let n = if flood { 40 } else { rng.below(6) };
    for i in 0..n {
        if flood {
            out.push(note(NOTE_ON, i * 3, 0, (30 + i) as i16, 0.5, -1, 0));
            tags.push(0xff);
            continue;
        }
        let span = if rng.below(20) != 0 { FRAMES } else { FRAMES + 8 };
        let t = rng.below(span); // now and then past the block (passed on as is)
        let c = rng.below(3) as i16;
        let k = (36 + rng.below(30)) as i16;
        match rng.below(8) {
            0..=2 => {
                let v = rng.unit();
                let id = if rng.below(3) != 0 { -1 } else { rng.below(20) as i32 };
                out.push(note(NOTE_ON, t, c, k, v, id, 0));
            }
            3 | 4 => out.push(note(NOTE_OFF, t, c, k, 0.0, -1, 0)),
            5 => {
                let v = if rng.below(2) != 0 { 0 } else { 127 };
                out.push(midi(t, 0xB0 | c as u8, 64, v));
            }
            6 => {
                let v = rng.below(128) as u8;
                out.push(midi(t, 0xD0 | c as u8, v, 0));
            }
            _ => {
                let v = rng.below(128) as u8;
                out.push(midi(t, 0x90 | c as u8, k as u8, v));
            }
        }
        tags.push(if rng.below(3) != 0 { rng.below(2) as u8 } else { 0xff });
    }
}

fn run(seed: u32, blocks: u32, tape: &mut Tape, totals: &mut [u64; 4]) {
    tape.plan(seed, blocks);
    let mut rng = Xor((seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(7));
    let mut routes = 0u32;
    let mut plans: Vec<Box<Plan>> = vec![Box::new(random_plan(&mut rng, &mut routes))];
    let mut side = Side::new();
    side.build(&plans[0], false);
    let mut events: Vec<Event> = Vec::new();
    let mut tags: Vec<u8> = Vec::new();
    let mut live = [1.0f32; 256];
    for b in 0..blocks {
        if b != 0 && rng.below(200) == 0 {
            let played = rng.below(3) != 0;
            let last = plans.last().expect("a plan");
            let next = if played { change(&mut rng, (**last).clone(), &mut routes) } else { random_plan(&mut rng, &mut routes) };
            plans.push(Box::new(next));
            side.build(plans.last().expect("a plan"), true);
            totals[0] += 1;
        }
        input(&mut rng, &mut events, &mut tags);
        let mut beat = Event::default();
        beat.0[0] = 40;
        let mut params: [oscairn_param; 3] = std::array::from_fn(|_| oscairn_param { node: 0, event: Event::default() });
        let param_count = rng.below(4);
        for item in params.iter_mut().take(param_count as usize) {
            let st = &plans.last().expect("a plan").steps[rng.below(plans.last().expect("a plan").steps.len() as u32) as usize];
            let node = if rng.below(3) != 0 { 100 + st.host } else { 1000 + st.host * 3 + rng.below(2) };
            let id = rng.below(4);
            let v = rng.unit();
            *item = oscairn_param { node, event: param(0, id, v) };
        }
        for gain in live.iter_mut().take(4).skip(1) {
            if rng.below(5) == 0 {
                *gain = rng.unit() as f32;
            }
        }
        let p = plans.last().expect("a plan");
        let panic_input = rng.below(150) == 0;
        let panic_notes = rng.below(300) == 0;
        let listening = rng.below(2) != 0;
        let parallel = rng.below(4) != 0;
        let has_deadline = rng.below(2) != 0;
        let deadlines = rng.below(2) != 0;
        let transport_wake = rng.below(8) == 0;
        let worth = if rng.below(2) != 0 { 0.0 } else { 30.0 };
        let timing = crate::notes::Timing {
            budget: p.budget,
            period: 2666.67f32,
            deadline: 2266.67f32,
            allowance: if rng.below(2) != 0 { 1333.33f32 } else { 1000.0f32 },
            cores: 1.0 + rng.below(3) as f32,
            quiet_after: if rng.below(3) != 0 { 96000 } else { 256 },
            low_slack: 0.0,
        };
        side.block = b;
        let mut outs: [*mut f32; 2] = [side.out[0].as_mut_ptr(), side.out[1].as_mut_ptr()];
        // The callback's deadline a second away: its slack never runs low (the Rust core alone acts on that).
        let block = oscairn_run_block {
            inputs: std::ptr::null(),
            ni: 0,
            outputs: outs.as_mut_ptr(),
            no: 2,
            frames: FRAMES,
            fade: 48,
            events: events.as_ptr(),
            count: events.len() as u32,
            tags: tags.as_ptr(),
            params: params.as_ptr(),
            param_count,
            beat: &beat,
            panic_input,
            panic_notes,
            listening,
            parallel,
            deadlines,
            transport_wake,
            timing,
            deadline: if has_deadline { side.clock + 1_000_000_000 } else { 0 },
            worth,
            live_from: live.as_ptr(),
            live_to: live.as_ptr(),
            live_set: live.as_ptr(),
            next_id: &mut side.next_id,
            drops: &mut side.drops,
            midi: side.midi.as_mut_ptr().cast(),
            midi_count: &mut side.midi_count,
            gone: 0,
        };
        let calls = plugins((&mut *side as *mut Side).cast());
        // SAFETY: a live run, a block whose arrays and counters live for the call, and plugins whose context is the side (used through that pointer alone while the run is called).
        let rendered = unsafe { rust_core_run_block(side.now.run, &block, &calls) };
        side.log.push(rendered as u64);
        let x = &mut *side;
        for l in &x.log {
            tape.see(&l.to_ne_bytes());
        }
        totals[1] += x.log.len() as u64;
        x.log.clear();
        for o in &x.out {
            tape.see(&o.iter().flat_map(|s| s.to_ne_bytes()).collect::<Vec<_>>());
        }
        tape.u32(x.midi_count);
        // SAFETY: the first `midi_count` of the 1024 messages, zeroed and then written by the core.
        let midi = unsafe { std::slice::from_raw_parts(x.midi.as_ptr().cast::<oscairn_midi>(), x.midi_count as usize) };
        // Each message's 24 bytes, its padding as zeros.
        tape.see(&midi.iter().flat_map(|m| [&m.time.to_le_bytes()[..], &[0; 4], &m.ports.to_le_bytes(), &[m.size], &m.bytes, &[0; 4]].concat()).collect::<Vec<_>>());
        totals[2] += x.midi_count as u64;
        x.midi_count = 0;
        tape.see(&x.drops.to_ne_bytes());
        tape.u32(x.next_id);
        // SAFETY: the harmonies' own bytes.
        tape.see(unsafe { std::slice::from_raw_parts(x.harmonies.as_ptr().cast::<u8>(), std::mem::size_of_val(&x.harmonies)) });
        for a in &x.activities {
            tape.see(a.bytes());
        }
        for &r in &x.routes {
            let mut pedals = [[0u8; 16]; 16];
            let mut held = [0u64; 2];
            // SAFETY: a live route, 256 writable bytes and two writable words.
            unsafe {
                rust_core_route_pedals(r, &mut pedals);
                rust_core_route_held_keys(r, &mut held);
                tape.u32(rust_core_route_live(r));
            }
            tape.see(&pedals.concat());
            tape.see(&held.iter().flat_map(|w| w.to_ne_bytes()).collect::<Vec<_>>());
        }
        tape.block();
        totals[3] += 1;
    }
}

#[test]
fn a_plans_block_gives_the_recorded_outputs() {
    let mut tape = Tape::open("engine-run.vec");
    let mut totals = [0u64; 4];
    for p in 0..tape.plans() {
        let blocks = tape.blocks();
        run(p, blocks, &mut tape, &mut totals);
    }
    println!("engine run differential: {} plans ({} replaced), {} blocks, {} plugin calls, {} MIDI messages", tape.plans(), totals[0], totals[3], totals[1], totals[2]);
}
