//! oscairn-core-bench: the engine core's voice budget, timed per block, as tools/engine-bench/core_bench.cpp
//! did before stage 11 (oscairn/oscairn#23): 8 parts, each on a lane of its own (chain), four pianos holding
//! pedaled notes (0 to 240 in all, a re-struck key ending its earlier note as key assign Single does), reporting
//! their voices and importance (oscairn.voice-budget draft 2) or not. Each phase of a block through the core's
//! Rust API: begin, the steps' routing and voice limits, their finish (the importance report taken), end (the
//! lanes judged, recover); and the worker's side apart: building the report (Importance::list, the SDK's helper,
//! ported below). The lanes stay well within their limits: the budget's cost when nothing has to be given up. An
//! "admit" row strikes one note into each piano every block.
//!   oscairn-core-bench [--check] [blocks]
//! The benches that load plugins and run worker processes are the modules below.

#[cfg(unix)]
pub mod group;
#[cfg(unix)]
pub mod handoff;
#[cfg(unix)]
pub mod measure;
#[cfg(unix)]
pub mod rest;
#[cfg(unix)]
pub mod session;

pub use crate::worker::sys::{steady_ns, thread_cpu_ns};
/// This thread scheduled as the engine's audio thread; false where the system refused.
pub fn make_realtime(period: std::time::Duration) -> bool {
    crate::worker::sys::make_realtime(period.as_secs_f64() * 1e6, crate::worker::sys::ENGINE_AUDIO)
}

use crate::bindings::{oscairn_voice_budget_context_t as Context, oscairn_voice_budget_importance_t as Listed, oscairn_voice_budget_least_t as Least};
use crate::budget::Activity;
use crate::event::{Event, CORE_SPACE, MIDI, NOTE_CHOKE, NOTE_END, NOTE_ID, NOTE_OFF, NOTE_ON, NOTE_SIZE};
use crate::notes::{Key, Notes, Rendered, Source, Step, Timing};
use crate::route::{NoteRoute, Zones, SLOTS};
use crate::{Route, Routes, Shared};
use std::ptr::NonNull;
use std::time::Instant;

const FRAMES: u32 = 128;
const PARTS: usize = 8;
const PIANOS: usize = 4;
/// Host::maxProcessEvents (core/plugin-host/include/kick_clap/Host.h:213), the events a step's block may merge.
const MAX_PROCESS_EVENTS: usize = 2 * SLOTS + 1 + 32;
/// frames * 1000 / 48000, the block the bench times (core_bench.cpp's blockMs).
const BLOCK_MS: f64 = FRAMES as f64 * 1000.0 / 48000.0;

/// Graph::Activity's defaults (core/engine/include/oscairn/graph.h:509): -1 until measured, a per-note scale of 1.
fn activity() -> Activity {
    let a = Activity::default();
    a.rest.set(-1.0);
    a.per_note.set(-1.0);
    a.seed_rest.set(-1.0);
    a.seed_note.set(-1.0);
    a.per_note_scale.set(1.0);
    a
}
/// One voice of the bench's piano (core_bench.cpp's Voice).
#[derive(Clone)]
struct Voice {
    on: bool,
    held: bool,
    pedaled: bool,
    id: i32,
    key: i16,
    db: f64,
    born: u32,
    order: u64,
}

/// The piano the bench plays (core_bench.cpp's Instance): 128 voices, key assign Single, a pedal.
struct Instance {
    voices: Vec<Voice>,
    pedal: bool,
    started: u64,
    limits: Limits,
    importance: Importance,
    ends: Vec<Event>,
}

