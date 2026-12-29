//! A plan's block (bindings.rs's oscairn_run_block; Graph::process and beginBlock): the steps wave by
//! wave, each step's events merged and routed through the notes, its plugin called (through
//! oscairn_plugins), what it sent passed on as parameter-target lanes, MIDI taps and to the listener,
//! the parts' harmonies. Events stay the plugins' 64-byte CLAP events from end to end: what a plugin
//! sent is read where it lies, keys point at events, the merged block is what the plugin is handed.

use crate::audio::Audio;
use crate::bindings::{
    oscairn_lane_route as LaneRoute, oscairn_midi as Midi, oscairn_param as Param, oscairn_voice_budget_context_t as VoiceContext,
};
use crate::budget::{Activity, F32};
use crate::event::*;
use crate::graph::ControlCurve;
use crate::notes::{Key, Notes, Rendered, Timing};
use crate::route::{self, control_event, Pedals, Zones, AT_REST, RESET, UNTAGGED};
use crate::{oscairn_plugins as Plugins, Channels, Mut, Route, Routes, Shared};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const MAX_BLOCK_EVENTS: usize = 512; // Host::maxBlockEvents
const MAX_PROCESS_EVENTS: usize = 2 * MAX_BLOCK_EVENTS + 1 + 32; // Host::maxProcessEvents
const MAX_MIDI_OUT: u32 = 1024; // Graph::maxMidiOut
/// How late a lane's events reach a plugin that lane's own follows, in samples (RFC 0002, issue 890): the longest block a
/// device or a DAW gives a graph, so an event always lands in a later block, at the same sample whatever the blocks' size.
pub const LANE_DELAY: u32 = 512;
const MAX_DELAYED: usize = 2 * MAX_BLOCK_EVENTS; // a target's events waiting: two full blocks'
const PARAM_TARGET_SPACE: u16 = 1000; // Host::paramTargetSpace; OSCAIRN_EVENT_PARAM_TARGET is 0
const HARMONY_SPACE: u16 = 1002; // Host::harmonySpace; OSCAIRN_EVENT_HARMONY is 0
const MAX_CONTEXTS: usize = 16; // OSCAIRN_VOICE_BUDGET_MAX_CONTEXTS
const SELECTED: u32 = u32::MAX; // OSCAIRN_VOICE_BUDGET_SELECTED

/// oscairn_harmony_t (oscairn-clap/harmony.h).
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Harmony {
    key_root: u8,
    chord_root: u8,
    chord_type: u8,
    chord_bass: u8,
    scale: u16,
    reserved: u16,
    held: [u64; 2],
}
const NO_LIMITS: VoiceContext = VoiceContext { context: 0, limit: 0, reserve: 0, priority: 0, flags: 0 };
const NO_MIDI: Midi = Midi { time: 0, ports: 0, size: 0, bytes: [0; 3] };

/// One block (oscairn_run_block), its arrays as slices.
pub struct Block<'a> {
    pub inputs: Channels<'a>,
    pub outputs: Channels<'a>,
    pub frames: u32,
    pub fade: u32,
    pub events: &'a [Event],
    pub tags: Option<&'a [u8]>,
    /// Each input event's node (0: every connection from the input hears it).
    pub targets: Option<&'a [u32]>,
    pub params: &'a [Param],
    pub beat: &'a Event,
    pub panic_input: bool,
    pub panic_notes: bool,
    pub listening: bool,
    pub parallel: bool,
    pub deadlines: bool,
    pub transport_wake: bool,
    pub timing: Timing,
    pub deadline: i64,
    pub worth: f32,
    pub live_from: &'a [f32],
    pub live_to: &'a [f32],
    pub live_set: &'a [f32],
    pub next_id: &'a mut u32,
    pub drops: &'a AtomicU64,
    pub midi: &'a mut [Midi],
    pub midi_count: &'a mut u32,
    pub gone: u64, // the sources that went away, a bit each
}

pub struct HarmonySource {
    pub route: Route,
    pub zones: Zones,
    pub input: bool,
    pub root: u8,
    pub scale: u16,
    pub last: Mut<Harmony>,
    pub key: u32,       // its part's ID
    pub nodes: Vec<u32>, // its part's nodes
}
struct Part {
    s: HarmonySource,
    events: Vec<Event>,  // this block's, at most 32
    keys: Vec<[u64; 2]>, // the keys held after each input event
}
pub struct Tap {
    pub step: i32,
    pub route: Route,
    pub zones: Zones,
    pub ports: u64,
    pub channel: u8,
    pub key: u32, // its part's ID
}
pub struct Control {
    pub path: Vec<ControlCurve>,
    pub origin: f64,
    pub modulate: bool,
}
pub struct StepIn {
    pub host: usize,
    pub id: u32,
    pub harmony: i32,
    pub routes: Vec<LaneRoute>,
    pub lanes_in: bool,
    pub budgeted: bool,
    pub may_rest: bool,
}

/// A lane's event on its way to a step: how many samples from the next block's start, and where it is from, so that a
/// new plan drops it where the lane no longer reaches that parameter.
struct Delayed {
    event: Event,
    source: usize, // the lane's host
    lane: u32,
}

pub struct Step {
    host: usize,
    id: u32,
    harmony: i32,
    budgeted: bool,
    may_rest: bool, // the rest policy lets its plugin rest at all (the plan's, once): else no rest check
    routes: Vec<LaneRoute>,
    releases: Vec<Event>, // at most MAX_BLOCK_EVENTS
    release_overflow: bool,
    lanes: Vec<(Event, i16)>, // lane events for it this block, each with the note connection it addresses
    lanes_in: bool,
    delayed: Vec<Delayed>, // lane events for later blocks, their times from this one's start
    contexts_in: Vec<Event>, // its contexts' parameters this block, on their channels
    merged: Vec<Event>,
    merged_count: usize,
    heard: Vec<i16>,           // a shared engine's: each merged event's channel as it came
    pub processed: AtomicBool, // written on the audio helpers too
    pub cost: F32,             // the microseconds its last rendering took here, or its worker's round trip
    started: bool,
    in_flight: bool, // started and not yet finished: a block that ends in a panic finishes it (abandon)
    handed: i64,
    missed: u64,
    voice_limits: [VoiceContext; MAX_CONTEXTS],
    voice_limit: u32,
    voice_contexts: usize,
}
impl Step {
    pub fn merged(&self) -> &[Event] {
        &self.merged[..self.merged_count]
    }
}

pub struct Run {
    pub notes: NonNull<Notes>,
    pub audio: NonNull<Audio>,
    pub steps: Vec<Step>,
    parts: Vec<Part>,
    taps: Vec<Tap>,
    ids: [u32; MAX_CONTEXTS], // scratch: a step's contexts' sound IDs, which its importance report names (finish)
    controls: Vec<Control>,
    waves: Vec<u32>,
    pub local: Vec<u32>,
    after: Vec<f32>,
    keys: Vec<Key>,
    failed: bool, // the last block ended in a panic: the taps let go of what they hold (abandon)
    pub note_shift: i16,
    pub unshifted: u64, // sources Octave/Transpose leaves alone, a bit each
    held: Positions,     // where each source left its controls: a connection new to the plan starts there
    returned: Positions, // this block's: those of sources gone, where they are now
}

/// Controls' last messages (route::control), each with its source, the one moved last at the end.
struct Positions {
    events: Vec<Event>, // at most MAX_POSITIONS
    sources: Vec<u8>,
}
/// Past it the control longest untouched is forgotten: six controls on every channel, of one device.
const MAX_POSITIONS: usize = 6 * 16;
impl Positions {
    fn new() -> Positions {
        Positions { events: Vec::with_capacity(MAX_POSITIONS), sources: Vec::with_capacity(MAX_POSITIONS) }
    }
    fn copy(&mut self, from: &Positions) {
        self.events.clear();
        self.events.extend_from_slice(&from.events);
        self.sources.clear();
        self.sources.extend_from_slice(&from.sources);
    }
    fn remove(&mut self, i: usize) -> Event {
        self.sources.remove(i);
        self.events.remove(i)
    }
    fn take(&mut self, e: &Event, source: u8) {
        let Some((port, channel, moved)) = route::control(e) else { return };
        let mut i = 0;
        while i < self.events.len() {
            let same = route::control(&self.events[i]).is_some_and(|(p, c, was)| {
                let over = match (moved, was) {
                    (Some((f, _)), Some((w, _))) => f == w,
                    (None, Some((w, _))) => RESET[w],
                    (moved, None) => moved.is_none(),
                };
                (p, c) == (port, channel) && self.sources[i] == source && over
            });
            if same {
                self.remove(i);
            } else {
                i += 1;
            }
        }
        if self.events.len() == MAX_POSITIONS {
            self.remove(0);
        }
        let (_, d) = e.midi_bytes();
        self.events.push(Event::midi(d[0], d[1], d[2], port as u16)); // at time 0
        self.sources.push(source);
    }
    /// The controls of `sources` (a bit each) forgotten; `now`: where each is without them, another's position or its rest.
    fn forget(&mut self, sources: u64, now: &mut Positions) {
        let mut i = 0;
        while i < self.events.len() {
            if self.sources[i] >= 64 || sources >> self.sources[i] & 1 == 0 {
                i += 1;
                continue;
            }
            if let Some((port, channel, Some((f, _)))) = route::control(&self.remove(i)) {
                now.events.push(control_event(port, channel, f, AT_REST[f]));
                now.sources.push(UNTAGGED);
            }
        }
        for e in &mut now.events {
            let Some((port, channel, Some((f, _)))) = route::control(e) else { continue };
            let other = |x: &&Event| route::control(x).is_some_and(|(p, c, was)| (p, c) == (port, channel) && was.is_some_and(|(w, _)| w == f));
            if let Some(x) = self.events.iter().rev().find(other) {
                *e = *x;
            }
        }
    }
    fn iter(&self) -> impl Iterator<Item = (&Event, u8)> {
        self.events.iter().zip(self.sources.iter().copied())
    }
}

