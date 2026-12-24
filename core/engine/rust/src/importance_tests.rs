// SPDX-License-Identifier: AGPL-3.0-or-later
//! core_importance.cpp (RFC 0046): voice importance across parts, the owner's scenario, driven through the core's C interface with the
//! plugins modeled (no clock): a block's time is the sum of the voices it sounds. The plugins give their voices up through the SDK's own
//! order (oscairn-plugin's voices.rs, the Rust counterpart of voice-budget-plugin.hpp: `victim` within the limits the core sets,
//! `Importance` for the report draft 2 adds), as an engine built on it does.
//!
//! A piano part with 30 notes under the sustain pedal (struck one a block, older ones quieter as a piano's decay) and an expensive lead
//! holding two keys, in every placement: a worker per plugin, a chain each (to the budget the same: a lane each), a pool with both in one
//! worker or apart, one instance shared by both parts, and in the engine's process.
//!   - Same thread (pool together, shared, in process): the lane over its time gives up the piano's oldest, quietest pedaled voices, as
//!     many as the lane's excess and no more (within a voice or two), the lead none.
//!   - Apart, the device out of core time (the lanes' total past it): the same, from the piano's lane.
//!   - Apart, the lead's own lane over its time: the lead gives up its own released voices; the piano, on another lane, loses nothing.
//!   - The piano without the report (draft 1, the host's notes): the same order from what the host knows of its notes.
//!   - Held 2,000 blocks with a new piano note every 25: no flapping, the lead never touched, no part silent, and the plugins keep to the
//!     caps they are given (no importance_mismatch).
//!   - The unit's take (keys never let go under the pedal, the lane near 80 % of its limit; pool, and chain heavy): no voice given up
//!     while the lane is within its limit; after a real overload the limit comes back and new keys sound.
#![allow(unsafe_code, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::too_many_lines, clippy::cast_possible_truncation)]
use crate::budget::Activity;
use crate::guard_tests::{finish, from, keys_of, note, FRAMES, MAX_PROCESS_EVENTS};
use crate::notes::Timing;
use crate::route::{Zone, Zones};
use crate::*;
use clap_sys::events::{
    clap_event_header, clap_event_midi, clap_event_note, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_END, CLAP_EVENT_NOTE_OFF,
    CLAP_EVENT_NOTE_ON,
};
use oscairn_plugin::voices::{victim, Candidate, Importance, Limits};
use oscairn_plugin::{VoiceContext, VoiceImportance};
use std::sync::atomic::Ordering::Relaxed;

const BLOCK_MS: f64 = FRAMES as f64 * 1000.0 / 48000.0;
const SELECTED: u32 = u32::MAX; // OSCAIRN_VOICE_BUDGET_SELECTED
const MAX_CONTEXTS: usize = 16; // OSCAIRN_VOICE_BUDGET_MAX_CONTEXTS

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Plugin,
    Chain,
    PoolTogether,
    PoolApart,
    Shared,
    InProcess,
}
fn name(m: Mode) -> &'static str {
    match m {
        Mode::Plugin => "a worker per plugin",
        Mode::Chain => "chain",
        Mode::PoolTogether => "pool, one worker",
        Mode::PoolApart => "pool, apart",
        Mode::Shared => "one shared instance",
        Mode::InProcess => "in process",
    }
}
fn apart(m: Mode) -> bool {
    matches!(m, Mode::Plugin | Mode::Chain | Mode::PoolApart)
}