impl Instance {
    fn new() -> Instance {
        Instance {
            voices: vec![Voice { on: false, held: false, pedaled: false, id: -1, key: 0, db: 0.0, born: 0, order: 0 }; 128],
            pedal: false,
            started: 0,
            limits: Limits::new(),
            importance: Importance::new(),
            ends: Vec::new(),
        }
    }
    fn sounding(&self) -> u32 {
        self.voices.iter().filter(|v| v.on).count() as u32
    }
    fn end_at(&mut self, i: usize) {
        let v = &mut self.voices[i];
        let mut e = Event::header(NOTE_SIZE, 0, CORE_SPACE, NOTE_END, 0);
        e.set_address(NOTE_ID, v.id, 0, 0, v.key);
        v.on = false;
        self.ends.push(e);
    }
    /// The piano's own note handling (core_bench.cpp's Instance::play).
    fn play(&mut self, e: &Event, block: u32) {
        if e.space() != CORE_SPACE {
            return;
        }
        if e.kind() == MIDI {
            let (_, d) = e.midi_bytes();
            if d[0] & 0xf0 == 0xb0 && d[1] == 64 {
                self.pedal = d[2] >= 64;
            }
            return;
        }
        if e.size() != NOTE_SIZE {
            return;
        }
        let (id, _port, _channel, key) = e.address(NOTE_ID);
        if e.kind() == NOTE_ON {
            for i in 0..self.voices.len() {
                if self.voices[i].on && self.voices[i].key == key {
                    self.end_at(i);
                }
            }
            if let Some(v) = self.voices.iter_mut().find(|v| !v.on) {
                *v = Voice {
                    on: true,
                    held: true,
                    pedaled: false,
                    id,
                    key,
                    db: 20.0 * e.f64_at(crate::event::NOTE_VELOCITY).max(1e-3).log10(),
                    born: block,
                    order: self.started + 1,
                };
                self.started += 1;
            }
            return;
        }
        let pedal = self.pedal;
        for i in 0..self.voices.len() {
            let (on, mine, held) = {
                let v = &self.voices[i];
                (v.on, v.id == id && v.key == key, v.held)
            };
            if !on || !mine {
                continue;
            }
            if e.kind() == NOTE_OFF && held {
                let v = &mut self.voices[i];
                v.held = false;
                v.pedaled = pedal;
            }
            if e.kind() == NOTE_CHOKE {
                self.end_at(i);
            }
        }
    }
    /// The voice as the order sees it (core_bench.cpp's Instance::candidate).
    fn candidate(v: &Voice, block: u32) -> Candidate {
        Candidate {
            context: SELECTED,
            selected: true,
            held: v.held,
            ending: false,
            mono: false,
            loudness: 10f64.powf(f64::from(v.db as f32 - 6.0f32 * (block - v.born) as f32 * BLOCK_MS as f32 / 1000.0) / 20.0),
            age: v.order,
            pedaled: v.pedaled,
            age_ms: f64::from(block - v.born) * BLOCK_MS,
            weight: 2.0,
        }
    }
}

/// The host's settings for one instance (voice-budget-plugin.hpp's Limits).
struct Limits {
    limit: u32,
    contexts: [Context; MAX_CONTEXTS],
    count: u32,
}

impl Limits {
    fn new() -> Limits {
        Limits { limit: 0, contexts: [Context { context: 0, limit: 0, reserve: 0, priority: 0, flags: 0 }; MAX_CONTEXTS], count: 0 }
    }
    fn set(&mut self, voices: u32, list: &[Context], n: u32) {
        self.limit = voices;
        self.count = if list.is_empty() { 0 } else { n.min(MAX_CONTEXTS as u32) };
        let n = self.count as usize;
        self.contexts[..n].copy_from_slice(&list[..n]);
    }
    /// A context's settings: its own entry; else, for one a channel selects, the entry for the selected
    /// contexts; else none (no limit or reserve, priority 0).
    fn of(&self, id: u32, selected: bool) -> Context {
        let mut found = None;
        for i in 0..self.count as usize {
            if self.contexts[i].context == id && id != SELECTED {
                return self.contexts[i];
            }
            if selected && self.contexts[i].context == SELECTED {
                found = Some(self.contexts[i]);
            }
        }
        found.unwrap_or(Context { context: id, limit: 0, reserve: 0, priority: 0, flags: 0 })
    }
}

// RFC 0046's scale, the same in every plugin (voice-budget-plugin.hpp:75-79).
const STRUCK_MS: f64 = 50.0;
const INAUDIBLE_DB: f64 = -60.0;
const AGED_DB_PER_SECOND: f64 = 1.0;
const AGED_SECONDS_MOST: f64 = 10.0;
const RELEASED: u8 = 0;
const PEDALED: u8 = 1;
const KEY_HELD: u8 = 2;
const MONO: u8 = 1;
const LEGATO: u8 = 2;
/// voice-budget.h:121, 122, 143, 144: CLAP_INVALID_ID, the contexts and listed voices a report holds, a listed voice's flag.
const SELECTED: u32 = u32::MAX;
const MAX_CONTEXTS: usize = 16;
const LEAST: usize = 16;
const STRUCK: u8 = 1;