/// The harmony the held keys read as (oscairn::recognizeChord): the bass's reading first, else the
/// first shape in the table's order on any root.
fn recognize(h: &mut Harmony) {
    const SHAPES: [(&[u8], u8); 22] = [
        (&[0, 4, 7], 1),
        (&[0, 3, 7], 2),
        (&[0, 3, 6], 3),
        (&[0, 4, 8], 4),
        (&[0, 2, 7], 5),
        (&[0, 5, 7], 6),
        (&[0, 7], 7),
        (&[0, 4, 7, 9], 8),
        (&[0, 3, 7, 9], 9),
        (&[0, 4, 7, 10], 10),
        (&[0, 4, 7, 11], 11),
        (&[0, 3, 7, 10], 12),
        (&[0, 3, 7, 11], 13),
        (&[0, 3, 6, 10], 14),
        (&[0, 3, 6, 9], 15),
        (&[0, 4, 8, 10], 16),
        (&[0, 5, 7, 10], 17),
        (&[0, 2, 4, 7], 18),
        (&[0, 2, 3, 7], 19),
        (&[0, 2, 4, 7, 10], 20),
        (&[0, 2, 4, 7, 11], 21),
        (&[0, 2, 3, 7, 10], 22),
    ];
    let mask = |s: &[u8]| s.iter().fold(0u16, |m, &i| m | 1 << i);
    (h.chord_root, h.chord_type, h.chord_bass) = (0, 0, 0);
    let (mut pitches, mut lowest) = (0u16, None);
    for k in (0..128).filter(|k| h.held[k / 64] >> (k % 64) & 1 != 0) {
        pitches |= 1 << (k % 12);
        lowest.get_or_insert(k);
    }
    let Some(lowest) = lowest else { return };
    h.chord_bass = (lowest % 12) as u8;
    let above = |root: u16| ((pitches >> root) | (pitches << (12 - root))) & 0xfff;
    if let Some(&(_, t)) = SHAPES.iter().find(|s| mask(s.0) == above(u16::from(h.chord_bass))) {
        (h.chord_root, h.chord_type) = (h.chord_bass, t);
        return;
    }
    for &(s, t) in &SHAPES {
        if let Some(root) = (0..12).find(|&r| pitches >> r & 1 != 0 && above(r) == mask(s)) {
            (h.chord_root, h.chord_type) = (root as u8, t);
            return;
        }
    }
}

/// Step `s`'s Activity, or its contexts' where it has them (as `stranded` in Run::adopt reads them).
fn activities(n: &Notes, s: usize) -> impl Iterator<Item = Shared<Activity>> + '_ {
    let step = &n.steps[s];
    step.activity.filter(|_| step.contexts.is_empty()).into_iter().chain(step.contexts.iter().map(|c| c.activity))
}

/// A routed event as a MIDI 1.0 channel message on `channel` (1..16; 0: its own): notes, pressure,
/// and MIDI events' own bytes (graph.cpp's toMidi).
fn to_midi(e: &Event, channel: u8) -> Option<Midi> {
    if e.space() != CORE_SPACE {
        return None;
    }
    let on = |own: i32| if channel != 0 { channel - 1 } else { own.clamp(0, 15) as u8 };
    let seven = |v: f64| (v.clamp(0.0, 1.0) * 127.0).round() as u8;
    let m = |bytes: [u8; 3], size| Some(Midi { size, bytes, ..NO_MIDI });
    match e.kind() {
        NOTE_ON | NOTE_OFF | NOTE_CHOKE if e.size() == NOTE_SIZE => {
            let (_, _, ch, key) = e.address(NOTE_ID);
            let (down, v) = (e.kind() == NOTE_ON, seven(e.f64_at(NOTE_VELOCITY)));
            if !(0..=127).contains(&key) {
                return None;
            }
            m([(if down { 0x90 } else { 0x80 }) | on(ch.into()), key as u8, if down { v.max(1) } else { v }], 3)
        }
        NOTE_EXPRESSION if e.size() == NOTE_SIZE => {
            let (_, _, ch, key) = e.address(EXPR_NOTE);
            if e.i32_at(EXPR_ID) != 6 || key > 127 {
                return None; // CLAP_NOTE_EXPRESSION_PRESSURE only
            }
            let v = seven(e.f64_at(EXPR_VALUE));
            if key < 0 {
                m([0xd0 | on(ch.into()), v, 0], 2)
            } else {
                m([0xa0 | on(ch.into()), key as u8, v], 3)
            }
        }
        MIDI if e.size() == MIDI_SIZE => {
            let (_, d) = e.midi_bytes();
            let kind = d[0] & 0xf0;
            if !(0x80..0xf0).contains(&kind) || d[1] > 127 || d[2] > 127 {
                return None;
            }
            m([kind | on((d[0] & 15).into()), d[1], d[2]], if kind == 0xc0 || kind == 0xd0 { 2 } else { 3 })
        }
        _ => None,
    }
}

/// `m` into the graph's MIDI out, or counted as dropped when it is full.
fn midi_out(midi: &mut [Midi], count: &mut u32, drops: &AtomicU64, m: Midi) {
    if *count == MAX_MIDI_OUT {
        drops.fetch_add(1, Relaxed);
    } else {
        midi[*count as usize] = m;
        *count += 1;
    }
}