#[derive(Clone)]
struct Setup {
    mode: Mode,
    piano_us: f32,
    lead_us: f32, // a voice's cost a block
    lead_keys: u32, // held; with lead_released more struck and let go
    lead_released: u32,
    allowance: f32,
    budget: f32,
    cores: f32,
    piano_reports: bool,
    blocks: u32,
    new_every: u32, // a new piano note every new_every blocks from 100 on (0: none)
    // The unit's take: the lane's time at rest (its other plugins' too), a piano note's weight (the Sampler's layers), keys never let go
    // under the pedal, key assign Single (a re-struck key ends its earlier note), the instance's voices (past them it cuts its oldest),
    // the piano's notes by block (the default 30 when empty), and blocks where a piano voice costs busy_us (a real overload).
    rest_us: f32,
    piano_weight: f32,
    piano_held: bool,
    single: bool,
    pool: u32,
    notes: Vec<(u32, i16)>,
    busy_from: u32,
    busy_to: u32,
    busy_us: f32,
}
impl Default for Setup {
    fn default() -> Self {
        Setup {
            mode: Mode::PoolTogether,
            piano_us: 20.0,
            lead_us: 300.0,
            lead_keys: 2,
            lead_released: 0,
            allowance: 1333.33,
            budget: -1.0,
            cores: 3.0,
            piano_reports: true,
            blocks: 400,
            new_every: 0,
            rest_us: 10.0,
            piano_weight: 1.0,
            piano_held: false,
            single: false,
            pool: 128,
            notes: Vec::new(),
            busy_from: 0,
            busy_to: 0,
            busy_us: 0.0,
        }
    }
}
#[derive(Default)]
struct Seen {
    piano_lost: u32,
    lead_lost: u32,
    piano_left: u32,
    lead_left: u32,
    lead_held_left: u32,
    oldest_first: bool,
    fewest_piano: u32,
    fewest_lead: u32,
    mismatch: u64,
    decisions_late: u64,
    excess_voices: f32,
    missing_voices: f32,
    lost_within: u32,
    piano_end: u32,
    lane_max: f32,
}