/// A voice as the order sees it (voice-budget-plugin.hpp's Candidate).
#[derive(Clone, Default)]
struct Candidate {
    context: u32,
    selected: bool,
    held: bool,
    ending: bool,
    mono: bool,
    loudness: f64,
    age: u64,
    pedaled: bool,
    age_ms: f64,
    weight: f32,
}

impl Candidate {
    fn struck(&self) -> bool {
        self.age_ms >= 0.0 && self.age_ms < STRUCK_MS
    }
    fn tier(&self) -> u8 {
        if !self.struck() && level_db(self.loudness) < INAUDIBLE_DB as f32 {
            return RELEASED;
        }
        if self.held {
            KEY_HELD
        } else if self.pedaled {
            PEDALED
        } else {
            RELEASED
        }
    }
    /// Its level less its age's share: the larger, the more it is heard.
    fn audibility(&self) -> f64 {
        f64::from(level_db(self.loudness))
            - if self.age_ms > 0.0 { (self.age_ms / 1000.0 * AGED_DB_PER_SECOND).min(AGED_SECONDS_MOST * AGED_DB_PER_SECOND) } else { 0.0 }
    }
}

/// voice-budget-plugin.hpp's levelDb.
fn level_db(gain: f64) -> f32 {
    if gain > 1e-6 {
        (20.0 * gain.log10()).clamp(-120.0, 24.0) as f32
    } else {
        -120.0
    }
}
struct HeldCount {
    held: [(u32, u32); 64],
    contexts: usize,
}

impl HeldCount {
    fn new(candidates: &[Option<Candidate>]) -> HeldCount {
        let mut h = HeldCount { held: [(0, 0); 64], contexts: 0 };
        for c in candidates.iter().flatten() {
            if c.held && !c.ending {
                *h.of(c.context) += 1;
            }
        }
        h
    }
    fn of(&mut self, context: u32) -> &mut u32 {
        for i in 0..self.contexts {
            if self.held[i].0 == context {
                return &mut self.held[i].1;
            }
        }
        if self.contexts == self.held.len() {
            return &mut self.held[self.held.len() - 1].1;
        }
        self.held[self.contexts].0 = context;
        self.contexts += 1;
        &mut self.held[self.contexts - 1].1
    }
}

/// Rule 1: a voice the order never gives up for a new voice in `incoming` (or none) (voice-budget-plugin.hpp's kept).
fn kept(c: &Candidate, limits: &Limits, held: &mut HeldCount, incoming: u32) -> bool {
    let settings = limits.of(c.context, c.selected);
    if c.held && (c.mono || settings.flags & (MONO | LEGATO) != 0) {
        return true;
    }
    c.held && c.context != incoming && *held.of(c.context) <= settings.reserve
}

/// A kept voice with its key worked out (voice-budget-plugin.hpp's Ranked).
#[derive(Clone, Default)]
struct Ranked {
    c: Candidate,
    tier: u8,
    struck: bool,
    db: f32,
    audibility: f64,
}

impl Ranked {
    fn before(&self, b: &Ranked) -> bool {
        if self.tier != b.tier {
            return self.tier < b.tier;
        }
        if self.struck != b.struck {
            return b.struck;
        }
        if self.audibility != b.audibility {
            self.audibility < b.audibility
        } else {
            self.c.age < b.c.age
        }
    }
}

/// One context's list (voice-budget-plugin.hpp's List).
struct List {
    out: Listed,
    least: [Ranked; LEAST],
}

impl List {
    fn empty() -> List {
        List { out: Listed { context: 0, voices: 0, count: 0, weight: 0.0, least: [LEAST_EMPTY; LEAST] }, least: std::array::from_fn(|_| Ranked::default()) }
    }
}

const LEAST_EMPTY: Least = Least { tier: 0, flags: 0, age_ms: 0, level_db: 0.0, weight: 0.0 };

/// draft 2's importance report (voice-budget-plugin.hpp's Importance): each context's least important voices in
/// victim()'s order with no voice incoming, so a context lowered by n gives up the n it listed first.
struct Importance {
    lists: [List; MAX_CONTEXTS],
    count: usize,
    truncated: bool,
}