impl Run {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        notes: NonNull<Notes>,
        audio: NonNull<Audio>,
        steps: Vec<StepIn>,
        waves: &[u32],
        parts: Vec<HarmonySource>,
        taps: Vec<Tap>,
        controls: Vec<Control>,
        contexts: impl Fn(usize) -> usize,
    ) -> Run {
        let mut late = vec![false; steps.len()];
        for r in steps.iter().flat_map(|s| &s.routes).filter(|r| r.delayed) {
            late[r.target as usize] = true;
        }
        let steps: Vec<Step> = steps
            .into_iter()
            .enumerate()
            .map(|(i, s)| Step {
                host: s.host,
                id: s.id,
                harmony: s.harmony,
                budgeted: s.budgeted,
                may_rest: s.may_rest,
                routes: s.routes,
                releases: Vec::with_capacity(MAX_BLOCK_EVENTS),
                release_overflow: false,
                lanes: Vec::with_capacity(if s.lanes_in { MAX_BLOCK_EVENTS } else { 0 }),
                lanes_in: s.lanes_in,
                delayed: Vec::with_capacity(if late[i] { MAX_DELAYED } else { 0 }),
                contexts_in: Vec::with_capacity(if contexts(i) > 0 { MAX_BLOCK_EVENTS } else { 0 }),
                merged: vec![Event::default(); MAX_PROCESS_EVENTS],
                merged_count: 0,
                heard: vec![0; if contexts(i) > 0 { MAX_PROCESS_EVENTS } else { 0 }],
                processed: AtomicBool::new(false),
                cost: F32::default(),
                started: false,
                in_flight: false,
                handed: 0,
                missed: 0,
                voice_limits: [NO_LIMITS; MAX_CONTEXTS],
                voice_limit: 0,
                voice_contexts: 0,
            })
            .collect();
        let parts = parts.into_iter().map(|s| Part { s, events: Vec::with_capacity(32), keys: vec![[0; 2]; MAX_BLOCK_EVENTS] }).collect();
        let n = steps.len();
        Run {
            notes,
            audio,
            steps,
            parts,
            taps,
            ids: [0; MAX_CONTEXTS],
            controls,
            waves: waves.to_vec(),
            local: vec![0; n],
            after: vec![0.0; waves.len()],
            keys: Vec::with_capacity(MAX_PROCESS_EVENTS),
            note_shift: 0,
            unshifted: 0,
            failed: false,
            held: Positions::new(),
            returned: Positions::new(),
        }
    }

    /// `self` replaces `was` (Graph::beginBlock): connections leaving the plan retired into the steps'
    /// releases, plugins leaving it holding notes stranded and those coming back choked, taps gone let go.
    #[allow(clippy::too_many_arguments)]
    pub fn adopt(&mut self, was: &mut Run, rs: &mut Routes, notes: &Notes, old: &Notes, midi: &mut [Midi], count: &mut u32, drops: &AtomicU64) {
        self.held.copy(&was.held);
        let push = |releases: &mut Vec<Event>, e: &Event, channel: i16| {
            releases.len() < MAX_BLOCK_EVENTS && {
                releases.push(e.on_channel(channel));
                true
            }
        };
        for (o, ostep) in was.steps.iter().enumerate() {
            for (s, step) in self.steps.iter_mut().enumerate().filter(|(_, s)| s.host == ostep.host) {
                let staying = &notes.steps[s].sources;
                let holding = staying.iter().map(|r| (r.route, r.channel));
                for gone in old.steps[o].sources.iter().filter(|x| !staying.iter().any(|y| y.route == x.route)) {
                    // Its pedals go to what the routes staying hold.
                    let on = |own: usize, channel: i16| if channel < 0 { own } else { channel as usize & 15 };
                    let mut remaining: Pedals = [[[0; 16]; 16]; 3];
                    for r in staying {
                        for (to, from) in remaining.as_flattened_mut().iter_mut().zip(rs[r.route].pedals.as_flattened()) {
                            for (c, to) in to.iter_mut().enumerate() {
                                *to = (0..16).filter(|&own| on(own, r.channel) == on(c, gone.channel)).fold(*to, |m, own| m.max(from[own]));
                            }
                        }
                    }
                    let releases = &mut step.releases;
                    let ok = rs[gone.route].retire(&remaining, &mut |e| push(releases, e, gone.channel));
                    // And the bend and the wheels: this plugin may stay, and nothing else would put them back.
                    let ok = route::settle(rs, gone.route, gone.channel, holding.clone(), &mut |e| push(releases, e, gone.channel)) && ok;
                    step.release_overflow |= !ok;
                }
                // A connection kept for its notes that hears other devices, channels or controllers now starts over.
                for kept in staying.iter().filter(|x| x.from < 0) {
                    if old.steps[o].sources.iter().any(|x| x.route == kept.route && !x.zones.receives_as(&kept.zones)) {
                        let releases = &mut step.releases;
                        step.release_overflow |= !route::settle(rs, kept.route, kept.channel, holding.clone(), &mut |e| push(releases, e, kept.channel));
                        rs[kept.route].opened = false;
                    }
                }
            }
        }
        // Delayed lane events go on to the same plugin while the same lane still reaches the parameter, late and the same way.
        for ostep in &mut was.steps {
            let Some(t) = self.steps.iter().position(|s| s.host == ostep.host) else { continue };
            for d in ostep.delayed.drain(..) {
                let (absolute, channel) = (d.event.kind() == PARAM_VALUE, d.event.address(PARAM_NOTE).2);
                let same = |r: &LaneRoute| {
                    let way = usize::try_from(r.control).map_or(true, |c| self.controls[c].modulate != absolute);
                    r.delayed && r.lane == d.lane && r.target as usize == t && r.param == d.event.u32_at(16) && (r.channel < 0 || r.channel == channel) && way
                };
                if self.steps.iter().any(|s| s.host == d.source && s.routes.iter().any(same)) {
                    self.steps[t].delayed.push(d); // as many as it held at most
                }
            }
        }
        // A plugin the new plan no longer runs is sent no releases for the notes it holds: its voices
        // stop where they are. One an undo brings back chokes them first, in its first block.
        let stranded = |n: &Notes, s: usize, set: bool| match n.steps[s].contexts.is_empty() {
            true => n.steps[s].activity.is_some_and(|a| a.stranded.swap(set, Relaxed)),
            false => n.steps[s].contexts.iter().fold(false, |was, c| c.activity.stranded.swap(set, Relaxed) | was),
        };
        // One it left with a control away from its rest has it put back then too.
        let bent = |n: &Notes, s: usize, controls: u32| {
            let swap = |a: &Activity| a.bent.swap(controls, Relaxed);
            match n.steps[s].contexts.is_empty() {
                true => n.steps[s].activity.as_ref().map_or(0, |a| swap(a)),
                false => n.steps[s].contexts.iter().fold(0, |m, c| m | swap(&c.activity)),
            }
        };
        for (o, ostep) in was.steps.iter().enumerate() {
            if self.steps.iter().any(|s| s.host == ostep.host) {
                continue;
            }
            if old.steps[o].sources.iter().any(|x| rs[x.route].live() != 0) {
                stranded(old, o, true);
                for x in &old.steps[o].sources {
                    let r = &rs[x.route];
                    for i in r.used.iter() {
                        let n = r.slot(i);
                        let c = if x.channel < 0 { n.channel } else { x.channel };
                        if (0..16).contains(&c) && (0..128).contains(&n.key) && n.out < 32 {
                            let k = c as usize * 128 + n.key as usize;
                            for a in activities(old, o) {
                                a.stranded_ports.fetch_or(1 << n.out, Relaxed);
                                a.stranded_keys[k / 64].fetch_or(1 << (k % 64), Relaxed);
                            }
                        }
                    }
                }
            }
            let controls = old.steps[o].sources.iter().fold(0, |m, x| m | route::bent(rs, x.route, x.channel));
            if controls != 0 {
                bent(old, o, controls);
            }
        }
        for (s, step) in self.steps.iter_mut().enumerate() {
            let (mut ports, mut keys) = (0, [0u64; 32]);
            for a in activities(notes, s) {
                ports |= a.stranded_ports.swap(0, Relaxed);
                for (k, w) in keys.iter_mut().zip(&a.stranded_keys) {
                    *k |= w.swap(0, Relaxed);
                }
            }
            if stranded(notes, s, false) {
                if step.releases.len() == MAX_BLOCK_EVENTS {
                    step.release_overflow = true;
                    continue;
                }
                let mut choke = Event::note(false, -1, 0.0, 0, -1, -1);
                choke.set_kind(NOTE_CHOKE);
                step.releases.push(choke);
                // And a note-off for each key it left holding, on each port it held any on: a plugin may ignore the wildcard.
                for p in (0..32).filter(|p| ports >> p & 1 != 0) {
                    for k in (0..16 * 128).filter(|&k| keys[k / 64] >> (k % 64) & 1 != 0) {
                        let off = Event::note(false, (k % 128) as i16, 0.0, 0, (k / 128) as i16, p);
                        step.release_overflow |= !push(&mut step.releases, &off, -1);
                    }
                }
            }
            let controls = bent(notes, s, 0);
            for (c, f) in (0..16).filter(|c| controls >> c & 1 != 0).flat_map(|c| (0..AT_REST.len()).map(move |f| (c, f))).filter(|(_, f)| controls >> (16 + f) & 1 != 0) {
                step.release_overflow |= !push(&mut step.releases, &control_event(0, c, f, AT_REST[f]), -1);
            }
        }
        self.failed |= was.failed;
        // A tap gone: note offs for the notes it holds, its pedals released, its bend and wheels put back. One that hears others
        // now starts over with those.
        for t in &was.taps {
            let kept = self.taps.iter().find(|n| n.route == t.route);
            let mut send = |e: &Event| {
                if let Some(m) = to_midi(e, t.channel) {
                    midi_out(midi, count, drops, Midi { ports: t.ports, ..m });
                }
                true
            };
            if kept.is_none() {
                rs[t.route].let_go(&mut send);
            }
            if kept.is_none_or(|n| n.step < 0 && !n.zones.receives_as(&t.zones)) {
                let holding = self.taps.iter().filter(|n| n.ports & t.ports != 0).map(|n| (n.route, i16::from(n.channel) - 1));
                route::settle(rs, t.route, i16::from(t.channel) - 1, holding, &mut send);
                rs[t.route].opened = false;
            }
        }
    }

    /// The block (Graph::process from the beat on); false where a plugin did not render.
    pub fn block(&mut self, rs: &mut Routes, notes: &mut Notes, audio: &mut Audio, b: &mut Block, p: &Plugins) -> bool {
        let frames = b.frames;
        self.returned.events.clear();
        self.returned.sources.clear();
        if b.gone != 0 {
            self.held.forget(b.gone, &mut self.returned);
        }
        if b.panic_notes {
            // Every plugin is reset, which puts its controls at rest: until one moves again, one new to the plan is to agree.
            self.held.events.clear();
            self.held.sources.clear();
        }
        audio.begin(&b.inputs, &mut b.outputs, frames as usize);
        // A lane's point on a fader moves it over 3 ms, about the fader's own ramp across a 128-frame block, whatever the block.
        audio.lanes.begin(b.live_from, b.live_to, b.live_set, frames, 3 * b.fade);
        // The delayed lane events due in this block, before any step renders; the others wait a block less.
        for step in self.steps.iter_mut().filter(|s| !s.delayed.is_empty()) {
            let Step { delayed, lanes, .. } = step;
            delayed.retain_mut(|d| {
                let at = d.event.time();
                if at >= frames {
                    d.event.set_time(at - frames);
                    return true;
                }
                if !keep_point(lanes, MAX_BLOCK_EVENTS, (d.event, -1), |p| &p.0) {
                    b.drops.fetch_add(1, Relaxed);
                }
                false
            });
        }
        // RFC 0033: each part's harmony at sample 0, then each change its input's keys make.
        for part in &mut self.parts {
            let s = &mut part.s;
            let mut add = |events: &mut Vec<Event>, time: u32, keys: [u64; 2]| {
                let mut x = Harmony { key_root: s.root, scale: s.scale, held: keys, ..Harmony::default() };
                recognize(&mut x);
                if !events.is_empty() && x == s.last.get() {
                    return;
                }
                s.last.set(x);
                let mut e = Event::header(40, time, HARMONY_SPACE, 0, 0); // oscairn_event_harmony_t
                e.0[16..20].copy_from_slice(&[x.key_root, x.chord_root, x.chord_type, x.chord_bass]);
                e.set_u16(20, x.scale);
                e.0[24..32].copy_from_slice(&x.held[0].to_ne_bytes());
                e.0[32..40].copy_from_slice(&x.held[1].to_ne_bytes());
                // shortcut: past 32 changes in one block the last slot takes each later one, at its time; raise the capacity if played input ever needs more.
                if events.len() == 32 {
                    events.pop();
                }
                events.push(e);
            };
            part.events.clear();
            add(&mut part.events, 0, rs[s.route].held_keys);
            if !s.input {
                continue;
            }
            if let Some(targets) = b.targets.filter(|t| t.iter().any(|&t| t != 0 && t != s.key)) {
                // Another part's notes (#985) leave this part's chord as it was.
                for (i, e) in b.events.iter().enumerate() {
                    let held = rs[s.route].held_keys;
                    let Some(keys) = part.keys.get_mut(i..=i) else { break };
                    if targets.get(i).is_some_and(|&t| t != 0 && t != s.key) {
                        keys[0] = held;
                    } else {
                        let tags = b.tags.and_then(|t| t.get(i..=i)).unwrap_or(&[]);
                        route::route_events(rs, s.route, &s.zones, std::slice::from_ref(e), tags, false, b.next_id, &mut |_| true, keys, 0);
                    }
                }
            } else {
                route::route_events(rs, s.route, &s.zones, b.events, b.tags.unwrap_or(&[]), false, b.next_id, &mut |_| true, &mut part.keys, 0);
            }
            for (i, e) in b.events.iter().enumerate().filter(|(_, e)| e.space() == CORE_SPACE) {
                add(&mut part.events, e.time().min(frames - 1), part.keys[i]);
            }
        }
        let mut ok = true;
        let budgeting = b.timing.budget != 0.0;
        notes.begin(b.timing);
        // RFC 0045: no wait on a worker past the callback's deadline (realtime.h); with step 6, each wave's
        // workers wait to it less what the waves after theirs took in the last block, the costliest of each.
        let ends = b.deadline;
        let deadlines = ends != 0 && b.deadlines;
        p.deadline(ends, deadlines);
        // The reserves also bound the wait for a block a call late (RFC 0045's extra block), always. At most half a
        // period: one long block in a later wave (a preemption) must not take every earlier wave's wait away.
        if ends != 0 {
            let mut later = 0f32;
            for w in (0..self.waves.len()).rev() {
                self.after[w] = later.min(b.timing.period / 2.0);
                let first = if w > 0 { self.waves[w - 1] } else { 0 };
                later += (first..self.waves[w]).fold(0f32, |m, i| m.max(self.steps[i as usize].cost.get()));
            }
        }
        let less = |after: f32| ends - after as i64 * 1000;
        let micros = |ns: i64| ns as f32 / 1000.0; // duration<float, std::micro> of steady_clock's nanoseconds
        if !b.parallel {
            for s in 0..self.steps.len() {
                self.prepare(s, rs, notes, audio, b, p);
                self.limit_voices(s, rs, notes, p);
                if !Self::rest(&self.steps[s], s, audio, b, p) {
                    let m = self.steps[s].merged();
                    let processed = p.render(s, m.as_ptr(), m.len() as u32);
                    self.steps[s].processed.store(processed, Relaxed);
                }
                ok &= self.finish(s, rs, notes, audio, b, p, budgeting);
            }
        } else {
            let mut first = 0;
            for wave in 0..self.waves.len() {
                let end = self.waves[wave]; // read in place: a panic leaves the plan its waves
                // A wave: each plugin in a worker starts as soon as its inputs are ready; the others
                // render meanwhile, here and on the audio helpers; then every one finishes, in plan order.
                let (first_, end_) = (first as usize, end as usize);
                if deadlines {
                    p.deadline(less(self.after[wave]), true);
                }
                let mut locals = 0;
                for s in first_..end_ {
                    self.prepare(s, rs, notes, audio, b, p);
                    self.limit_voices(s, rs, notes, p);
                    if Self::rest(&self.steps[s], s, audio, b, p) {
                        self.steps[s].started = false;
                        continue;
                    }
                    self.steps[s].handed = p.now();
                    let m = self.steps[s].merged();
                    self.steps[s].started = p.start(s, m.as_ptr(), m.len() as u32);
                    self.steps[s].in_flight = self.steps[s].started;
                    if !self.steps[s].started {
                        self.local[locals] = s as u32;
                        locals += 1;
                    }
                }
                // The helpers only when, by the last block, the wave leaves enough besides its largest
                // plugin to pay for waking them; otherwise all here.
                let (total, largest) =
                    self.local[..locals].iter().map(|&s| self.steps[s as usize].cost.get()).fold((0f32, 0f32), |(t, l), c| (t + c, l.max(c)));
                if total - largest >= b.worth {
                    p.helpers(self, locals);
                } else {
                    (0..locals).for_each(|k| self.render_local(p, k));
                }
                // RFC 0045: plugins a block late last, so waiting for their blocks in flight overlaps the wave's others, and
                // only to the callback's deadline less what the waves after this one took in the last block.
                for late in [false, true] {
                    for s in first_..end_ {
                        if !self.steps[s].started || p.late(s) != late {
                            continue;
                        }
                        if late && ends != 0 {
                            p.deadline(less(self.after[wave]), deadlines);
                        }
                        self.steps[s].in_flight = false;
                        let processed = p.finish(s);
                        let step = &self.steps[s];
                        step.processed.store(processed, Relaxed);
                        // A block given up on took the time it was allowed: the last kept. One a call late costs the waves before it nothing.
                        if processed {
                            step.cost.set(if late { 0.0 } else { micros(p.now() - step.handed) });
                        }
                    }
                }
                if ends != 0 {
                    p.deadline(if deadlines { less(self.after[wave]) } else { ends }, deadlines);
                }
                for s in first_..end_ {
                    ok &= self.finish(s, rs, notes, audio, b, p, budgeting);
                }
                first = end;
            }
        }
        p.deadline(0, false);
        // MIDI for external outputs (setMidiTaps), from the input or a node's note outputs.
        let failed = std::mem::take(&mut self.failed);
        for t in &self.taps {
            let (list, tags) = if t.step < 0 { (b.events, b.tags.unwrap_or(&[])) } else { (p.sent(t.step as usize), &[][..]) };
            let (midi, count, drops) = (&mut *b.midi, &mut *b.midi_count, b.drops);
            if failed {
                rs[t.route].let_go(&mut |e| {
                    if let Some(m) = to_midi(e, t.channel) {
                        midi_out(midi, count, drops, Midi { ports: t.ports, ..m });
                    }
                    true
                });
            }
            let mut send = |rs: &mut Routes, list: &[Event], tags: &[u8]| {
                let mut emit = |e: &Event| {
                    if let Some(m) = to_midi(e, t.channel) {
                        midi_out(midi, count, drops, Midi { time: e.time().min(frames - 1), ports: t.ports, ..m });
                    }
                    true
                };
                route::route_events(rs, t.route, &t.zones, list, tags, true, b.next_id, &mut emit, &mut [], 0);
            };

            if t.step < 0 {
                send(rs, &self.returned.events, &[]);
                if !std::mem::replace(&mut rs[t.route].opened, true) {
                    send(rs, &self.held.events, &self.held.sources); // new to the plan: where the controls are, as a plugin's
                }
            }
            // Another part's notes from the input (#985) are not this part's MIDI out.
            let others = |i: usize| t.step < 0 && b.targets.and_then(|x| x.get(i)).is_some_and(|&x| x != 0 && x != t.key);
            if (0..list.len()).any(others) {
                for (i, e) in list.iter().enumerate().filter(|&(i, _)| !others(i)) {
                    send(rs, std::slice::from_ref(e), tags.get(i..=i).unwrap_or(&[]));
                }
            } else {
                send(rs, list, tags);
            }
        }
        for (i, e) in b.events.iter().enumerate() {
            self.held.take(e, b.tags.map_or(UNTAGGED, |t| t[i]));
        }
        audio.mix(self.steps.len(), &mut b.outputs, frames as usize, b.live_from, b.live_to);
        audio.lanes.end();
        // Each step's gain to the outputs, by which the budget hears a part's voices in the mix (RFC 0046).
        if notes.budgeting() {
            audio.reach(b.live_to, &mut notes.budget.gains);
        }
        // The worker stamps only where a lane's time is short (time_lanes); the lanes judged, the callback's time left once the
        // block is collected (RFC 0045's guard), the timing report kept.
        notes.time_lanes(|s| p.waited(s));
        notes.end(rs, if ends != 0 { micros(ends - p.now()) } else { f32::NAN });
        ok
    }

    /// After a block that ended in a panic, part-way: the workers' blocks still in flight are taken back, so that a restart
    /// can wait for them, and nothing meant for that block plays in the next. A plugin that still had releases to come is
    /// reset instead. The caller releases the notes (Graph::panicNotes), the taps' here in the next block.
    pub fn abandon(&mut self, p: &Plugins) {
        for s in 0..self.steps.len() {
            if std::mem::take(&mut self.steps[s].in_flight) {
                p.finish(s);
            }
            let step = &mut self.steps[s];
            step.release_overflow |= !step.releases.is_empty();
            step.releases.clear();
            step.lanes.clear();
        }
        self.failed = true;
        p.deadline(0, false);
    }

    /// RFC 0045, sleeping plugins: a block its plugin would sleep through, not called (no core events for it, its
    /// input quiet, the transport as it went, its host saying nothing else is pending): silence, rendered.
    fn rest(step: &Step, s: usize, audio: &mut Audio, b: &Block, p: &Plugins) -> bool {
        if !step.may_rest {
            return false;
        }
        let frames = b.frames as usize;
        if b.transport_wake || step.merged().iter().any(|e| e.space() == CORE_SPACE) || !audio.quiet(s, frames) || !p.rest(s, b.frames) {
            return false;
        }
        audio.silence(s, frames);
        step.processed.store(true, Relaxed);
        true
    }

    /// A step rendered here or on a helper (`k`: its place among the wave's local steps).
    pub fn render_local(&self, p: &Plugins, k: usize) {
        let s = self.local[k] as usize;
        let step = &self.steps[s];
        let began = p.now();
        step.processed.store(p.render(s, step.merged().as_ptr(), step.merged_count as u32), Relaxed);
        step.cost.set(micros_since(p, began));
    }

    /// A step's inputs: its audio mixed, every source's events this block merged in time order and routed.
    fn prepare(&mut self, s: usize, rs: &mut Routes, notes: &mut Notes, audio: &mut Audio, b: &mut Block, p: &Plugins) {
        let sources = &notes.steps[s].sources;
        let input_recovery = (b.panic_notes && !sources.is_empty()) || (b.panic_input && sources.iter().any(|x| x.from < 0));
        audio.mix(s, &mut Channels::none(), b.frames as usize, b.live_from, b.live_to);
        let Run { steps, parts, keys, held, returned, .. } = self;
        let step = &mut steps[s];
        keys.clear();
        let capacity = step.merged.len();
        let key = |keys: &mut Vec<Key>, e: &Event, time: u32, source: i16, tag: u8, after_notes: bool| {
            let order = keys.len() as u32;
            keys.push(Key { time, order, event: Shared(NonNull::from(e)), source, tag, after_notes });
        };
        key(keys, b.beat, 0, -1, UNTAGGED, false); // oscairn.beat, first at sample 0
        if step.harmony >= 0 {
            for e in &parts[step.harmony as usize].events {
                key(keys, e, e.time(), -1, UNTAGGED, false); // the part's harmony, each before the notes at its sample
            }
        }
        let mut total = (step.lanes.len() + step.releases.len()) as u64;
        let mut overflow = step.release_overflow || input_recovery;
        // The beat and the part's harmony ride with the notes in their own room (maxProcessEvents).
        for e in &step.releases {
            key(keys, e, 0, -1, UNTAGGED, false);
        }
        let contexts = &notes.steps[s].contexts;
        if contexts.is_empty() {
            for q in b.params.iter().filter(|q| q.node == step.id) {
                total += 1;
                if keys.len() < capacity {
                    key(keys, &q.event, q.event.time(), -1, UNTAGGED, false);
                } else {
                    overflow = true;
                }
            }
        }
        // A shared engine's contexts: each one's parameters, queued or set, on its own channel.
        step.contexts_in.clear();
        for (c, context) in contexts.iter().enumerate() {
            let mut add = |e: &Event| {
                total += 1;
                if step.contexts_in.len() < MAX_BLOCK_EVENTS && keys.len() < capacity {
                    step.contexts_in.push(e.on_channel(context.channel));
                    key(keys, step.contexts_in.last().expect("pushed"), e.time(), -1, UNTAGGED, false);
                } else {
                    overflow = true;
                }
                true
            };
            for q in b.params.iter().filter(|q| q.node == context.id) {
                add(&q.event);
            }
            p.parameters(s, c, &mut add);
        }
        for (e, notes_of) in &step.lanes {
            if keys.len() < capacity {
                key(keys, e, e.time(), *notes_of, UNTAGGED, *notes_of >= 0);
            } else {
                overflow = true;
            }
        }
        for (c, source) in sources.iter().enumerate() {
            // Where the controls are, to a connection new to the plan, and those whose device went away: before its own events, and
            // only while they cannot crowd those out.
            if source.from < 0 {
                let opening = held.iter().filter(|_| !rs[source.route].opened);
                for (e, tag) in returned.iter().chain(opening) {
                    if keys.len() + MAX_BLOCK_EVENTS < capacity {
                        key(keys, e, 0, c as i16, tag, false);
                    }
                }
            }
            let list = if source.from < 0 { b.events } else { p.sent(source.from as usize) };
            for (i, e) in list.iter().enumerate().filter(|(_, e)| e.space() == CORE_SPACE && e.kind() != NOTE_END) {
                // An input event for one part (#985's notes.send) reaches no other part's connection from the input.
                let target = if source.from < 0 { b.targets.and_then(|t| t.get(i).copied()).unwrap_or(0) } else { 0 };
                if target != 0 {
                    let node = contexts.iter().find(|x| x.channel == source.channel).map_or(step.id, |x| x.id);
                    if !parts.iter().any(|x| x.s.key == target && x.s.nodes.contains(&node)) {
                        continue;
                    }
                }
                total += 1; // note ends belong to their destination
                if keys.len() < capacity {
                    key(keys, e, e.time(), c as i16, if source.from < 0 { b.tags.map_or(UNTAGGED, |t| t[i]) } else { UNTAGGED }, false);
                } else {
                    overflow = true;
                }
            }
        }
        // Routed through its connections, with stolen notes' fade steps among them; a lost release must reset the
        // destination in its own dialect (the core empties its ledgers).
        let heard = if step.heard.is_empty() { None } else { Some(&mut step.heard[..]) };
        let (n, lost) = notes.route(rs, s, keys, b.frames, b.next_id, &mut step.merged, heard, overflow, self.note_shift, self.unshifted);
        step.merged_count = n;
        if lost {
            b.drops.fetch_add(total, Relaxed);
            p.panic(s);
        } else {
            for source in notes.steps[s].sources.iter().filter(|x| x.from < 0) {
                rs[source.route].opened = true;
            }
        }
    }

    /// oscairn.voice-budget (RFC 0018 step 4): a plugin that gives up its own voices gets the voices the
    /// budget leaves it, with its part's reserve and priority for the contexts it plays, when any changed.
    fn limit_voices(&mut self, s: usize, rs: &Routes, notes: &Notes, p: &Plugins) {
        let (step, n) = (&mut self.steps[s], &notes.steps[s]);
        let Some(activity) = n.activity.filter(|a| step.budgeted && a.own_voices.load(Relaxed)) else { return };
        let (voices, _, _) = p.voices(s);
        // One entry for the selected contexts, or each of a shared engine's contexts' own, under the sound its channel selects.
        let mut parts = [NO_LIMITS; MAX_CONTEXTS];
        let part = |channel: i16, context: u32| {
            let zone = n.sources.iter().filter(|x| x.channel == channel && !x.draining).find_map(|x| x.zones.first());
            VoiceContext { context, reserve: zone.map_or(0, |z| u32::from(z.reserve)), priority: zone.map_or(0, |z| z.priority), ..NO_LIMITS }
        };
        let entries = if n.contexts.is_empty() {
            parts[0] = part(-1, SELECTED);
            1
        } else {
            for (c, context) in n.contexts.iter().enumerate().take(MAX_CONTEXTS) {
                parts[c] = part(context.channel, p.sound(s, c as u32));
            }
            n.contexts.len().min(MAX_CONTEXTS)
        };
        // Each sound context's own limit too: one sound's tails not given up for another's notes while the instance keeps within its own.
        let mut own = [0u32; MAX_CONTEXTS];
        let shared = if n.contexts.is_empty() { 0 } else { entries };
        let limit = notes.voice_limit(rs, s, voices, &mut own[..shared]);
        for (q, o) in parts.iter_mut().zip(&own).take(shared) {
            q.limit = *o;
        }
        if limit == step.voice_limit && entries == step.voice_contexts && parts[..entries] == step.voice_limits[..entries] {
            return;
        }
        (step.voice_limit, step.voice_limits, step.voice_contexts) = (limit, parts, entries);
        activity.voice_limit.store(limit, Relaxed);
        p.set_limits(s, limit, parts.as_ptr(), entries as u32);
    }

    /// After a step's plugin rendered: the listener, its audio's guard and meters, its notes' bookkeeping, its lanes passed on.
    #[allow(clippy::too_many_arguments)]
    fn finish(&mut self, s: usize, rs: &mut Routes, notes: &mut Notes, audio: &mut Audio, b: &Block, p: &Plugins, budgeting: bool) -> bool {
        let contexts = &notes.steps[s].contexts;
        let step = &self.steps[s];
        if b.listening && contexts.is_empty() {
            p.listen(step.id, step.merged(), false);
        } else if b.listening {
            // A shared engine's: each node what came on its channel, as it came.
            for c in contexts {
                for (i, e) in step.merged().iter().enumerate().filter(|(_, e)| e.channel() < 0 || e.channel() == c.channel) {
                    let heard = step.heard[i];
                    p.listen(c.id, std::slice::from_ref(&if heard < 0 { *e } else { e.on_channel(heard) }), false);
                }
            }
        }
        let processed = step.processed.load(Relaxed);
        // The output guard, its meters, and its and its contexts' quiet, asleep and age.
        audio.finish(s, b.frames as usize, processed, processed && p.asleep(s), b.fade);
        // A worker's late or busy block lost nothing (kept), so its notes go on (RFC 0045); a host that reset
        // the plugin on its own ended every note it was sent, with no NOTE_END.
        let lost = !processed && !p.kept(s);
        if lost {
            p.panic(s);
        }
        let reset = lost || p.was_reset(s);
        if b.listening && processed {
            p.listen(step.id, p.sent(s), true);
        }
        let took = if budgeting { p.took(s) as f32 } else { 0.0 };
        let missed = p.missed(s);
        let (step, ids) = (&mut self.steps[s], &mut self.ids);
        let mut r = Rendered {
            took,
            processed,
            reset,
            missed: missed > step.missed,
            own_voices: false,
            honors_volume: false,
            voices: 0,
            voice_cost: 0.0,
            notes: &[],
            sent: &[],
            importance: &[],
            contexts: &[],
            cpu: 0.0,
            wait: 0.0,
        };
        step.missed = missed;
        if budgeting && step.budgeted && processed {
            (r.voices, r.voice_cost, r.notes) = p.voices(s);
            r.importance = p.importance(s);
            if !r.importance.is_empty() {
                let n = notes.contexts(s).min(MAX_CONTEXTS);
                for (c, id) in ids.iter_mut().enumerate().take(n) {
                    *id = p.sound(s, c as u32);
                }
                r.contexts = &ids[..n];
            }
            (r.own_voices, r.honors_volume) = (p.own_voices(s), p.honors_volume(s));
        }
        r.sent = p.sent(s);
        notes.finish(rs, s, &r);
        step.lanes.clear();
        step.releases.clear();
        step.release_overflow = false;
        // This step's param-target lane events become parameter events for their targets, later in this block.
        if !self.steps[s].routes.is_empty() {
            for e in p.sent(s).iter().filter(|e| e.space() == PARAM_TARGET_SPACE && e.kind() == 0) {
                self.lane(s, e, audio, b.frames, b.drops);
            }
        }
        processed
    }

    /// A lane event `e` from step `s` to each parameter its lane reaches, directly or through a control, and to each live
    /// gain (a target of -1: the slot in `param`, its mute when stepped).
    fn lane(&mut self, s: usize, e: &Event, audio: &mut Audio, frames: u32, drops: &AtomicU64) {
        let (lane, set, note_id, value) = (e.u32_at(16), e.u32_at(20) == 0, e.i32_at(24), e.f64_at(40));
        let (port, channel, key) = (e.i16_at(28), e.i16_at(30), e.i16_at(32));
        for k in 0..self.steps[s].routes.len() {
            let r = self.steps[s].routes[k];
            if r.lane != lane {
                continue;
            }
            // Per-note lane addresses belong to the source's corresponding note route.
            if note_id >= 0 && r.notes < 0 {
                drops.fetch_add(1, Relaxed);
                continue;
            }
            let notes_of = if note_id >= 0 { r.notes } else { -1 };
            let range = r.maximum - r.minimum;
            // Through a control: the path from the control's value to the parameter's fraction.
            let control = usize::try_from(r.control).ok().map(|c| &self.controls[c]);
            let follow = |c: &Control, mut x: f64| {
                for (k, curve) in c.path.iter().enumerate() {
                    x = if c.modulate && k + 1 == c.path.len() { curve.shift + curve.point(x) } else { (curve.shift + curve.point(x)).clamp(0.0, 1.0) };
                }
                x
            };
            // The control's value from the lane: a SET event's, or a MODULATE event's amount from where it is.
            let x = control.map_or(0.0, |c| (if set { value } else { c.origin + value.clamp(-1.0, 1.0) }).clamp(0.0, 1.0));
            if r.target < 0 {
                if control.is_some_and(|c| !audio.lanes.point(r.param as u8, r.stepped, e.time().min(frames - 1), follow(c, x))) {
                    drops.fetch_add(1, Relaxed);
                }
                continue;
            }
            let absolute = control.map_or(set, |c| !c.modulate);
            let mut out = Event::header(PARAM_SIZE, e.time(), CORE_SPACE, if absolute { PARAM_VALUE } else { PARAM_MOD }, 0);
            out.set_u32(16, r.param);
            out.set_address(PARAM_NOTE, note_id, port, if r.channel >= 0 { r.channel } else { channel }, key);
            out.set_f64(
                48,
                match (absolute, control) {
                    (true, c) => {
                        let v = c.map_or(value.clamp(0.0, 1.0), |c| follow(c, x)).mul_add(range, r.minimum);
                        if r.stepped {
                            v.round()
                        } else {
                            v
                        }
                    }
                    (false, c) => c.map_or(value.clamp(-1.0, 1.0), |c| follow(c, x)) * range,
                },
            );
            // A target's block full of lane points: the newest replaces the last one waiting for the same
            // parameter, so its stream thins but ends at its latest value; each point lost is counted.
            let kept = if r.delayed {
                // The block is over for the target: from the next one's start.
                out.set_time(e.time().min(frames - 1) + LANE_DELAY - frames);
                let source = self.steps[s].host;
                keep_point(&mut self.steps[r.target as usize].delayed, MAX_DELAYED, Delayed { event: out, source, lane }, |d| &d.event)
            } else {
                let target = &mut self.steps[r.target as usize];
                keep_point(&mut target.lanes, if target.lanes_in { MAX_BLOCK_EVENTS } else { 0 }, (out, notes_of), |p| &p.0)
            };
            if !kept {
                drops.fetch_add(1, Relaxed);
            }
        }
    }
}