// A modeled instance: its voices, each a note's; its contexts (a channel each); the sustain pedal by channel.
#[derive(Clone, Copy, Default)]
struct Voice {
    on: bool,
    held: bool,
    pedaled: bool,
    id: i32,
    channel: i16,
    key: i16,
    db: f32,
    born: u32,
    order: u64,
}
struct Instance {
    channels: Vec<i16>,
    ids: Vec<u32>, // its contexts: a part's channel and sound ID each (SELECTED alone)
    reports: bool,
    own_voices: bool,
    weight: f32, // a lead voice's cost against a piano voice's, which a shared instance reports
    piano_weight: f32,
    single: bool,
    pool: u32,
    voices: Vec<Voice>,
    pedal: [bool; 16],
    started: u64,
    limits: Limits,
    importance: Importance,
    ends: Vec<Event>,
}
impl Instance {
    fn new(channels: Vec<i16>, ids: Vec<u32>) -> Instance {
        Instance {
            channels,
            ids,
            reports: true,
            own_voices: true,
            weight: 1.0,
            piano_weight: 1.0,
            single: false,
            pool: 128,
            voices: vec![Voice::default(); 128],
            pedal: [false; 16],
            started: 0,
            limits: Limits::default(),
            importance: Importance::default(),
            ends: Vec::new(),
        }
    }
    fn context(&self, channel: i16) -> u32 {
        self.channels.iter().position(|&c| c == channel).map_or(SELECTED, |c| self.ids[c])
    }
    fn level(&self, v: &Voice, block: u32) -> f32 {
        v.db - if v.channel == 0 { 6.0 * (block - v.born) as f32 * BLOCK_MS as f32 / 1000.0 } else { 0.0 } // a piano decays 6 dB a second
    }
    fn candidate(&self, v: &Voice, block: u32) -> Candidate {
        Candidate {
            context: self.context(v.channel),
            selected: true,
            held: v.held,
            ending: false,
            mono: false,
            loudness: 10f64.powf(f64::from(self.level(v, block)) / 20.0),
            age: v.order,
            pedaled: v.pedaled,
            age_ms: f64::from(block - v.born) * BLOCK_MS,
            weight: if v.channel != 0 { self.weight } else { self.piano_weight },
        }
    }
    fn candidates(&self, block: u32) -> Vec<Option<Candidate>> {
        self.voices.iter().map(|v| v.on.then(|| self.candidate(v, block))).collect()
    }
    fn sounding(&self, channel: Option<i16>) -> u32 {
        self.voices.iter().filter(|v| v.on && channel.is_none_or(|c| v.channel == c)).count() as u32
    }
    fn end(&mut self, i: usize) {
        let v = &mut self.voices[i];
        let header = clap_event_header { size: size_of::<clap_event_note>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_NOTE_END, flags: 0 };
        self.ends.push(from(&clap_event_note { header, note_id: v.id, port_index: 0, channel: v.channel, key: v.key, velocity: 0.0 }));
        v.on = false;
    }
    /// victim() over every voice, within one context (`only`) or the instance.
    fn victim(&self, block: u32, incoming: Option<u32>, only: Option<u32>) -> Option<usize> {
        victim(&self.candidates(block), &self.limits, incoming, only)
    }
    fn give_up(&mut self, i: usize, lost: &mut Vec<Voice>) {
        lost.push(self.voices[i]);
        self.end(i);
    }
    fn keep_within(&mut self, block: u32, lost: &mut Vec<Voice>) {
        for c in 0..self.channels.len() {
            let l = self.limits.of(self.ids[c], true).limit;
            while l != 0 && self.sounding(Some(self.channels[c])) > l {
                let Some(i) = self.victim(block, None, Some(self.ids[c])) else { break };
                self.give_up(i, lost);
            }
        }
        while self.limits.limit != 0 && self.sounding(None) > self.limits.limit {
            let Some(i) = self.victim(block, None, None) else { break };
            self.give_up(i, lost);
        }
    }
    fn play(&mut self, e: &Event, block: u32, lost: &mut Vec<Voice>) {
        // SAFETY: an event is 64 bytes, every struct read here fits in them.
        let h: clap_event_header = unsafe { std::ptr::read_unaligned(e.0.as_ptr().cast()) };
        if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
            return;
        }
        if h.type_ == CLAP_EVENT_MIDI {
            // SAFETY: as above.
            let m: clap_event_midi = unsafe { std::ptr::read_unaligned(e.0.as_ptr().cast()) };
            if m.data[0] & 0xf0 == 0xb0 && m.data[1] == 64 {
                let c = usize::from(m.data[0] & 15);
                self.pedal[c] = m.data[2] >= 64;
                if !self.pedal[c] {
                    self.voices.iter_mut().filter(|v| v.on && v.channel == c as i16 && v.pedaled).for_each(|v| v.pedaled = false);
                }
            }
            return;
        }
        if h.size as usize != size_of::<clap_event_note>() {
            return;
        }
        // SAFETY: as above.
        let n: clap_event_note = unsafe { std::ptr::read_unaligned(e.0.as_ptr().cast()) };
        if h.type_ == CLAP_EVENT_NOTE_ON {
            let id = self.context(n.channel);
            if self.single {
                for i in 0..self.voices.len() {
                    if self.voices[i].on && self.voices[i].channel == n.channel && self.voices[i].key == n.key {
                        self.end(i); // key assign Single: its own ending
                    }
                }
            }
            let own = self.limits.of(id, true).limit;
            if own != 0 && self.sounding(Some(n.channel)) >= own {
                if let Some(i) = self.victim(block, Some(id), Some(id)) {
                    self.give_up(i, lost);
                }
            }
            if self.limits.limit != 0 && self.sounding(None) >= self.limits.limit {
                if let Some(i) = self.victim(block, Some(id), None) {
                    self.give_up(i, lost);
                }
            }
            if self.sounding(None) >= self.pool {
                // its pool full: its own cut
                let oldest = (0..self.voices.len()).filter(|&i| self.voices[i].on).min_by_key(|&i| self.voices[i].order);
                if let Some(i) = oldest {
                    self.end(i);
                }
            }
            self.started += 1;
            let voice = Voice {
                on: true,
                held: true,
                pedaled: false,
                id: n.note_id,
                channel: n.channel,
                key: n.key,
                db: (20.0 * n.velocity.max(1e-3).log10()) as f32,
                born: block,
                order: self.started,
            };
            if let Some(v) = self.voices.iter_mut().find(|v| !v.on) {
                *v = voice;
            }
            return;
        }
        for i in 0..self.voices.len() {
            let v = self.voices[i];
            if v.on && v.id == n.note_id && v.key == n.key && v.channel == n.channel {
                if h.type_ == CLAP_EVENT_NOTE_OFF && v.held {
                    let pedaled = self.pedal[v.channel as usize];
                    let v = &mut self.voices[i];
                    (v.held, v.pedaled) = (false, pedaled);
                    if !pedaled {
                        v.db -= 40.0; // a release: soon gone
                    }
                }
                if h.type_ == CLAP_EVENT_NOTE_CHOKE {
                    self.give_up(i, lost);
                }
            }
        }
    }
}