impl Importance {
    fn new() -> Importance {
        Importance { lists: std::array::from_fn(|_| List::empty()), count: 0, truncated: false }
    }
    fn find(&mut self, context: u32) -> Option<&mut List> {
        for i in 0..self.count {
            if self.lists[i].out.context == context {
                return Some(&mut self.lists[i]);
            }
        }
        if self.count == MAX_CONTEXTS {
            return None;
        }
        self.lists[self.count].out = Listed { context, ..List::empty().out };
        self.count += 1;
        Some(&mut self.lists[self.count - 1])
    }
    fn rank(c: &Candidate) -> Ranked {
        Ranked { c: c.clone(), tier: c.tier(), struck: c.struck(), db: level_db(c.loudness), audibility: c.audibility() }
    }
    fn insert(l: &mut List, r: Ranked) {
        let n = l.out.count as usize;
        if n == LEAST && !r.before(&l.least[n - 1]) {
            return;
        }
        let mut at = if n < LEAST { n } else { n - 1 };
        while at > 0 && r.before(&l.least[at - 1]) {
            l.least[at] = l.least[at - 1].clone();
            at -= 1;
        }
        l.least[at] = r;
        if n < LEAST {
            l.out.count = (n + 1) as u16;
        }
    }
    /// Build the report after a block (voice-budget-plugin.hpp's list).
    fn list(&mut self, candidates: &[Option<Candidate>], limits: &Limits) {
        self.count = 0;
        self.truncated = false;
        let mut held = HeldCount::new(candidates);
        for c in candidates.iter() {
            let Some(c) = c else { continue };
            if c.ending {
                continue;
            }
            let Some(l) = self.find(c.context) else {
                self.truncated = true;
                continue;
            };
            l.out.voices += 1;
            l.out.weight += if c.weight > 0.0 { c.weight } else { 1.0 };
            if kept(c, limits, &mut held, SELECTED) {
                continue;
            }
            Self::insert(l, Self::rank(c));
        }
        // Past its reserve a context lists only the held voices beyond it: the least important of them.
        for k in 0..self.count {
            let settings = limits.of(self.lists[k].out.context, self.lists[k].least[0].c.selected);
            let spare = held.of(self.lists[k].out.context).saturating_sub(settings.reserve);
            let mut n = 0;
            let mut held_listed = 0;
            for i in 0..self.lists[k].out.count as usize {
                let r = self.lists[k].least[i].clone();
                let held = r.c.held;
                if !held || held_listed < spare {
                    self.lists[k].least[n] = r;
                    n += 1;
                }
                if held {
                    held_listed += 1;
                }
            }
            self.lists[k].out.count = n as u16;
            for i in 0..n {
                let r = self.lists[k].least[i].clone();
                self.lists[k].out.least[i] = Least {
                    tier: r.tier,
                    flags: u8::from(r.struck) * STRUCK,
                    age_ms: if r.c.age_ms >= 0.0 { r.c.age_ms.min(65535.0) as u16 } else { 0 },
                    level_db: r.db,
                    weight: if r.c.weight > 0.0 { r.c.weight } else { 1.0 },
                };
            }
        }
    }
    /// Write the report out (voice-budget-plugin.hpp's write).
    fn write(&mut self, out: &mut [Listed], capacity: usize) -> u32 {
        let n = self.count.min(capacity);
        for (o, l) in out.iter_mut().zip(&self.lists[..n]) {
            *o = l.out;
        }
        self.truncated |= n < self.count;
        n as u32
    }
}

/// The times of one run, and the work it did (core_bench.cpp's Times and its --work counters).
#[derive(Default)]
struct Times {
    begin: f64,
    route: f64,
    finish: f64,
    end: f64,
    worker: f64,
    blocks: u32,
    sounding: u64,
    routed: u64,
    ended: u64,
    lists: u64,
    /// The voice limits the core gave and the voices the pianos reported, summed: what the budget saw and decided.
    limits: u64,
    voices: u64,
}