/// `point` into `list`, or where it holds `most`, in place of the last one for the same parameter: false, a point lost.
fn keep_point<T>(list: &mut Vec<T>, most: usize, point: T, event: impl Fn(&T) -> &Event) -> bool {
    if list.len() < most {
        list.push(point);
        return true;
    }
    let out = event(&point);
    let same = |a: &Event| a.kind() == out.kind() && a.u32_at(16) == out.u32_at(16) && a.address(PARAM_NOTE) == out.address(PARAM_NOTE);
    if let Some(slot) = list.iter_mut().rev().find(|a| same(event(a))) {
        *slot = point;
    }
    false
}

fn micros_since(p: &Plugins, began: i64) -> f32 {
    (p.now() - began) as f32 / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::Activity;
    use crate::tests::{ALLOCATIONS, COUNTING};
    use crate::*;
    use std::cell::Cell;
    use std::ffi::c_void;

    struct World {
        sent: Vec<Event>,
        clock: Cell<i64>,
        sorted: Cell<bool>, // every block handed on so far in time order
    }
    fn world<'a>(c: *mut c_void) -> &'a World {
        // SAFETY: the test's World, alive for every call it is passed to.
        unsafe { &*c.cast::<World>() }
    }
    extern "C-unwind" fn sent(c: *mut c_void, _: u32, n: *mut u32) -> *const Event {
        let w = world(c);
        // SAFETY: the run's count to write.
        unsafe { *n = w.sent.len() as u32 };
        w.sent.as_ptr()
    }
    extern "C-unwind" fn yes(_: *mut c_void, s: u32) -> bool {
        s.is_multiple_of(2)
    }
    extern "C-unwind" fn play(c: *mut c_void, _: u32, events: *const Event, n: u32) -> bool {
        // SAFETY: the run's events, for this call.
        let events = unsafe { std::slice::from_raw_parts(events, n as usize) };
        let w = world(c);
        w.sorted.set(w.sorted.get() && events.is_sorted_by_key(Event::time));
        true
    }
    extern "C-unwind" fn nothing(_: *mut c_void, _: u32) {}
    extern "C-unwind" fn zero(_: *mut c_void, _: u32) -> u64 {
        0
    }
    extern "C-unwind" fn took(_: *mut c_void, _: u32) -> f64 {
        30.0
    }
    extern "C-unwind" fn voices(_: *mut c_void, _: u32, cost: *mut f64, _: *mut *const VoiceNote, n: *mut u32) -> u32 {
        // SAFETY: the run's places to write.
        unsafe { (*cost, *n) = (10.0, 0) };
        3
    }
    extern "C-unwind" fn importance(_: *mut c_void, _: u32, _: *mut *const crate::bindings::oscairn_voice_budget_importance_t) -> u32 {
        0
    }
    extern "C-unwind" fn limits(_: *mut c_void, _: u32, _: u32, _: *const VoiceContext, _: u32) {}
    extern "C-unwind" fn sound(_: *mut c_void, _: u32, c: u32) -> u32 {
        c
    }
    extern "C-unwind" fn parameters(_: *mut c_void, _: u32, _: u32, emit: Emit, e: *mut c_void) {
        let p = Event::header(PARAM_SIZE, 0, CORE_SPACE, PARAM_VALUE, 0);
        // SAFETY: the run's callback and its context, for this call.
        unsafe { emit.expect("emit")(e, &p) };
    }
    extern "C-unwind" fn listen(_: *mut c_void, _: u32, _: *const Event, _: u32, _: bool) {}
    extern "C-unwind" fn now(c: *mut c_void) -> i64 {
        let w = world(c);
        w.clock.set(w.clock.get() + 20_000);
        w.clock.get()
    }
    extern "C-unwind" fn deadline(_: *mut c_void, _: i64, _: bool) {}
    extern "C-unwind" fn rest(_: *mut c_void, s: u32, _: u32) -> bool {
        s == 1
    }
    extern "C-unwind" fn helpers(_: *mut c_void, n: u32, job: oscairn_job, context: *mut c_void) {
        // SAFETY: the run's job and its context, for this call.
        (0..n).for_each(|i| unsafe { job.expect("job")(context, i) });
    }

    // A block allocates nothing: two waves (a worker's step and one rendered here, on the helpers), events
    // merged from the input and a step's notes, a shared engine's contexts, a harmony, a lane through a
    // control to a parameter and to a live gain, a MIDI tap, the listener; then a plan replaced with its gains carried.
    #[test]
    fn run_blocks_allocate_nothing() {
        let mut note = Event::note(true, 60, 0.8, 4, 0, 0);
        note.set_i32(NOTE_ID, 7);
        let mut lane = Event::header(48, 10, PARAM_TARGET_SPACE, 0, 0);
        lane.set_f64(40, 0.4);
        let mut whole = Event::header(48, 40, PARAM_TARGET_SPACE, 0, 0); // no note's: a live gain takes only these
        whole.set_i32(24, -1);
        whole.set_f64(40, 0.6);
        let w = World { sent: vec![note, Event::note(false, 60, 0.0, 90, 0, 0), lane, whole], clock: Cell::new(1_000_000), sorted: Cell::new(true) };
        let activity = [Activity::default(), Activity::default(), Activity::default()];
        let zones = Zones::default();
        let routes = [rust_core_route_new(1, 1, 64), rust_core_route_new(1, 0, 0), rust_core_route_new(16, 0, 0), rust_core_route_new(16, 0, 0)];
        let a = |i: usize| std::ptr::from_ref(&activity[i]).cast_mut();
        let sources = [
            oscairn_source { route: routes[0], zones: &zones, peers: std::ptr::null(), peer_count: 0, channel: -1, draining: false, from: -1 },
            oscairn_source { route: routes[1], zones: &zones, peers: std::ptr::null(), peer_count: 0, channel: 1, draining: false, from: 0 },
        ];
        let contexts = [oscairn_context { channel: 0, activity: a(1), id: 10 }, oscairn_context { channel: 1, activity: a(2), id: 11 }];
        let curve = crate::bindings::oscairn_curve { kind: 3, start: 0.1, end: 0.9, shift: 0.0, low: -60.0, high: 0.0, exponent: 2.0, points: std::ptr::null(), point_count: 0 };
        let control = oscairn_control { path: &curve, count: 1, origin: 0.5, modulate: false };
        let lane_route = LaneRoute { lane: 0, target: 1, param: 3, minimum: 0.0, maximum: 10.0, stepped: false, notes: 0, channel: -1, control: 0, delayed: false };
        let lane_routes = [lane_route, LaneRoute { lane: 0, target: -1, param: 1, minimum: 0.0, maximum: 1.0, stepped: false, notes: -1, channel: -1, control: 0, delayed: false }];
        // Step 1's lane back to step 0, late (issue 890).
        let back = LaneRoute { lane: 0, target: 0, param: 5, minimum: 0.0, maximum: 1.0, stepped: false, notes: -1, channel: -1, control: -1, delayed: true };
        let step = |s: usize| oscairn_step {
            activity: a(0),
            sources: &sources[s],
            source_count: 1,
            contexts: if s == 1 { contexts.as_ptr() } else { std::ptr::null() },
            context_count: if s == 1 { 2 } else { 0 },
            lane: s as u32,
            in_process: s == 1,
            late_lane: false,
            next: std::ptr::null(),
            next_count: 0,
            host: std::ptr::null::<u8>().wrapping_add(s + 1).cast(),
            id: s as u32,
            harmony: if s == 0 { 0 } else { -1 },
            lane_routes: if s == 0 { lane_routes.as_ptr() } else { &back },
            lane_route_count: if s == 0 { 2 } else { 1 },
            lanes_in: true,
            may_rest: true,
        };
        let steps = [step(0), step(1)];
        let mut last = Harmony::default();
        let harmony = oscairn_harmony_source { route: routes[2], zones: &zones, input: true, root: 0, scale: 0xAB5, last: &mut last, key: 0, node_count: 0, nodes: std::ptr::null() };
        let tap = oscairn_tap { step: 0, route: routes[3], zones: &zones, ports: 1, channel: 0, key: 0 };
        let outs = [oscairn_audio_route { source: 1, from: 0, to: 0, gain: 0.5, live: [1, 0, 0, 0] }];
        let audio_steps = [0usize, 1].map(|s| oscairn_audio_step {
            host: std::ptr::null::<u8>().wrapping_add(s + 1).cast(),
            inputs: 0,
            outputs: 2,
            metered: 2,
            peaks: std::ptr::null_mut(),
            activity: std::ptr::null_mut(),
            routes: std::ptr::null(),
            route_count: 0,
            buses: std::ptr::null(),
            bus_count: 0,
        });
        let plugins = oscairn_plugins {
            context: std::ptr::from_ref(&w).cast_mut().cast(),
            sent: Some(sent),
            start: Some(play),
            render: Some(play),
            finish: Some(yes),
            late: Some(yes),
            panic: Some(nothing),
            kept: Some(yes),
            was_reset: Some(yes),
            asleep: Some(yes),
            own_voices: Some(yes),
            honors_volume: Some(yes),
            missed: Some(zero),
            took: Some(took),
            voices: Some(voices),
            importance: Some(importance),
            set_limits: Some(limits),
            sound: Some(sound),
            parameters: Some(parameters),
            listen: Some(listen),
            now: Some(now),
            deadline: Some(deadline),
            helpers: Some(helpers),
            rest: Some(rest),
            waited: None,
        };
        let (beat, live, mut out) = (Event::header(40, 0, 1001, 0, 0), [1f32; 256], [0f32; 256]);
        let (mut next_id, mut drops, mut midi) = (0u32, 0u64, [NO_MIDI; 1024]);
        let mut midi_count: u32;
        // A point of a glide in the block's middle (Graph::glide_parameter), for a step and for a context.
        let params = [0, 10].map(|node| oscairn_param { node, event: Event::header(PARAM_SIZE, 50, CORE_SPACE, PARAM_VALUE, 0) });
        let input = [Event::note(true, 64, 0.5, 3, 0, 0), Event::midi(0xb0, 64, 127, 0), Event::note(false, 64, 0.0, 60, 0, 0)];
        let make = |budgeted: &mut [bool; 2]| {
            // SAFETY: arrays that outlive the run; its notes and audio freed after it.
            unsafe {
                let notes = rust_core_notes_new(steps.as_ptr(), 2, 2, budgeted.as_mut_ptr());
                let audio = rust_core_audio_new(audio_steps.as_ptr(), 2, outs.as_ptr(), 1, 0, 2, 128);
                let run = rust_core_run_new(notes, audio, steps.as_ptr(), budgeted.as_ptr(), 2, [1u32, 2].as_ptr(), 2, &harmony, 1, &tap, 1, &control, 1);
                (notes, audio, run)
            }
        };
        let (mut b1, mut b2) = ([false; 2], [false; 2]);
        let ((n1, a1, r1), (n2, a2, r2)) = (make(&mut b1), make(&mut b2));
        let o = out.as_mut_ptr();
        let outputs = [o, o.wrapping_add(128)];
        let (mut taps, mut moved, mut late) = (0, false, 0);
        COUNTING.with(|c| c.set(true));
        for b in 0..300u32 {
            midi_count = 0;
            let block = oscairn_run_block {
                inputs: std::ptr::null(),
                ni: 0,
                outputs: outputs.as_ptr(),
                no: 2,
                frames: 128,
                fade: 48,
                events: input.as_ptr(),
                count: if b % 3 == 0 { 3 } else { 0 },
                tags: std::ptr::null(),
                targets: std::ptr::null(),
                params: params.as_ptr(),
                param_count: 2,
                beat: &beat,
                panic_input: b % 50 == 7,
                panic_notes: false,
                listening: true,
                parallel: b % 2 == 0,
                deadlines: true,
                transport_wake: b % 10 == 0,
                timing: Timing { budget: 0.0, period: 2666.0, deadline: 2266.0, allowance: 1333.0, cores: 1.0, quiet_after: 256, low_slack: 0.0 },
                deadline: 50_000_000,
                worth: 0.0,
                live_from: live.as_ptr(),
                live_to: live.as_ptr(),
                live_set: live.as_ptr(),
                next_id: &mut next_id,
                drops: &mut drops,
                midi: midi.as_mut_ptr(),
                midi_count: &mut midi_count,
                gone: 0,
            };
            // SAFETY: a live run and the arrays above, for the call.
            unsafe {
                if b == 150 {
                    rust_core_run_adopt(r2, r1, true, 240, midi.as_mut_ptr(), &mut midi_count, &mut drops);
                }
                rust_core_run_block(if b < 150 { r1 } else { r2 }, &block, &plugins);
            }
            taps += midi_count;
            // SAFETY: the run the block above was, nothing else using it.
            let first = unsafe { &(&(*if b < 150 { r1 } else { r2 }).steps)[0] };
            late += first.merged().iter().filter(|e| e.space() == CORE_SPACE && e.kind() == PARAM_VALUE && e.u32_at(16) == 5 && e.time() == 40).count();
            let mut gain = 1.0;
            // SAFETY: a live audio half, its block done, and a place to write.
            let slot = unsafe { crate::rust_core_audio_lane_gain(if b < 150 { a1 } else { a2 }, 0, &mut gain) };
            moved |= slot == 1 && gain != 1.0;
        }
        COUNTING.with(|c| c.set(false));
        assert!(taps > 0 && next_id > 0, "the tap and the notes ran");
        assert_eq!(ALLOCATIONS.load(Relaxed), 0);
        assert!(moved, "the lane moved the gain");
        // Six blocks are a panic's, which drops what comes with it.
        assert_eq!(late, 300 - 4 - 6, "each block's point for all notes came four blocks late, at its sample, through the change of plan");
        assert!(w.sorted.get(), "each step's events in time order");
        // SAFETY: made above, freed once, each run before its notes and audio.
        unsafe {
            for (n, a, r) in [(n1, a1, r1), (n2, a2, r2)] {
                rust_core_run_free(r);
                rust_core_audio_free(a);
                rust_core_notes_free(n);
            }
            for r in routes {
                rust_core_route_free(r);
            }
        }
    }

    // Where the controls are (#866): the last message of each, per source, the one moved last at the end; bounded, and nothing allocated.
    #[test]
    fn the_controls_positions_are_the_last_of_each_source_and_bounded() {
        let midi = |a, b, c| Event::midi(a, b, c, 0);
        let bytes = |p: &Positions| p.iter().map(|(e, source)| (e.midi_bytes().1, source)).collect::<Vec<_>>();
        let mut p = Positions::new();
        for (e, source) in [
            (midi(0xe1, 0, 96), 3),
            (midi(0xb1, 1, 20), 3),
            (midi(0xe1, 0, 32), 4),
            (midi(0xb1, 1, 90), 3),
            (midi(0xb1, 2, 50), 3),
            (midi(0xb1, 74, 50), 3), // no control that stays with a part
            (Event::note(true, 60, 1.0, 0, 1, 0), 3),
        ] {
            p.take(&e, source);
        }
        assert_eq!(bytes(&p), [([0xe1, 0, 96], 3), ([0xe1, 0, 32], 4), ([0xb1, 1, 90], 3), ([0xb1, 2, 50], 3)]);
        // Input 4 gone: the bend is input 3's again. Both gone: at rest.
        let (mut was, mut now) = (Positions::new(), Positions::new());
        was.copy(&p);
        was.forget(1 << 4, &mut now);
        assert_eq!((bytes(&now), was.events.len()), (vec![([0xe1, 0, 96], UNTAGGED)], 3));
        let mut now = Positions::new();
        p.forget(1 << 3 | 1 << 4, &mut now);
        let rest = [[0xe1, 0, 64], [0xe1, 0, 64], [0xb1, 1, 0], [0xb1, 2, 0]].map(|m| (m, UNTAGGED));
        assert_eq!((bytes(&now), p.events.len()), (rest.to_vec(), 0));
        // CC 121 puts at rest what it names, not the breath and foot controllers.
        for e in [midi(0xe0, 0, 96), midi(0xb0, 2, 50), midi(0xb0, 121, 0)] {
            p.take(&e, 3);
        }
        assert_eq!(bytes(&p), [([0xb0, 2, 50], 3), ([0xb0, 121, 0], 3)]);
        // Any number of sources, and a device that sends what no controller does.
        let before = crate::tests::ALLOCATIONS.load(Relaxed);
        crate::tests::COUNTING.with(|c| c.set(true));
        for i in 0..5000u32 {
            p.take(&midi(0xb0 | (i % 16) as u8, (i % 256) as u8, (i % 251) as u8), (i % 70) as u8);
            p.take(&midi(0xe0 | (i % 16) as u8, 200, 255), (i % 64) as u8);
        }
        was.copy(&p);
        now.events.clear();
        now.sources.clear();
        p.forget(!0, &mut now);
        crate::tests::COUNTING.with(|c| c.set(false));
        assert_eq!(crate::tests::ALLOCATIONS.load(Relaxed), before);
        assert!(was.events.len() == MAX_POSITIONS && p.events.len() < MAX_POSITIONS);
    }

    // A plugin that leaves the plan holding notes and comes back after its route's ledger is gone gets a note-off for
    // each key it held, as well as the wildcard choke, which a plugin may ignore (#959).
    #[test]
    fn a_stranded_plugin_returns_with_each_key_it_held_released() {
        use crate::notes::{Source, Step};
        use crate::route::{route, Context, NoteRoute};
        let (act, other) = (Activity::default(), Activity::default());
        let mut ledger = Box::new(NoteRoute::new(1, 1, 0));
        let r = Route(NonNull::from(&mut *ledger));
        let mut id = 1;
        for key in [60, 64] {
            let mut cx = Context { zones: None, source: UNTAGGED, draining: false, peers: &[], budget: None, note_shift: 0 };
            route(&mut Routes(()), r, &Event::note(true, key, 1.0, 0, 3, 0), &mut id, &mut |_| true, &mut cx);
        }
        let source = Source { route: r, zones: Zones::default(), peers: Vec::new(), channel: -1, draining: false, from: -1 };
        let notes = |a: &Activity, sources| Notes::new(vec![Step::new(Some(Shared::new(a)), sources, Vec::new(), 0, false, false, Vec::new())], 1);
        let (playing, elsewhere, back) = (notes(&act, vec![source]), notes(&other, Vec::new()), notes(&act, Vec::new()));
        let run = |host| {
            let step = StepIn { host, id: 0, harmony: -1, routes: vec![], lanes_in: true, budgeted: false, may_rest: false };
            Run::new(NonNull::dangling(), NonNull::dangling(), vec![step], &[1], vec![], vec![], vec![], |_| 0)
        };
        let (mut first, mut second, mut third) = (run(1), run(2), run(1));
        let (mut midi, mut count, drops) = ([NO_MIDI; 4], 0, AtomicU64::new(0));
        second.adopt(&mut first, &mut Routes(()), &elsewhere, &playing, &mut midi, &mut count, &drops);
        ledger.clear(); // the connection gone with its plan
        third.adopt(&mut second, &mut Routes(()), &back, &elsewhere, &mut midi, &mut count, &drops);
        let offs: Vec<_> = third.steps[0].releases.iter().filter(|e| e.kind() == NOTE_OFF).map(|e| e.address(NOTE_ID)).collect();
        assert_eq!(offs, [(-1, 0, 3, 60), (-1, 0, 3, 64)]);
        assert!(!act.stranded.load(Relaxed) && act.stranded_keys.iter().all(|w| w.load(Relaxed) == 0), "released once");
    }

    // A block that ended in a panic part-way: a worker's block still in flight is taken back, once (else its worker stays busy,
    // and a restart waits for it for good), and what was meant for that block is not in the next, its plugin reset instead.
    #[test]
    fn an_abandoned_block_leaves_no_worker_busy_and_nothing_for_the_next() {
        thread_local!(static FINISHED: Cell<[u32; 2]> = const { Cell::new([0; 2]) });
        extern "C-unwind" fn finished(_: *mut c_void, s: u32) -> bool {
            FINISHED.with(|f| {
                let mut n = f.get();
                n[s as usize] += 1;
                f.set(n);
            });
            true
        }
        let step = |host| StepIn { host, id: 0, harmony: -1, routes: vec![], lanes_in: true, budgeted: false, may_rest: false };
        let mut run = Run::new(NonNull::dangling(), NonNull::dangling(), vec![step(1), step(2)], &[2], vec![], vec![], vec![], |_| 0);
        run.steps[1].in_flight = true;
        run.steps[0].releases.push(Event::note(false, 60, 0.0, 0, 0, 0));
        run.steps[1].lanes.push((Event::default(), -1));
        // SAFETY: a table of optional calls and a pointer, all of which may be zero.
        let plugins = oscairn_plugins { finish: Some(finished), deadline: Some(deadline), ..unsafe { std::mem::zeroed() } };
        run.abandon(&plugins);
        run.abandon(&plugins);
        assert_eq!(FINISHED.get(), [0, 1]);
        assert!(run.failed && run.steps.iter().all(|s| s.releases.is_empty() && s.lanes.is_empty()));
        assert_eq!([0, 1].map(|s| run.steps[s].release_overflow), [true, false]);
    }

    // engine-cost-budget-core: the core's work per block at rest and with keys held, counted (crate::work, and the calls
    // into the C++ here), held to recorded budgets (docs/developer-guide.md, "Per-block cost budgets"): a change that adds
    // per-block work fails on any machine. Eight instruments on lanes of their own that give up their own voices (the
    // core bench's shape); held, four of them list their voices (draft 2) while the budget gives none up.
    thread_local!(static CALLS: Cell<[u64; 5]> = const { Cell::new([0; 5]) }); // voices, importance, waited, set_limits, took
    thread_local!(static HELD: Cell<bool> = const { Cell::new(false) });
    fn call(k: usize) {
        CALLS.with(|c| {
            let mut v = c.get();
            v[k] += 1;
            c.set(v);
        });
    }
    extern "C-unwind" fn always(_: *mut c_void, _: u32) -> bool {
        true
    }
    extern "C-unwind" fn never(_: *mut c_void, _: u32) -> bool {
        false
    }
    extern "C-unwind" fn counted_voices(_: *mut c_void, _: u32, cost: *mut f64, _: *mut *const VoiceNote, n: *mut u32) -> u32 {
        call(0);
        // SAFETY: the run's places to write.
        unsafe { (*cost, *n) = (2.0, 0) };
        if HELD.with(Cell::get) {
            30
        } else {
            0
        }
    }
    extern "C-unwind" fn counted_importance(_: *mut c_void, s: u32, lists: *mut *const crate::bindings::oscairn_voice_budget_importance_t) -> u32 {
        call(1);
        thread_local!(static LIST: crate::bindings::oscairn_voice_budget_importance_t = {
            // SAFETY: a plain C struct, all zeros a valid value.
            let mut l: crate::bindings::oscairn_voice_budget_importance_t = unsafe { std::mem::zeroed() };
            (l.context, l.voices, l.count, l.weight) = (SELECTED, 30, 16, 30.0);
            for (i, v) in l.least.iter_mut().enumerate() {
                (v.tier, v.age_ms, v.level_db, v.weight) = (1, 100 * i as u16, -20.0 - i as f32, 1.0);
            }
            l
        });
        if !HELD.with(Cell::get) || s >= 4 {
            return 0;
        }
        // SAFETY: the run's place to write; the list lives as long as the thread.
        LIST.with(|l| unsafe { *lists = l });
        1
    }
    extern "C-unwind" fn counted_waited(_: *mut c_void, _: u32, cpu: *mut f32) -> f32 {
        call(2);
        // SAFETY: the run's place to write.
        unsafe { *cpu = 20.0 };
        5.0
    }
    extern "C-unwind" fn counted_limits(_: *mut c_void, _: u32, _: u32, _: *const VoiceContext, _: u32) {
        call(3);
    }
    extern "C-unwind" fn counted_took(_: *mut c_void, _: u32) -> f64 {
        call(4);
        30.0
    }

    #[test]
    fn cost_budget() {
        const STEPS: usize = 8;
        let w = World { sent: Vec::new(), clock: Cell::new(1_000_000), sorted: Cell::new(true) };
        let activity: [Activity; STEPS] = std::array::from_fn(|_| Activity::default());
        for a in &activity {
            a.rest.set(-1.0);
            a.per_note.set(-1.0);
            a.per_note_scale.set(1.0);
        }
        let zones = Zones::default();
        let routes: [*mut NoteRoute; STEPS] = std::array::from_fn(|_| rust_core_route_new(1, 1, 64));
        let sources: [oscairn_source; STEPS] = std::array::from_fn(|s| oscairn_source {
            route: routes[s],
            zones: &zones,
            peers: std::ptr::null(),
            peer_count: 0,
            channel: -1,
            draining: false,
            from: -1,
        });
        let steps: [oscairn_step; STEPS] = std::array::from_fn(|s| oscairn_step {
            activity: std::ptr::from_ref(&activity[s]).cast_mut(),
            sources: &sources[s],
            source_count: 1,
            contexts: std::ptr::null(),
            context_count: 0,
            lane: s as u32,
            in_process: false,
            late_lane: false,
            next: std::ptr::null(),
            next_count: 0,
            host: std::ptr::null::<u8>().wrapping_add(s + 1).cast(),
            id: s as u32,
            harmony: -1,
            lane_routes: std::ptr::null(),
            lane_route_count: 0,
            lanes_in: false,
            may_rest: false,
        });
        let outs: [oscairn_audio_route; STEPS] = std::array::from_fn(|s| oscairn_audio_route { source: s as i32, from: 0, to: 0, gain: 1.0, live: [1, 0, 0, 0] });
        let audio_steps: [oscairn_audio_step; STEPS] = std::array::from_fn(|s| oscairn_audio_step {
            host: std::ptr::null::<u8>().wrapping_add(s + 1).cast(),
            inputs: 0,
            outputs: 2,
            metered: 2,
            peaks: std::ptr::null_mut(),
            activity: std::ptr::null_mut(),
            routes: std::ptr::null(),
            route_count: 0,
            buses: std::ptr::null(),
            bus_count: 0,
        });
        let plugins = oscairn_plugins {
            context: std::ptr::from_ref(&w).cast_mut().cast(),
            sent: Some(sent),
            start: Some(play),
            render: Some(play),
            finish: Some(always),
            late: Some(never),
            panic: Some(nothing),
            kept: Some(always),
            was_reset: Some(never),
            asleep: Some(never),
            own_voices: Some(always),
            honors_volume: Some(never),
            missed: Some(zero),
            took: Some(counted_took),
            voices: Some(counted_voices),
            importance: Some(counted_importance),
            set_limits: Some(counted_limits),
            sound: Some(sound),
            parameters: Some(parameters),
            listen: Some(listen),
            now: Some(now),
            deadline: Some(deadline),
            helpers: Some(helpers),
            rest: Some(never_rest),
            waited: Some(counted_waited),
        };
        let mut budgeted = [false; STEPS];
        // SAFETY: arrays that outlive the run; its notes and audio freed after it.
        let (notes, audio, run) = unsafe {
            let notes = rust_core_notes_new(steps.as_ptr(), STEPS as u32, STEPS as u32, budgeted.as_mut_ptr());
            let audio = rust_core_audio_new(audio_steps.as_ptr(), STEPS as u32, outs.as_ptr(), STEPS as u32, 0, 2, 128);
            let run = rust_core_run_new(notes, audio, steps.as_ptr(), budgeted.as_ptr(), STEPS as u32, [STEPS as u32].as_ptr(), 1, std::ptr::null(), 0, std::ptr::null(), 0, std::ptr::null(), 0);
            (notes, audio, run)
        };
        let (beat, live, mut out) = (Event::header(40, 0, 1001, 0, 0), [1f32; 256], [0f32; 256]);
        let (mut next_id, mut drops, mut midi, mut midi_count) = (0u32, 0u64, [NO_MIDI; 64], 0u32);
        let o = out.as_mut_ptr();
        let outputs = [o, o.wrapping_add(128)];
        let mut block = |input: &[Event]| {
            midi_count = 0;
            let b = oscairn_run_block {
                inputs: std::ptr::null(),
                ni: 0,
                outputs: outputs.as_ptr(),
                no: 2,
                frames: 128,
                fade: 48,
                events: input.as_ptr(),
                count: input.len() as u32,
                tags: std::ptr::null(),
                targets: std::ptr::null(),
                params: std::ptr::null(),
                param_count: 0,
                beat: &beat,
                panic_input: false,
                panic_notes: false,
                listening: false,
                parallel: true,
                deadlines: true,
                transport_wake: false,
                timing: Timing { budget: 800.0, period: 2666.0, deadline: 2266.0, allowance: 1333.0, cores: 3.0, quiet_after: 256, low_slack: 0.0 },
                deadline: 1_000_000_000_000,
                worth: 1e9,
                live_from: live.as_ptr(),
                live_to: live.as_ptr(),
                live_set: live.as_ptr(),
                next_id: &mut next_id,
                drops: &mut drops,
                midi: midi.as_mut_ptr(),
                midi_count: &mut midi_count,
                gone: 0,
            };
            // SAFETY: a live run and the arrays above, for the call.
            unsafe { rust_core_run_block(run, &b, &plugins) };
        };
        // Per block over `blocks` blocks: entries visited, slots read, voices ranked, then the calls (voices, importance,
        // waited, set_limits, took).
        let measure = |blocks: u32, block: &mut dyn FnMut(&[Event])| {
            crate::work::COUNTS.with(|c| c.set([0; 3]));
            CALLS.with(|c| c.set([0; 5]));
            for _ in 0..blocks {
                block(&[]);
            }
            let (work, calls) = (crate::work::COUNTS.with(Cell::get), CALLS.with(Cell::get));
            let per = |n: u64| n.div_ceil(u64::from(blocks));
            [per(work[0]), per(work[1]), per(work[2]), per(calls[0]), per(calls[1]), per(calls[2]), per(calls[3]), per(calls[4])]
        };
        for _ in 0..100 {
            block(&[]);
        }
        let rest = measure(200, &mut block);
        HELD.with(|h| h.set(true));
        for k in 0..30i16 {
            block(&[Event::note(true, 40 + k, 0.8, 0, 0, 0)]);
        }
        for _ in 0..100 {
            block(&[]);
        }
        let held = measure(200, &mut block);
        let gave: u64 = activity.iter().map(|a| a.stolen.load(Relaxed) + a.stolen_for_device.load(Relaxed) + a.hard_chokes.load(Relaxed)).sum();
        // SAFETY: made above, freed once, the run before its notes and audio.
        unsafe {
            rust_core_run_free(run);
            rust_core_audio_free(audio);
            rust_core_notes_free(notes);
            for r in routes {
                rust_core_route_free(r);
            }
        }
        let names = ["entries", "slots", "ranked", "voices calls", "importance calls", "waited calls", "set_limits calls", "took calls"];
        // The budgets per block (docs/developer-guide.md): raise one only on purpose, saying why in the commit.
        const REST: [u64; 8] = [136, 0, 0, 16, 8, 0, 0, 8];
        const HELD_BUDGET: [u64; 8] = [232, 0, 0, 16, 8, 0, 0, 8];
        println!("cost per block at rest {rest:?}, held {held:?} ({names:?}); voices given up {gave}");
        assert_eq!(gave, 0, "the budget gave nothing up: the counts are those of a budget not acting");
        for (i, name) in names.iter().enumerate() {
            assert!(rest[i] <= REST[i], "at rest, {name} per block: {} over its budget {}", rest[i], REST[i]);
            assert!(held[i] <= HELD_BUDGET[i], "keys held, {name} per block: {} over its budget {}", held[i], HELD_BUDGET[i]);
        }
    }
    extern "C-unwind" fn never_rest(_: *mut c_void, _: u32, _: u32) -> bool {
        false
    }

    // harmony.cpp: what held keys read as. Chord types as oscairn-clap/harmony.h numbers them.
    const MAJOR: u8 = 1;
    const MINOR: u8 = 2;
    const DIMINISHED: u8 = 3;
    const AUGMENTED: u8 = 4;
    const SUS2: u8 = 5;
    const SUS4: u8 = 6;
    const POWER: u8 = 7;
    const MAJOR6: u8 = 8;
    const MINOR6: u8 = 9;
    const DOMINANT7: u8 = 10;
    const MAJOR7: u8 = 11;
    const MINOR7: u8 = 12;
    const MINOR_MAJOR7: u8 = 13;
    const HALF_DIMINISHED7: u8 = 14;
    const DIMINISHED7: u8 = 15;
    const AUGMENTED7: u8 = 16;
    const DOMINANT7_SUS4: u8 = 17;
    const ADD9: u8 = 18;
    const MINOR_ADD9: u8 = 19;
    const DOMINANT9: u8 = 20;
    const MAJOR9: u8 = 21;
    const MINOR9: u8 = 22;

    #[test]
    fn held_keys_read_as_their_chord_with_the_bass_first() {
        let cases: [(&[usize], u8, u8, u8, &str); 34] = [
            (&[60, 64, 67], 0, MAJOR, 0, "C major"),
            (&[64, 67, 72], 0, MAJOR, 4, "C major, first inversion"),
            (&[55, 60, 64], 0, MAJOR, 7, "C major, second inversion"),
            (&[36, 52, 67, 72, 76], 0, MAJOR, 0, "C major spread and doubled"),
            (&[57, 60, 64], 9, MINOR, 9, "A minor"),
            (&[60, 64, 69], 9, MINOR, 0, "A minor, first inversion"),
            (&[59, 62, 65], 11, DIMINISHED, 11, "B diminished"),
            (&[60, 64, 68], 0, AUGMENTED, 0, "C augmented, on its bass"),
            (&[64, 68, 72], 4, AUGMENTED, 4, "E augmented: the bass names the symmetric chord"),
            (&[60, 62, 67], 0, SUS2, 0, "Csus2"),
            (&[55, 60, 62], 7, SUS4, 7, "Gsus4, the same notes on G"),
            (&[48, 55, 60], 0, POWER, 0, "C5"),
            (&[60, 64, 67, 69], 0, MAJOR6, 0, "C6"),
            (&[57, 60, 64, 67], 9, MINOR7, 9, "Am7, the same notes on A"),
            (&[60, 63, 67, 69], 0, MINOR6, 0, "Cm6"),
            (&[55, 59, 62, 65], 7, DOMINANT7, 7, "G7"),
            (&[59, 62, 65, 67], 7, DOMINANT7, 11, "G7, first inversion"),
            (&[53, 55, 59, 62], 7, DOMINANT7, 5, "G7, third inversion"),
            (&[60, 64, 67, 71], 0, MAJOR7, 0, "Cmaj7"),
            (&[62, 65, 69, 72], 2, MINOR7, 2, "Dm7"),
            (&[60, 63, 67, 71], 0, MINOR_MAJOR7, 0, "Cm(maj7)"),
            (&[59, 62, 65, 69], 11, HALF_DIMINISHED7, 11, "Bm7b5"),
            (&[59, 62, 65, 68], 11, DIMINISHED7, 11, "Bdim7"),
            (&[62, 65, 68, 71], 2, DIMINISHED7, 2, "Ddim7, the same notes on D"),
            (&[60, 64, 68, 70], 0, AUGMENTED7, 0, "C7#5"),
            (&[55, 60, 62, 65], 7, DOMINANT7_SUS4, 7, "G7sus4"),
            (&[60, 62, 64, 67], 0, ADD9, 0, "Cadd9"),
            (&[60, 62, 63, 67], 0, MINOR_ADD9, 0, "Cm(add9)"),
            (&[48, 52, 58, 62, 67], 0, DOMINANT9, 0, "C9"),
            (&[48, 52, 59, 62, 67], 0, MAJOR9, 0, "Cmaj9"),
            (&[48, 51, 58, 62, 67], 0, MINOR9, 0, "Cm9"),
            (&[60], 0, 0, 0, "one key"),
            (&[62, 74], 0, 0, 2, "an octave"),
            (&[60, 61, 62], 0, 0, 0, "a cluster"),
        ];
        for (keys, root, kind, bass, name) in cases.iter().copied().chain([(&[][..], 0, 0, 0, "no keys")]) {
            let mut h = Harmony::default();
            for k in keys {
                h.held[k / 64] |= 1 << (k % 64);
            }
            recognize(&mut h);
            assert!((h.chord_root, h.chord_type, h.chord_bass) == (root, kind, bass), "{name}: root {}, type {}, bass {}", h.chord_root, h.chord_type, h.chord_bass);
        }
    }
}