fn run(setup: &Setup) -> Seen {
    let shared = setup.mode == Mode::Shared;
    let in_process = setup.mode == Mode::InProcess;
    // Steps: the piano's and the lead's instance, or one for both. Part 1 the piano (priority 5), part 2 the lead (10).
    let step_count = if shared { 1 } else { 2 };
    let act: Vec<Activity> = (0..step_count + if shared { 2 } else { 0 }).map(|_| Activity::default()).collect();
    let ptr = |i: usize| std::ptr::from_ref(&act[i]).cast_mut();
    let zones: Vec<Zones> = (0..2u32)
        .map(|p| {
            let mut z = Zones::default();
            z.zones[0] = Zone {
                low_key: 0,
                high_key: 127,
                low_velocity: 0.0,
                high_velocity: 1.0,
                channels: 1 << p,
                curve: 1.0,
                sources: !0,
                max_notes: 128,
                part: p + 1,
                reserve: 0,
                priority: if p == 1 { 10 } else { 5 },
                ..Zone::default()
            };
            z.count = 1;
            z
        })
        .collect();
    // SAFETY: the calls below follow engine_core.h: one at a time, every pointer live for the notes' life.
    unsafe {
        let routes = [rust_core_route_new(1, 1, 256), rust_core_route_new(1, 1, 256)];
        let sources: Vec<oscairn_source> = (0..2)
            .map(|p| oscairn_source { route: routes[p], zones: &zones[p], peers: std::ptr::null(), peer_count: 0, channel: if shared { p as i16 } else { -1 }, draining: false, from: -1 })
            .collect();
        let contexts = [oscairn_context { channel: 0, activity: ptr(1), id: 7 }, oscairn_context { channel: 1, activity: ptr(2 % act.len()), id: 8 }];
        let step = |activity, sources: *const oscairn_source, source_count, contexts: *const oscairn_context, context_count, lane, in_process| oscairn_step {
            activity,
            sources,
            source_count,
            contexts,
            context_count,
            lane,
            in_process,
            late_lane: false,
            next: std::ptr::null(),
            next_count: 0,
            host: std::ptr::null(),
            id: 0,
            harmony: 0,
            lane_routes: std::ptr::null(),
            lane_route_count: 0,
            lanes_in: false,
            may_rest: false,
        };
        let mut inst: Vec<Instance> = Vec::new();
        let steps: Vec<oscairn_step> = if shared {
            let mut x = Instance::new(vec![0, 1], vec![7, 8]);
            x.weight = setup.lead_us / setup.piano_us;
            inst.push(x);
            vec![step(ptr(0), sources.as_ptr(), 2, contexts.as_ptr(), 2, 0, false)]
        } else {
            (0..2)
                .map(|p| {
                    inst.push(Instance::new(vec![p as i16], vec![SELECTED]));
                    step(ptr(p), &sources[p], 1, std::ptr::null(), 0, if apart(setup.mode) { p as u32 } else { 0 }, in_process)
                })
                .collect()
        };
        if !setup.piano_reports && !shared {
            (inst[0].reports, inst[0].own_voices) = (false, false);
        }
        (inst[0].piano_weight, inst[0].single, inst[0].pool) = (setup.piano_weight, setup.single, setup.pool);
        let lane_limit = 0.8 * if in_process { 2266.67 } else { setup.allowance };
        let mut lane_times = vec![0f32; setup.blocks as usize];
        let mut flags = [false; 8];
        let notes = rust_core_notes_new(steps.as_ptr(), step_count as u32, if apart(setup.mode) { 2 } else { 1 }, flags.as_mut_ptr());
        let timing = Timing { budget: setup.budget, period: 2666.67, deadline: 2266.67, allowance: setup.allowance, cores: setup.cores, quiet_after: 96000, low_slack: 0.0 };
        let mut merged = vec![Event::default(); MAX_PROCESS_EVENTS];
        let mut id = 0u32;
        let mut seen = Seen { oldest_first: true, fewest_piano: u32::MAX, fewest_lead: u32::MAX, ..Seen::default() };
        let mut lost: Vec<Voice> = Vec::new();
        let (mut excess, mut missing) = (0f32, 0f32); // the voices' cost past what the rule allows, at the first decision
        let mut before = [0f32; 2];
        for b in 0..setup.blocks {
            rust_core_notes_begin(notes, &timing);
            // The player: the pedal down on the piano's channel; 30 piano notes, struck and let go, one a block, softer as they go; the
            // lead's keys held from block 40; later a new piano note now and then.
            let (mut input, mut src): (Vec<Event>, Vec<i16>) = (Vec::new(), Vec::new());
            let mut add = |kind: u16, channel: i16, key: i16, velocity: f64| {
                input.push(note(kind, key, channel, velocity));
                src.push(channel);
            };
            let mut pedal = None;
            if b == 0 {
                let header = clap_event_header { size: size_of::<clap_event_midi>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_MIDI, flags: 0 };
                pedal = Some(from(&clap_event_midi { header, port_index: 0, data: [0xb0, 64, 127] }));
            }
            for &(at, k) in &setup.notes {
                if at == b {
                    add(CLAP_EVENT_NOTE_ON, 0, k, 0.6);
                    if !setup.piano_held {
                        add(CLAP_EVENT_NOTE_OFF, 0, k, 0.0);
                    }
                }
            }
            if setup.notes.is_empty() && (1..=30).contains(&b) {
                add(CLAP_EVENT_NOTE_ON, 0, 30 + b as i16, 0.9);
                add(CLAP_EVENT_NOTE_OFF, 0, 30 + b as i16, 0.0);
            }
            // The lead's struck and let go notes come first: one struck after the held keys is protected at its note-on (RFC 0046's
            // 50 ms), so a held key would give way to it.
            if b >= 40 && b < 40 + setup.lead_released {
                add(CLAP_EVENT_NOTE_ON, 1, 90 + b as i16, 0.8);
                add(CLAP_EVENT_NOTE_OFF, 1, 90 + b as i16, 0.0);
            }
            if b >= 40 + setup.lead_released && b < 40 + setup.lead_released + setup.lead_keys {
                add(CLAP_EVENT_NOTE_ON, 1, 80 + (b - 40) as i16, 0.8);
            }
            if setup.new_every != 0 && b >= 100 && b % setup.new_every == 0 {
                let k = 70 + (b / setup.new_every % 10) as i16;
                add(CLAP_EVENT_NOTE_ON, 0, k, 0.9);
                add(CLAP_EVENT_NOTE_OFF, 0, k, 0.0);
            }
            if let Some(p) = pedal {
                input.insert(0, p);
                src.insert(0, 0);
            }
            let mut lanes = [0f32; 2];
            for s in 0..step_count {
                let n_keys: Vec<usize> = (0..input.len()).filter(|&i| shared || src[i] == s as i16).collect();
                let mine: Vec<Event> = n_keys.iter().map(|&i| input[i]).collect(); // the keys point into it
                let mut keys = keys_of(&mine, &n_keys.iter().map(|&i| if shared { src[i] } else { 0 }).collect::<Vec<_>>());
                for (k, &i) in keys.iter_mut().zip(&n_keys) {
                    k.order = i as u32;
                }
                let mut overflow = false;
                let n = rust_core_notes_route(
                    notes,
                    s as u32,
                    keys.as_mut_ptr(),
                    keys.len() as u32,
                    FRAMES,
                    &mut id,
                    merged.as_mut_ptr(),
                    merged.len() as u32,
                    std::ptr::null_mut(),
                    &mut overflow,
                );
                // The limits the core gives it, once its notes are routed, before its block (run.rs: prepare, then limit_voices).
                let x = &mut inst[s];
                let mut ctx = [0u32; 2];
                if x.own_voices {
                    let limit = rust_core_notes_voice_limit(notes, s as u32, x.sounding(None), ctx.as_mut_ptr(), if shared { 2 } else { 0 });
                    act[s].voice_limit.store(limit, Relaxed);
                    let c: Vec<VoiceContext> = (0..x.channels.len())
                        .map(|k| VoiceContext { context: x.ids[k], limit: if shared { ctx[k] } else { 0 }, reserve: 0, priority: if x.channels[k] != 0 { 10 } else { 5 }, flags: 0 })
                        .collect();
                    x.limits.set(limit, &c);
                }
                x.ends.clear();
                if x.own_voices {
                    x.keep_within(b, &mut lost);
                }
                for e in &merged[..n as usize] {
                    x.play(e, b, &mut lost);
                }
                // Its block: each voice's cost; its report.
                let piano_us = if b >= setup.busy_from && b < setup.busy_to { setup.busy_us } else { setup.piano_us };
                let mut took = if s == 0 || shared { setup.rest_us } else { 10.0 };
                for v in x.voices.iter().filter(|v| v.on) {
                    took += if v.channel == 0 { piano_us } else { setup.lead_us };
                }
                lanes[if apart(setup.mode) { s } else { 0 }] += took;
                let c = x.candidates(b);
                x.importance.list(&c, &x.limits);
                let mut lists = [VoiceImportance::default(); MAX_CONTEXTS];
                let listed = if x.reports { x.importance.write(&mut lists) } else { 0 };
                let ids = [7u32, 8];
                let mut f = finish(took, x.own_voices, true, false, x.sounding(None), 0.0);
                f.sent = x.ends.as_ptr();
                f.sent_count = x.ends.len() as u32;
                f.importance = lists.as_ptr().cast();
                f.importance_count = listed as u32;
                f.contexts = ids.as_ptr();
                f.context_count = if shared { 2 } else { 0 };
                rust_core_notes_finish(notes, s as u32, &f);
            }
            // Who went: the piano's notes struck earlier must have gone before any struck later (oldest, quietest first).
            for v in &lost {
                if v.channel == 0 {
                    seen.piano_lost += 1;
                    if b < 100 && inst[0].voices.iter().any(|w| w.on && w.channel == 0 && w.born < v.born) {
                        seen.oldest_first = false;
                    }
                } else {
                    seen.lead_lost += 1;
                }
            }
            if !lost.is_empty() && b >= 100 {
                seen.decisions_late += lost.len() as u64;
            }
            // Given up while every lane kept within its limit in the 16 blocks before (the measurements' lag included).
            let recent = (b.saturating_sub(16)..b).map(|k| lane_times[k as usize]).fold(0f32, f32::max);
            if recent <= lane_limit {
                seen.lost_within += lost.iter().filter(|v| v.channel == 0).count() as u32;
            }
            lane_times[b as usize] = lanes[0].max(lanes[1]);
            seen.lane_max = seen.lane_max.max(lane_times[b as usize]);
            // The excess: the busiest lane past its soft limit in the block before the first voice went (a plugin gives voices up at the
            // start of its block, so this block already has fewer). Past the lane's limit is what is missing; the rule takes down to its
            // soft limit (85 %), so fades have time: at least the one, at most the other (one cost per voice for a shared instance's
            // voices undercounts the piano's).
            if !lost.is_empty() && excess == 0.0 {
                let total = before.iter().copied().fold(0f32, f32::max);
                excess = ((total - 0.85 * lane_limit) / setup.piano_us).max(0.0);
                missing = ((total - lane_limit) / setup.piano_us).max(0.0);
            }
            before = lanes;
            lost.clear();
            rust_core_notes_end(notes, 2000.0);
            let piano: u32 = inst.iter().map(|x| x.sounding(Some(0))).sum();
            let lead: u32 = inst.iter().map(|x| x.sounding(Some(1))).sum();
            if b >= 45 {
                seen.fewest_piano = seen.fewest_piano.min(piano);
                seen.fewest_lead = seen.fewest_lead.min(lead);
            }
        }
        seen.piano_end = inst[0].sounding(Some(0));
        for x in &inst {
            seen.piano_left += x.sounding(Some(0));
            seen.lead_left += x.sounding(Some(1));
            seen.lead_held_left += x.voices.iter().filter(|v| v.on && v.channel == 1 && v.held).count() as u32;
        }
        seen.mismatch = act.iter().map(|a| a.importance_mismatch.load(Relaxed)).sum();
        (seen.excess_voices, seen.missing_voices) = (excess, missing);
        rust_core_notes_free(notes);
        routes.into_iter().for_each(|r| rust_core_route_free(r));
        seen
    }
}
fn row(placement: &str, what: &str, s: &Seen) {
    eprintln!("{placement:<22} {what:<28} {:>6} {:>6} {:>6} {:>6}", s.piano_lost, s.lead_lost, s.piano_left, s.lead_left);
}