fn us(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

/// `held` pedaled notes spread over the pianos; `reports`: the pianos and the lead list their voices; `admit`: a key
/// struck into each piano every measured block (core_bench.cpp's run).
fn run(held: u32, reports: bool, admit: bool, measured: u32) -> Times {
    let act: Vec<Activity> = (0..PARTS).map(|_| activity()).collect();
    let routes: Vec<NoteRoute> = (0..PARTS).map(|_| NoteRoute::new(1, 1, 256)).collect();
    let zones: Vec<Zones> = (0..PARTS).map(|p| Zones::every_note(p as u32 + 1)).collect();
    let mut steps = Vec::new();
    for p in 0..PARTS {
        let source = Source { route: Route(NonNull::from(&routes[p])), zones: zones[p], peers: Vec::new(), channel: -1, draining: false, from: -1 };
        steps.push(Step::new(Some(Shared(NonNull::from(&act[p]))), vec![source], Vec::new(), p, false, false, Vec::new()));
    }
    let mut notes = Notes::new(steps, PARTS);
    let timing = Timing { budget: -1.0, period: 2666.67, deadline: 2266.67, allowance: 2000.0, cores: 3.0, quiet_after: 96000, low_slack: 0.0 };
    let mut merged = vec![Event::default(); MAX_PROCESS_EVENTS];
    let mut id = 0u32;
    let mut t = Times::default();
    let warm = held / PIANOS as u32 + 40;
    let blocks = warm + measured;
    let mut inst: Vec<Instance> = (0..PARTS).map(|_| Instance::new()).collect();
    let context = Context { context: SELECTED, limit: 0, reserve: 0, priority: 5, flags: 0 };
    for b in 0..blocks {
        let timed = b >= warm;
        let at = Instant::now();
        notes.begin(timing);
        if timed {
            t.begin += us(at.elapsed());
        }
        for s in 0..PARTS {
            let mut input: Vec<Event> = Vec::new();
            let note = |input: &mut Vec<Event>, on: bool, key: i16| input.push(Event::note(on, key, 0.8, 0, 0, 0));
            if s < PIANOS {
                if b == 0 {
                    input.push(Event::midi(0xb0, 64, 127, 0));
                }
                let mine = held / PIANOS as u32 + u32::from(s < (held % PIANOS as u32) as usize);
                if b >= 1 && b <= mine {
                    note(&mut input, true, 24 + b as i16);
                    note(&mut input, false, 24 + b as i16);
                }
                if admit && timed && mine != 0 {
                    let k = 25 + (b % mine) as i16;
                    note(&mut input, true, k);
                    note(&mut input, false, k);
                }
            }
            let mut keys: Vec<Key> = input
                .iter()
                .enumerate()
                .map(|(i, e)| Key { time: 0, order: i as u32, event: Shared(NonNull::from(e)), source: 0, tag: 0xff, after_notes: false })
                .collect();
            let mut overflow = false;
            let at = Instant::now();
            let (n, lost) = notes.route(&mut Routes(()), s, &mut keys, FRAMES, &mut id, &mut merged, None, overflow, 0, 0);
            overflow = lost;
            let _ = overflow;
            let limit = notes.voice_limit(&Routes(()), s, inst[s].sounding(), &mut []);
            if timed {
                t.route += us(at.elapsed());
            }
            act[s].voice_limit.store(limit, std::sync::atomic::Ordering::Relaxed);
            let x = &mut inst[s];
            x.limits.set(limit, &[context], 1);
            x.ends.clear();
            for e in &merged[..n] {
                x.play(e, b);
            }
            let sounding = x.sounding(); // after the block's notes, as the C++ bench's finish read it
            let took = 100.0 + 10.0 * sounding as f32;
            // The worker's side: its report, built after its block.
            let at = Instant::now();
            let Instance { voices, limits, importance, ends, .. } = &mut *x;
            let mut cs: Vec<Option<Candidate>> = vec![None; voices.len()];
            for i in 0..voices.len() {
                if voices[i].on {
                    cs[i] = Some(Instance::candidate(&voices[i], b));
                }
            }
            importance.list(&cs, limits);
            let mut lists = [List::empty().out; MAX_CONTEXTS];
            let listed = if reports { importance.write(&mut lists, MAX_CONTEXTS) } else { 0 };
            if timed {
                t.worker += us(at.elapsed());
                t.routed += n as u64;
                t.ended += ends.len() as u64;
                t.lists += u64::from(listed);
            }
            let f = Rendered {
                took,
                processed: true,
                reset: false,
                missed: false,
                own_voices: reports,
                honors_volume: true,
                importance: if reports { &lists[..listed as usize] } else { &[] },
                voices: if reports { sounding } else { 0 },
                voice_cost: 0.0,
                notes: &[],
                sent: &ends[..],
                contexts: &[],
                cpu: 0.0,
                wait: 0.0,
            };
            if timed {
                t.limits += u64::from(limit);
                t.voices += u64::from(f.voices);
            }
            let at = Instant::now();
            notes.finish(&mut Routes(()), s, &f);
            if timed {
                t.finish += us(at.elapsed());
                t.sounding += u64::from(Instance::sounding(x));
            }
        }
        let at = Instant::now();
        notes.end(&mut Routes(()), 2000.0);
        if timed {
            t.end += us(at.elapsed());
            t.blocks += 1;
        }
    }
    t
}

/// A run's deterministic work, as core_bench.cpp --work printed it.
fn work_line(held: u32, reports: bool, admit: bool, t: &Times) -> String {
    format!(
        "work held={} reports={} admit={} blocks={} routed={} ended={} sounding={} lists={} limits={} voices={}",
        held,
        if reports { "draft 2" } else { "none" },
        if admit { "yes" } else { "no" },
        t.blocks,
        t.routed,
        t.ended,
        t.sounding,
        t.lists,
        t.limits,
        t.voices
    )
}

/// The bench's main (core_bench.cpp's main).
pub fn run_main() {
    let mut check = false;
    let mut work = false;
    let mut measured = 20000u32;
    for a in std::env::args().skip(1) {
        if a == "--check" {
            check = true;
        } else if a == "--work" {
            work = true;
        } else {
            measured = a.parse::<i64>().unwrap_or(0).max(1) as u32;
        }
    }
    if check {
        measured = 200;
    }
    if work {
        measured = 3;
    }
    if !work {
        println!(
            "{:<6} {:<9} {:<6} {:>8} {:>8} {:>8} {:>8} {:>8} | {:>8} {:>9}",
            "held", "reports", "admit", "begin", "route", "finish", "end", "core", "worker", "sounding"
        );
    }
    let mut failures = 0;
    for &admit in &[false, true] {
        for &reports in &[false, true] {
            for &held in &[0u32, 30, 120, 240] {
                let mut best = Times::default();
                let mut best_core = 1e30;
                for _ in 0..if check || work { 1 } else { 5 } {
                    // the fastest of five: the machine's noise only adds
                    let t = run(held, reports, admit, measured);
                    let core = (t.begin + t.route + t.finish + t.end) / f64::from(t.blocks);
                    if core < best_core {
                        best_core = core;
                        best = t;
                    }
                }
                let n = f64::from(best.blocks);
                if work {
                    println!("{}", work_line(held, reports, admit, &best));
                } else {
                    println!(
                        "{:<6} {:<9} {:<6} {:8.3} {:8.3} {:8.3} {:8.3} {:8.3} | {:8.3} {:9.1}",
                        held,
                        if reports { "draft 2" } else { "none" },
                        if admit { "yes" } else { "no" },
                        best.begin / n,
                        best.route / n,
                        best.finish / n,
                        best.end / n,
                        best_core,
                        best.worker / n,
                        best.sounding as f64 / n
                    );
                }
                // Nothing given up: every note the pianos hold still sounds.
                if !admit && best.sounding as f64 / n < f64::from(held) {
                    println!("FAIL: {} held, {:.1} sounding", held, best.sounding as f64 / n);
                    failures += 1;
                }
            }
        }
    }
    println!("us per block (all 8 parts); worker: building the pianos' reports, not the engine thread's");
    if failures != 0 {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The work the C++ bench did for every scenario, recorded in bench_cpp_work.txt from tools/engine-bench/core_bench.cpp
    // --work at 2f5f872d (the file stage 11 removed) with the limits and voices sums added: the same blocks, notes routed and
    // ended, voices sounding, importance lists, voice limits given and voices reported.
    #[test]
    fn work_matches_the_cpp_bench() {
        let mut lines = Vec::new();
        for &admit in &[false, true] {
            for &reports in &[false, true] {
                for &held in &[0u32, 30, 120, 240] {
                    lines.push(work_line(held, reports, admit, &run(held, reports, admit, 3)));
                }
            }
        }
        // A Windows checkout has CRLF line ends.
        assert_eq!(lines.join("\n") + "\n", include_str!("bench_cpp_work.txt").replace("\r\n", "\n"));
    }
}