const MODES: [Mode; 6] = [Mode::Plugin, Mode::Chain, Mode::PoolTogether, Mode::PoolApart, Mode::Shared, Mode::InProcess];

/// The device out of core time (the lanes' total past it), and the lead's own lane over its time, in the placements with a lane each.
#[test]
fn apart_the_piano_gives_for_the_total_and_the_lead_for_its_own_lane() {
    for m in MODES.into_iter().filter(|&m| apart(m)) {
        let n = name(m);
        let s = Setup { mode: m, ..Setup::default() };
        // The device out of core time: one core's budget, the lanes each within their own.
        let d = Setup { allowance: 2000.0, budget: 1500.0, cores: 1.0, piano_us: 40.0, lead_us: 400.0, ..s.clone() };
        let r = run(&d);
        row(n, "device out of core time", &r);
        assert!(r.lead_lost == 0 && r.lead_held_left == 2, "{n}: the lead keeps both keys for the lanes' total");
        assert!(r.piano_lost >= 1 && r.piano_left >= 1, "{n}: the piano's voices go for the total, never all: {}", r.piano_lost);
        assert!(r.oldest_first, "{n}: the piano's oldest, quietest voices first");
        // The lead's own lane over its time: only the lead's engine can free it.
        let o = Setup { lead_keys: 2, lead_released: 3, lead_us: 300.0, ..s };
        let q = run(&o);
        row(n, "lead's own lane over", &q);
        assert_eq!(q.piano_lost, 0, "{n}: the piano, on another lane, loses nothing for the lead's lane");
        assert!(q.lead_held_left == 2 && q.lead_lost >= 1, "{n}: the lead gives up its own released voices, keeps its held keys");
    }
}

/// Same thread over (pool together, shared, in process): as many of the piano's voices as the lane's excess, no more.
#[test]
fn on_one_thread_the_piano_gives_as_many_voices_as_the_excess() {
    for m in MODES.into_iter().filter(|&m| !apart(m)) {
        let n = name(m);
        let mut s = Setup { mode: m, ..Setup::default() };
        if m == Mode::InProcess {
            (s.piano_us, s.lead_us) = (40.0, 600.0); // the engine's process has the callback's time (80 % of the deadline)
        }
        let r = run(&s);
        row(n, "same thread over", &r);
        assert!(r.lead_lost == 0 && r.lead_held_left == 2, "{n}: the lead keeps both keys: lost {}", r.lead_lost);
        assert!(r.piano_left >= 1, "{n}: the piano keeps a voice");
        assert!(r.oldest_first, "{n}: the piano's oldest, quietest voices first");
        assert!(
            r.piano_lost as f32 <= r.excess_voices.ceil() + 2.0 && r.piano_lost as f32 + 2.0 >= r.missing_voices.floor(),
            "{n}: as many piano voices as the excess, no more: {} for {} to {}",
            r.piano_lost,
            r.missing_voices,
            r.excess_voices
        );
        assert_eq!(r.mismatch, 0, "{n}: every plugin kept to its cap");
    }
}

/// The piano without the report (draft 1): the host ranks its notes from what it knows (the pedal, the key, age).
#[test]
fn the_piano_without_the_report_goes_by_what_the_host_knows() {
    let r = run(&Setup { piano_reports: false, ..Setup::default() });
    row("pool, one worker", "piano without the report", &r);
    assert!(r.lead_lost == 0 && r.lead_held_left == 2, "without the piano's report: the lead keeps both keys");
    assert!(r.piano_lost >= 1 && r.piano_left >= 1, "without the piano's report: its pedaled notes go, never all");
}

/// No flapping: the overload held 2,000 blocks, a new piano note every 25.
#[test]
fn a_held_overload_does_not_flap() {
    let r = run(&Setup { blocks: 2000, new_every: 25, ..Setup::default() });
    row("pool, one worker", "2,000 blocks, new notes", &r);
    assert!(r.lead_lost == 0 && r.lead_held_left == 2, "held: the lead never touched");
    assert!(r.fewest_piano >= 1 && r.fewest_lead >= 2, "held: no part silent");
    assert_eq!(r.mismatch, 0, "held: every plugin kept to its cap");
    // Each new note may take one older pedaled voice; more than two given up a new note is the limit flapping.
    assert!(r.decisions_late <= 2 * ((2000 - 100) / 25), "held: no more given up than the new notes bring: {}", r.decisions_late);
}

/// The unit's take (newpool1-nolead's Notes.mid): the pedal down, 30 keys struck over 4.5 s and never let go, then a re-struck key every
/// 0.25 s (key assign Single ends its earlier note); the lane at about 80 % of its limit. A held key whose voice ended keeps its slot for
/// its release, and the budget once counted it as sounding, so the Sampler gave up 61 notes and sat at one voice with the lane at a third
/// of its limit.
#[test]
fn the_units_pedaled_piano_loses_no_voice_within_its_limit() {
    const TAKE: [(f64, i16); 62] = [
        (0.5038, 36), (0.6719, 40), (0.8427, 43), (0.9682, 47), (1.1385, 48), (1.3066, 50), (1.4348, 52), (1.6056, 55), (1.7732, 57), (1.8987, 59),
        (2.0722, 60), (2.2398, 62), (2.3680, 64), (2.5361, 65), (2.7069, 67), (2.8346, 69), (3.0027, 71), (3.1735, 72), (3.3012, 74), (3.4693, 76),
        (3.6401, 77), (3.7651, 79), (3.9359, 81), (4.1067, 83), (4.2322, 84), (4.4025, 86), (4.5733, 88), (4.7015, 89), (4.8691, 91), (5.0372, 93),
        (5.5469, 36), (5.8001, 55), (6.0108, 67), (6.2667, 79), (6.5172, 91), (6.7732, 50), (7.0242, 64), (7.2802, 76), (7.5307, 88), (7.7839, 47),
        (8.0345, 60), (8.2904, 72), (8.5415, 84), (8.7974, 40), (9.0479, 57), (9.2613, 69), (9.5118, 81), (9.7651, 93), (10.0189, 52), (10.2721, 65),
        (10.5226, 77), (10.7759, 89), (11.0291, 48), (11.2829, 62), (11.5334, 74), (11.7893, 86), (12.0399, 43), (12.2958, 59), (12.5469, 71), (12.8001, 83),
        (13.0108, 36), (13.2667, 55),
    ];
    let at = |seconds: f64| (seconds * 48000.0 / f64::from(FRAMES)) as u32;
    let u = Setup {
        lead_keys: 0,
        rest_us: 450.0,
        piano_us: 14.0,
        piano_weight: 2.0,
        piano_held: true,
        single: true,
        blocks: at(13.8),
        notes: TAKE.iter().map(|&(t, k)| (at(t), k)).collect(),
        ..Setup::default()
    };
    let r = run(&u);
    row("pool, one worker", "the unit's pedaled piano", &r);
    assert!(r.lane_max <= 1066.67, "the unit's take: the model's lane within its limit: {}", r.lane_max);
    assert_eq!(r.piano_lost, 0, "the unit's take: no voice given up with the lane within its limit");
    assert!(r.piano_end >= 28, "the unit's take: the pedaled wash kept: {} voices at the end", r.piano_end);
    // A real overload (a piano voice at 26 us for a second, the lane past its limit), then new keys every 0.25 s: the limit comes back to
    // what the lane carries, and nothing more goes while the lane is within it.
    let mut o = Setup { busy_from: at(6.0), busy_to: at(7.0), busy_us: 26.0, ..u.clone() };
    o.notes = TAKE.iter().filter(|&&(t, _)| t < 7.5).map(|&(t, k)| (at(t), k)).collect();
    (0..16).for_each(|k| o.notes.push((at(7.5 + 0.25 * f64::from(k)), 20 + k as i16)));
    let q = run(&o);
    row("pool, one worker", "the unit's piano, overload over", &q);
    assert!(q.piano_lost >= 1, "after an overload: the overload gave voices up: {}", q.piano_lost);
    assert_eq!(q.lost_within, 0, "after an overload: none given up with the lane within its limit");
    assert!(q.piano_end >= 30, "after an overload: the limit comes back, the new keys sound: {} voices at the end", q.piano_end);
    // Chain, heavy (each piano on its own lane, limit 2,000 us): a re-struck key every 0.1 s, the Sampler's 64 voices full (it cuts its
    // oldest), the lane near 1,190 us as on the unit, where the new bundle gave up 318 notes.
    const KEYS: [i16; 30] = [36, 40, 43, 47, 48, 50, 52, 55, 57, 59, 60, 62, 64, 65, 67, 69, 71, 72, 74, 76, 77, 79, 81, 83, 84, 86, 88, 89, 91, 93];
    let mut c = Setup {
        mode: Mode::Chain,
        lead_keys: 0,
        allowance: 2500.0,
        rest_us: 100.0,
        piano_us: 17.0,
        piano_weight: 2.0,
        piano_held: true,
        pool: 64,
        blocks: at(13.8),
        ..Setup::default()
    };
    (0..30).for_each(|i| c.notes.push((at(0.5 + f64::from(i) * 4.5 / 29.0), KEYS[i as usize])));
    (0..).map(|j| 5.51 + 0.1 * f64::from(j)).take_while(|&t| t < 13.5).enumerate().for_each(|(j, t)| c.notes.push((at(t), KEYS[(j * 7) % 30])));
    let h = run(&c);
    row("chain", "the unit's heavy piano", &h);
    assert!(h.lane_max <= 2000.0, "chain, heavy: the model's lane within its limit: {}", h.lane_max);
    assert_eq!(h.piano_lost, 0, "chain, heavy: no voice given up with the lane within its limit");
}
