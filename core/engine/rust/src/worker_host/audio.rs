// SPDX-License-Identifier: AGPL-3.0-or-later
//! A node's audio path (WorkerHost.cpp's process, start, finish, rest, the extra block, the carry and the replay after a
//! restart). The audio thread allocates nothing, takes no lock, touches no file and logs nothing here: every buffer is
//! made with the node.
use super::node::{Node, Param, MAX_IDS};
use super::{calls, AUDIO_THREADS, CORES, OFFLINE_NS, WORKER_REST};
use crate::bindings::{
    clap_event_transport, oscairn_voice_budget_context_t, oscairn_voice_budget_importance_t, oscairn_worker_fused as Fused, oscairn_worker_shared as Shared,
};
use crate::worker::sys;
use clap_sys::events::*;
use oscairn_clap_host::event::{Event, SysexPool, BEAT_SPACE, HARMONY_SPACE};
use oscairn_clap_sys::oscairn_voice_budget_note_t;
use std::sync::atomic::{fence, Ordering::*};

const MAX_EVENTS: u32 = crate::bindings::OSCAIRN_WORKER_MAX_EVENTS;
const MAX_OUTPUT_EVENTS: u32 = crate::bindings::OSCAIRN_WORKER_MAX_OUTPUT_EVENTS;
const MAX_VOICE_NOTES: u32 = crate::bindings::OSCAIRN_WORKER_MAX_VOICE_NOTES;
const MAX_CONTEXTS: u32 = oscairn_clap_sys::OSCAIRN_VOICE_BUDGET_MAX_CONTEXTS;
const MAX_FUSED: u32 = crate::bindings::OSCAIRN_WORKER_MAX_FUSED;
const SELECTED: u32 = oscairn_clap_sys::OSCAIRN_VOICE_BUDGET_SELECTED;
const LEAST: u32 = oscairn_clap_sys::OSCAIRN_VOICE_BUDGET_LEAST;
const TIME_FACTOR: f64 = (1i64 << 31) as f64; // CLAP_SECTIME_FACTOR, CLAP_BEATTIME_FACTOR
const MAX_VOICES: u32 = 1 << 16; // voices past it are not credible
/// The blocks in a row it could have rested, called while fewer: 0.5 s at 128 frames and 48 kHz.
const REST_HOLD: u32 = 192;
/// wheel, breath, foot, expression, the pedals: the controllers a restart replays.
const KEPT_CONTROLLERS: [u8; 7] = [1, 2, 4, 11, 64, 66, 67];

/// WorkerTiming's measurements and counters, as the face's calls number them.
const ROUND_TRIP: u32 = 0;
const COLLECT: u32 = 1;
const WAKE: u32 = 2;
const RUN: u32 = 3;
const CPU: u32 = 4;
const HANDED: u32 = 0;
const COPIED: u32 = 1;
const WAKES: u32 = 2;
const SLEEPS: u32 = 3;

/// PluginHost::GroupRoute, as the face hands it over: the source a node's pointer.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GroupRoute {
    pub source: *const Node,
    pub source_outputs: *const *const f32,
    pub source_channels: u32,
    pub from: u32,
    pub to: u32,
    pub gain: f32,
    pub start: f32,
    pub end: f32,
    pub live: bool,
    pub first: bool,
}
impl GroupRoute {
    pub(crate) const EMPTY: GroupRoute = GroupRoute {
        source: std::ptr::null(),
        source_outputs: std::ptr::null(),
        source_channels: 0,
        from: 0,
        to: 0,
        gain: 0.0,
        start: 0.0,
        end: 0.0,
        live: false,
        first: false,
    };
}

#[derive(Clone, Copy, PartialEq)]
enum Previous {
    None,
    Started,
    NotStarted,
    Waiting, // the block handed was given up on and the worker is still in it; the call's block is kept (staged)
}
#[derive(Clone, Copy, Default)]
struct Channel {
    cc: [i16; 7],
    bend: i32,
    pressure: i16,
    expression: [f64; 7],
    expressed: u8,
}
impl Channel {
    fn new() -> Channel {
        Channel { cc: [-1; 7], bend: -1, pressure: -1, ..Default::default() }
    }
}

fn zeroed_pool() -> Box<SysexPool> {
    // SAFETY: zeros are a valid pool (nothing used); allocated on the heap, as it is 256 KiB.
    unsafe { Box::<SysexPool>::new_zeroed().assume_init() }
}

/// What the audio thread keeps of a node.
pub(crate) struct Audio {
    pub fade_frames: u32,
    pub faded: u32,
    pub generation: u32,
    deadline: i64, // workerDeadline for this call (steady ns; 0: none), and workerDeadlineOnly
    deadline_only: bool,
    output: Vec<Event>,
    output_count: u32,
    sysex_output: Option<Box<SysexPool>>, // output's SysEx bytes; made only for a plugin that sends SysEx
    // RFC 0045's miss policy: the events of blocks not handed (the worker still busy) for the next block handed, and their
    // SysEx bytes; whether this call's blocks not heard lost no events (kept), with the extra block the block played's
    // (played_kept); a block given up on (abandoned), its output events to come with the next block handed; each output
    // channel's last sample heard, and how far a silent block has faded it out.
    carried: Vec<Event>,
    carried_count: u32,
    faded_out: u32,
    carried_bytes: Option<Box<SysexPool>>,
    kept: bool,
    played_kept: bool,
    abandoned: bool,
    last: Vec<f32>,
    reset: bool, // wasReset, from the worker's blocks in the last call
    last_wait_ns: i64,
    last_cpu_ns: i64,
    pub sequence: u32,
    timed: u32,
    // The block start handed over, for finish.
    started_outputs: *const *mut f32,
    started_channels: u32,
    started_frames: u32,
    started_offset: u32,
    started: bool,
    sent: i64,
    // The extra block (RFC 0045): two buffers of the worker's block, the one the last block went to and the one this block
    // goes to; what became of the last block, and what this call plays.
    pub extra: bool,
    held: Vec<f32>,
    held_pointers: Vec<*mut f32>,
    previous: Previous,
    played_ok: bool,
    not_started_kept: bool,
    deferred: bool,
    run_ns: i64,
    staged_in: Vec<f32>,
    staged_in_pointers: Vec<*mut f32>,
    staged: Vec<Event>,
    staged_count: u32,
    staged_frames: u32,
    staged_offset: u32,
    staged_bytes: Option<Box<SysexPool>>,
    staged_transport: clap_event_transport,
    staged_has_transport: bool,
    played: *const *mut f32,
    played_frames: u32,
    play_outputs: *const *mut f32,
    play_channels: u32,
    play_frames: u32,
    // RFC 0045's plugin groups, for the start under way: this node's routes from others of its worker.
    group: *const GroupRoute,
    group_count: u32,
    group_lost: bool,
    chunk: Vec<Event>,
    rested_blocks: u32,
    rested_frames: u32,
    rested_sent: bool,
    restful: u32,
    holding: bool,
    // oscairn.voice-budget: the limits waiting for the next block (the engine's sound IDs), and the worker's last report.
    limits_waiting: bool,
    voice_limit: u32,
    voice_context_count: u32,
    voice_contexts: [oscairn_voice_budget_context_t; MAX_CONTEXTS as usize],
    active_voices: u32,
    voice_note_count: u32,
    voice_cost: f64,
    voice_notes: Vec<oscairn_voice_budget_note_t>,
    importance_fresh: bool, // the shared block holds a finished block's report not copied yet
    importance_count: u32,
    importance: [oscairn_voice_budget_importance_t; MAX_CONTEXTS as usize],
    // What a plugin keeps only in memory, lost with its worker, as it crossed on the way in: each channel's last controllers,
    // pitch bend, channel pressure and channel-wide note expressions, and each parameter's last value and modulation sent
    // to a channel (or to all, slot 0) since that channel selected a sound or a state was loaded. Replayed at the start of
    // the first block after a restart. Notes are not replayed: a sounding note is lost.
    channels: [Channel; 16],
    sent_values: Vec<f64>,
    sent_modulation: Vec<f64>,
    sent_kinds: Vec<u8>, // parameter index × 17 slots: 1 a value, 2 a modulation
    sent_ids: Vec<u32>,  // the parameters' IDs by index: the audio thread's own copy
    selections_seen: [u32; 17],
    replay: bool,
}

impl Audio {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        params: &[Param],
        out_channels: u32,
        in_channels: u32,
        _capacity: u32,
        frames: u32,
        sysex_in: bool,
        sysex_out: bool,
        rate: f64,
        id: &[u8],
        offline: bool,
    ) -> Audio {
        // RFC 0045's extra block, experimental: listed plugins in real time render each block while the engine plays their
        // last, two buffers of the worker's block. Fixed for the node's life.
        let extra = !offline && listed(std::env::var("OSCAIRN_WORKER_EXTRA_BLOCK").ok().as_deref(), id);
        let fade = (rate * 0.01) as u32;
        let mut a = Audio {
            fade_frames: fade,
            faded: fade,
            generation: 0,
            deadline: 0,
            deadline_only: false,
            output: vec![Event::default(); MAX_OUTPUT_EVENTS as usize],
            output_count: 0,
            sysex_output: sysex_out.then(zeroed_pool),
            carried: vec![Event::default(); MAX_EVENTS as usize],
            carried_count: 0,
            faded_out: 0,
            carried_bytes: sysex_in.then(zeroed_pool),
            kept: true,
            played_kept: true,
            abandoned: false,
            last: vec![0.0; out_channels as usize],
            reset: false,
            last_wait_ns: 0,
            last_cpu_ns: 0,
            sequence: 0,
            timed: 0,
            started_outputs: std::ptr::null(),
            started_channels: 0,
            started_frames: 0,
            started_offset: 0,
            started: false,
            sent: 0,
            extra,
            held: Vec::new(),
            held_pointers: Vec::new(),
            previous: Previous::None,
            played_ok: true,
            not_started_kept: true,
            deferred: false,
            run_ns: 0,
            staged_in: Vec::new(),
            staged_in_pointers: Vec::new(),
            staged: if extra { vec![Event::default(); MAX_EVENTS as usize] } else { Vec::new() },
            staged_count: 0,
            staged_frames: 0,
            staged_offset: 0,
            staged_bytes: (extra && sysex_in).then(zeroed_pool), // the staged block's SysEx
            // SAFETY: plain old data, all zeros valid.
            staged_transport: unsafe { std::mem::zeroed() },
            staged_has_transport: false,
            played: std::ptr::null(),
            played_frames: 0,
            play_outputs: std::ptr::null(),
            play_channels: 0,
            play_frames: 0,
            group: std::ptr::null(),
            group_count: 0,
            group_lost: false,
            chunk: vec![Event::default(); MAX_EVENTS as usize],
            rested_blocks: 0,
            rested_frames: 0,
            rested_sent: false,
            restful: 0,
            holding: false,
            limits_waiting: false,
            voice_limit: 0,
            voice_context_count: 0,
            // SAFETY: plain old data, all zeros valid.
            voice_contexts: unsafe { std::mem::zeroed() },
            active_voices: 0,
            voice_note_count: 0,
            voice_cost: 0.0,
            // SAFETY: as above.
            voice_notes: vec![unsafe { std::mem::zeroed() }; MAX_VOICE_NOTES as usize],
            importance_fresh: false,
            importance_count: 0,
            // SAFETY: as above.
            importance: unsafe { std::mem::zeroed() },
            channels: [Channel::new(); 16],
            sent_values: vec![0.0; params.len() * 17],
            sent_modulation: vec![0.0; params.len() * 17],
            sent_kinds: vec![0; params.len() * 17],
            sent_ids: params.iter().map(|p| p.id).collect(),
            selections_seen: [0; 17],
            replay: false,
        };
        if extra {
            a.held = vec![0.0; 2 * out_channels as usize * frames as usize];
            let base = a.held.as_mut_ptr();
            // SAFETY: each channel's start within held.
            a.held_pointers = (0..2 * out_channels as usize).map(|c| unsafe { base.add(c * frames as usize) }).collect();
            a.staged_in = vec![0.0; in_channels.max(1) as usize * frames as usize];
            let base = a.staged_in.as_mut_ptr();
            // SAFETY: as above.
            a.staged_in_pointers = (0..in_channels as usize).map(|c| unsafe { base.add(c * frames as usize) }).collect();
        }
        a
    }
}

/// An entry of a comma-separated list, whole (an empty last entry is none, as the C++ read it).
fn listed(list: Option<&str>, id: &[u8]) -> bool {
    let mut rest = list.unwrap_or("").as_bytes();
    while !rest.is_empty() {
        let comma = rest.iter().position(|b| *b == b',');
        if &rest[..comma.unwrap_or(rest.len())] == id {
            return true;
        }
        rest = comma.map_or(&[][..], |c| &rest[c + 1..]);
    }
    false
}
/// A release: losing one leaves a note stuck.
fn is_release(e: &Event) -> bool {
    let h = e.header();
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return false;
    }
    if h.type_ == CLAP_EVENT_NOTE_OFF || h.type_ == CLAP_EVENT_NOTE_CHOKE {
        return true;
    }
    if h.type_ != CLAP_EVENT_MIDI {
        return false;
    }
    let m = e.get::<clap_event_midi>().data;
    let kind = m[0] & 0xf0;
    kind == 0x80 || (kind == 0x90 && m[2] == 0) || (kind == 0xb0 && ((m[1] == 64 && m[2] < 64) || m[1] == 120 || m[1] == 123))
}
/// The shared block's event (bindgen's 64 bytes) as the CLAP host's, the same layout (asserted in worker/mod.rs).
fn host(e: &mut crate::event::Event) -> &mut Event {
    // SAFETY: the same size and alignment, both plain bytes.
    unsafe { &mut *(e as *mut crate::event::Event).cast::<Event>() }
}
fn is_sysex(e: &Event) -> bool {
    e.header().space_id == CLAP_CORE_EVENT_SPACE_ID && e.header().type_ == CLAP_EVENT_MIDI_SYSEX
}
/// The pointer's channel, null where the list or the channel is none.
///
/// # Safety
/// list is null or holds at least c + 1 pointers.
unsafe fn channel<T>(list: *const *mut T, c: u32) -> *mut T {
    if list.is_null() {
        std::ptr::null_mut()
    } else {
        // SAFETY: the caller's.
        unsafe { *list.add(c as usize) }
    }
}
/// n samples of a channel, from a pointer the engine gave.
///
/// # Safety
/// p points at n floats, or is null (then nothing).
unsafe fn fill(p: *mut f32, n: u32, v: f32) {
    if !p.is_null() {
        // SAFETY: the caller's.
        unsafe { std::slice::from_raw_parts_mut(p, n as usize) }.fill(v);
    }
}
/// # Safety
/// from and to point at n floats each.
unsafe fn copy(from: *const f32, to: *mut f32, n: u32) {
    // SAFETY: the caller's; the engine's buffers and the shared block's never overlap.
    unsafe { std::ptr::copy_nonoverlapping(from, to, n as usize) };
}

#[allow(clippy::too_many_arguments)]
impl Node {
    fn time(&self, which: u32, ns: i64, at: i64, cpu: i64) {
        if let Some(record) = calls().and_then(|c| c.record) {
            // SAFETY: the face's call, on its node's WorkerTiming.
            unsafe { record(self.timing.load(Relaxed), which, ns, at, cpu) };
        }
    }
    #[inline]
    fn count(&self, which: u32, n: u64) {
        if let Some(count) = calls().and_then(|c| c.count) {
            // SAFETY: as time.
            unsafe { count(self.timing.load(Relaxed), which, n) };
        }
    }
    fn warm_up(&self) {
        if let Some(warm_up) = calls().and_then(|c| c.warm_up) {
            // SAFETY: as time.
            unsafe { warm_up(self.timing.load(Relaxed)) };
        }
    }
    fn audio_in(&self, c: u32) -> *mut f32 {
        // SAFETY: placed by the engine's capacity, not the block's maxFrames, within the mapping.
        unsafe { self.shared.add(1).cast::<f32>().add(c as usize * self.capacity as usize) }
    }
    fn audio_out(&self, c: u32) -> *mut f32 {
        self.audio_in(self.in_channels + c)
    }
    #[allow(clippy::mut_from_ref)]
    fn s(&self) -> &mut Shared {
        // SAFETY: our mapping; the engine writes the fields before request, the worker after done, as bindings.rs says.
        unsafe { &mut *self.shared }
    }
    // The pools' places are the engine's own, kept at attach: the worker may write anything over the block's inputPool and
    // outputPool, so they are never read back.
    fn input_pool(&self) -> *mut SysexPool {
        // SAFETY: placed by the engine at attach, inside the mapping.
        if self.input_pool == 0 {
            std::ptr::null_mut()
        } else {
            unsafe { self.shared.cast::<u8>().add(self.input_pool as usize).cast() }
        }
    }
    fn output_pool(&self) -> *const SysexPool {
        // SAFETY: as input_pool.
        if self.output_pool == 0 {
            std::ptr::null()
        } else {
            unsafe { self.shared.cast::<u8>().add(self.output_pool as usize).cast() }
        }
    }
    pub fn set_deadline(&self, deadline: i64, only: bool) {
        let a = self.audio();
        a.deadline = deadline;
        a.deadline_only = only;
    }

    // ---- What the engine asks of the audio path ----

    /// oscairn.voice-budget (RFC 0018): the limits ride the next block's request, the report its answer. Audio thread.
    pub fn set_voice_limits(&self, limit: u32, contexts: *const oscairn_voice_budget_context_t, count: u32) {
        if !self.voice_budget {
            return;
        }
        let a = self.audio();
        a.voice_limit = limit;
        a.voice_context_count = if contexts.is_null() { 0 } else { count.min(MAX_CONTEXTS) };
        for i in 0..a.voice_context_count as usize {
            // SAFETY: the caller's contexts, count of them.
            a.voice_contexts[i] = unsafe { *contexts.add(i) };
        }
        a.limits_waiting = true;
    }
    /// The limit and contexts last given (for a test: what the engine told the plugin each part's sound).
    pub fn voice_limits_given(&self) -> (u32, Vec<oscairn_voice_budget_context_t>) {
        let a = self.audio();
        (a.voice_limit, a.voice_contexts[..a.voice_context_count as usize].to_vec())
    }
    pub fn voice_report(&self) -> (u32, f64, *const oscairn_voice_budget_note_t, u32) {
        let a = self.audio();
        (a.active_voices, a.voice_cost, a.voice_notes.as_ptr(), a.voice_note_count)
    }
    /// Copied out of the shared block when the budget asks, after the block's finish and before the next start (the worker
    /// writes it only in between): a block whose report nobody reads copies nothing.
    pub fn importance_report(&self) -> (*const oscairn_voice_budget_importance_t, u32) {
        let a = self.audio();
        if a.importance_fresh {
            a.importance_fresh = false;
            self.take_importance();
        }
        (a.importance.as_ptr(), a.importance_count)
    }
    /// While down, a panic would reach the restarted worker and drop its first block's events. With the extra block the
    /// worker may still be rendering the last block, which a panic now must not reach: it waits for the next one.
    pub fn panic(&self) {
        let was = self.busy.swap(true, SeqCst);
        let failed = self.process().failed.load(SeqCst);
        if !was {
            self.busy.store(false, SeqCst);
        }
        if failed {
            return;
        }
        if self.missed.load(Relaxed) {
            self.miss_panics.fetch_add(1, Relaxed);
        }
        if self.audio().extra {
            self.panic_later.store(true, Release);
        } else {
            self.shared().panic.store(1, Release);
        }
        if self.replay_unconfirmed.load(Relaxed) {
            self.replay_again.store(true, Relaxed); // it may have dropped the replay
        }
    }
    /// As the plugin said in its last block; a failed worker is silent, so asleep too.
    pub fn asleep(&self) -> bool {
        // Busy while the worker is read, as start: a move waits, so it does not let that worker go meanwhile.
        let was = self.busy.swap(true, SeqCst);
        let failed = self.process().failed.load(SeqCst);
        if !was {
            self.busy.store(false, SeqCst);
        }
        failed || self.shared().asleep.load(Relaxed) != 0
    }
    /// A block its plugin would sleep through, taken without the round trip (RFC 0045): asleep after its last block with
    /// nothing pending there and no wake since. Never a block a call late, or a worker down. Only after REST_HOLD such blocks
    /// in a row called.
    pub fn rest(&self, frames: u32) -> bool {
        let a = self.audio();
        let s = self.shared();
        if !*WORKER_REST || a.extra || self.busy.swap(true, SeqCst) {
            return false;
        }
        let failed = self.process().failed.load(SeqCst);
        self.busy.store(false, SeqCst);
        if failed
            || self.panic_later.load(Relaxed)
            || a.carried_count != 0
            || a.replay
            || s.done.load(Acquire) != a.sequence
            || s.restful.load(Acquire) == 0
            || s.wake.load(Acquire) != 0
            || s.panic.load(Acquire) != 0
        {
            return false;
        }
        if a.restful < REST_HOLD {
            a.restful += 1;
            a.holding = true;
            return false;
        }
        a.output_count = 0;
        if let Some(p) = &mut a.sysex_output {
            p.used = 0;
        }
        a.reset = false;
        a.kept = true;
        a.played_kept = true;
        a.rested_blocks += 1;
        a.rested_frames = a.rested_frames.wrapping_add(frames);
        self.rested.store(self.rested.load(Relaxed) + 1, Relaxed); // one writer: no locked add
        true
    }
    pub fn was_reset(&self) -> bool {
        self.audio().reset
    }
    /// RFC 0045's miss policy: a block handed but not done in time, or not handed while the worker was busy with its events
    /// carried, lost nothing; with the extra block, of the block played.
    pub fn events_kept(&self) -> bool {
        let a = self.audio();
        if a.extra {
            a.played_kept
        } else {
            a.kept
        }
    }
    pub fn output_events(&self) -> (*const Event, u32) {
        let a = self.audio();
        (a.output.as_ptr(), a.output_count)
    }
    /// The worker's stamps for the block last handed, once recorded for it (audio thread, as worker_times).
    pub fn block_times(&self) -> Option<(f32, f32)> {
        let a = self.audio();
        let known = a.timed == a.sequence && a.sequence != 0;
        let bounded = |ns: i64| ns.clamp(0, 1_000_000_000) as f32 / 1000.0;
        known.then(|| (bounded(a.last_cpu_ns), bounded(a.last_wait_ns)))
    }
    pub fn input_events(&self, reset: bool) -> (u64, u64) {
        (self.events.load(Relaxed), if reset { self.most_events.swap(0, Relaxed) } else { self.most_events.load(Relaxed) })
    }
    pub fn handed(&self) -> bool {
        self.audio().started && self.busy.load(Relaxed)
    }

    /// What the caller is told of the block, remembered so a panic right after a block not rendered is counted.
    fn rendered(&self, ok: bool) -> bool {
        self.missed.store(!ok, Relaxed);
        ok
    }
    pub fn process_block(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        let a = self.audio();
        a.output_count = 0;
        if let Some(p) = &mut a.sysex_output {
            p.used = 0;
        }
        a.reset = false;
        self.missed.store(false, Relaxed);
        a.kept = true;
        a.played_kept = true;
        if frames <= self.capacity {
            return self.rendered(self.block(inputs, ni, outputs, no, frames, events, count, transport, 0));
        }
        // Larger than the shared buffer: split as the in-engine host does, rebasing events, transport and output event times.
        if count > MAX_EVENTS || (count != 0 && events.is_null()) || (no != 0 && outputs.is_null()) || ni > 64 || no > 256 {
            if !outputs.is_null() {
                for c in 0..no {
                    // SAFETY: the engine's outputs, no of them, each frames long.
                    unsafe { fill(channel(outputs, c), frames, 0.0) };
                }
            }
            return self.rendered(false);
        }
        let mut input = [std::ptr::null::<f32>(); 64];
        let mut output = [std::ptr::null_mut::<f32>(); 256];
        let mut ok = true;
        let was = self.busy.swap(true, SeqCst);
        let rate = self.process().rate();
        if !was {
            self.busy.store(false, SeqCst);
        }
        let mut done = 0u32;
        while done < frames {
            let n = self.capacity.min(frames - done);
            let mut chunk_count = 0usize;
            for i in 0..count as usize {
                // SAFETY: the engine's events, count of them.
                let e = unsafe { &*events.add(i) };
                let t = e.header().time;
                if t < done || t >= done + n {
                    continue;
                }
                a.chunk[chunk_count] = *e;
                a.chunk[chunk_count].header_mut().time -= done;
                chunk_count += 1;
            }
            for c in 0..ni {
                // SAFETY: the engine's inputs, ni of them, each frames long.
                let p = unsafe { channel(inputs.cast::<*mut f32>(), c) };
                input[c as usize] = if p.is_null() { std::ptr::null() } else { unsafe { p.add(done as usize) } };
            }
            for c in 0..no {
                // SAFETY: as above.
                let p = unsafe { channel(outputs, c) };
                output[c as usize] = if p.is_null() { std::ptr::null_mut() } else { unsafe { p.add(done as usize) } };
            }
            // SAFETY: plain old data, all zeros valid.
            let mut position: clap_event_transport = unsafe { std::mem::zeroed() };
            if !transport.is_null() {
                // SAFETY: the engine's transport, copied whole (its padding too, as the C++'s copy did).
                unsafe { std::ptr::copy_nonoverlapping(transport, &mut position, 1) };
                let flags = position.flags;
                if flags & CLAP_TRANSPORT_IS_PLAYING != 0 && flags & CLAP_TRANSPORT_HAS_SECONDS_TIMELINE != 0 {
                    position.song_pos_seconds += ((f64::from(done) / rate) * TIME_FACTOR) as i64;
                }
                if flags & CLAP_TRANSPORT_IS_PLAYING != 0 && flags & CLAP_TRANSPORT_HAS_BEATS_TIMELINE != 0 && flags & CLAP_TRANSPORT_HAS_TEMPO != 0 {
                    position.song_pos_beats += ((f64::from(done) / rate) * position.tempo / 60.0 * TIME_FACTOR) as i64;
                }
            }
            let chunk = a.chunk.as_ptr();
            ok = self.block(
                if inputs.is_null() { std::ptr::null() } else { input.as_ptr() },
                ni,
                output.as_ptr(),
                no,
                n,
                chunk,
                chunk_count as u32,
                if transport.is_null() { std::ptr::null() } else { &position },
                done,
            ) && ok;
            if a.reset && done + n < frames {
                self.panic(); // the later chunks' notes end too, as wasReset says
            }
            done += n;
        }
        self.rendered(ok)
    }
    /// A block larger than the shared buffer is split, so it is not started: process_block renders it.
    pub fn start_process(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        if frames == 0 || frames > self.capacity {
            return false;
        }
        let a = self.audio();
        a.output_count = 0;
        if let Some(p) = &mut a.sysex_output {
            p.used = 0;
        }
        a.reset = false;
        a.kept = true;
        a.played_kept = true;
        if a.extra {
            self.start_delayed(inputs, ni, outputs, no, frames, events, count, transport, 0);
            return true;
        }
        a.started = self.start(inputs, ni, outputs, no, frames, events, count, transport, 0);
        true
    }
    pub fn finish_process(&self) -> bool {
        let a = self.audio();
        let ok = if a.extra { self.finish_delayed() } else { a.started && self.finish(false) };
        self.rendered(ok)
    }
    /// RFC 0045's plugin groups: fused when a source was handed this block (each source not handed has its engine output,
    /// final by now, written into its shared output for the worker to mix); standalone, the engine's input, when none was;
    /// lost, as a busy block, when a source is still busy with an old block or no longer in this worker (a crash moved it).
    pub fn start_grouped(
        &self,
        routes: *const GroupRoute,
        n: u32,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        // SAFETY: the face's routes, n of them, each source a node of the face (groupable).
        let list = if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(routes, n as usize) } };
        // SAFETY: (each source) a live node, as the graph holds every node of a group.
        let source = |r: &GroupRoute| unsafe { &*r.source };
        if n > MAX_FUSED || !list.iter().any(|r| source(r).handed()) {
            return self.start_process(inputs, ni, outputs, no, frames, events, count, transport);
        }
        let mut lost = false;
        for r in list {
            let s = source(r);
            if !std::ptr::eq(s.process(), self.process()) || (!s.handed() && s.shared().done.load(Acquire) != s.audio().sequence) {
                lost = true;
            }
        }
        if !lost {
            for (i, r) in list.iter().enumerate() {
                let s = source(r);
                if s.handed() || list[..i].iter().any(|q| q.source == r.source) {
                    continue;
                }
                for c in 0..s.out_channels {
                    // SAFETY: the route's source outputs, source_channels of them, each frames long; the source's block.
                    unsafe {
                        let from = if c < r.source_channels { channel(r.source_outputs.cast::<*mut f32>(), c) } else { std::ptr::null_mut() };
                        if from.is_null() {
                            fill(s.audio_out(c), frames, 0.0);
                        } else {
                            copy(from, s.audio_out(c), frames);
                        }
                    }
                }
                let ss = s.s();
                ss.published = ss.published.wrapping_add(1);
                self.count(COPIED, u64::from(s.out_channels) * u64::from(frames) * 4);
            }
        }
        let a = self.audio();
        a.group = routes;
        a.group_count = n;
        a.group_lost = lost;
        let started = self.start_process(inputs, ni, outputs, no, frames, events, count, transport);
        a.group = std::ptr::null();
        a.group_count = 0;
        a.group_lost = false;
        started
    }

    // ---- The block's halves ----

    /// The worker's stamps for the block last handed, once it is done: recorded once, in finish or at the next hand-over.
    fn worker_times(&self, now: i64) {
        let a = self.audio();
        if a.timed == a.sequence {
            return;
        }
        a.timed = a.sequence;
        let s = self.shared();
        let (woke, done, cpu) = (s.wokeAt, s.doneAt, s.cpuNs);
        self.time(WAKE, woke - a.sent, now, 0);
        self.time(RUN, done - woke, now, cpu);
        self.time(CPU, cpu, now, 0);
        a.last_wait_ns = woke - a.sent;
        a.last_cpu_ns = cpu; // bounded when read (block_times): most blocks' are not
                             // What a block usually takes in the worker (an eighth of each new one), for the extra block's catching up.
        let run = (done - woke).clamp(0, 1_000_000_000);
        a.run_ns += (run - a.run_ns) / 8;
    }
    /// One block that fits the shared buffer. Its output events are appended to this call's, their times moved by `offset`,
    /// the frames already rendered in the call.
    fn block(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
        offset: u32,
    ) -> bool {
        if frames == 0 {
            return true;
        }
        if self.audio().extra {
            self.start_delayed(inputs, ni, outputs, no, frames, events, count, transport, offset);
            return self.finish_delayed();
        }
        self.start(inputs, ni, outputs, no, frames, events, count, transport, offset) && self.finish(false)
    }
    /// start hands the block to the worker (false: silenced, nothing started); finish waits for it and takes its outputs.
    fn start(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        mut events: *const Event,
        mut count: u32,
        transport: *const clap_event_transport,
        offset: u32,
    ) -> bool {
        // While busy (until finish), a restart waits; it sets failed first, so a block that starts later sees it. Before the
        // worker is read: one read first could be one a move lets go meanwhile.
        self.busy.store(true, SeqCst);
        let a = self.audio();
        let p = self.process();
        a.importance_fresh = false; // the worker may write the shared block's report from here on
        let silence = |a: &mut Audio| {
            self.fade_out(outputs, no, frames);
            let _ = a;
            self.busy.store(false, SeqCst);
            false
        };
        if !a.holding {
            a.restful = 0; // a block it would not have slept through: the hold starts again
        }
        a.holding = false;
        if !events.is_null() && count <= MAX_EVENTS {
            self.track(events, count); // also while it is down: the restart replays them
        }
        if p.failed.load(SeqCst) || frames > self.capacity || count > MAX_EVENTS || (count != 0 && events.is_null()) || (no != 0 && outputs.is_null()) {
            a.kept = false;
            a.carried_count = 0;
            if let Some(b) = &mut a.carried_bytes {
                b.used = 0;
            }
            return silence(a);
        }
        p.follow(frames);
        let g = p.generation.load(SeqCst);
        if g != a.generation {
            // Restarted: the shared block holds the old worker's stamps.
            a.generation = g;
            a.fade_frames = (p.rate() * 0.01) as u32;
            a.faded = 0;
            a.limits_waiting = self.voice_budget;
            a.timed = a.sequence;
            a.abandoned = false;
            self.warm_up();
            a.replay = true;
        }
        // While the deferred recovery record is saved (record_asleep), nothing is handed; the events are carried, so the note
        // comes after the save.
        if self.saving.load(SeqCst) {
            for i in 0..count as usize {
                // SAFETY: the engine's events, count of them.
                if !self.carry(unsafe { &*events.add(i) }, true) {
                    a.kept = false;
                }
            }
            return silence(a);
        }
        let s = self.s();
        // A block the worker has not finished yet: stay silent rather than queue another, its events carried to the next
        // block handed (RFC 0045); only a release lost on the way is reset for.
        if s.done.load(Acquire) != a.sequence || a.group_lost {
            self.silent.fetch_add(1, Relaxed);
            self.busy_blocks.fetch_add(1, Relaxed);
            for i in 0..count as usize {
                // SAFETY: as above.
                if !self.carry(unsafe { &*events.add(i) }, true) {
                    a.kept = false;
                }
            }
            return silence(a);
        }
        self.replay_unconfirmed.store(false, Relaxed); // the block with the replay is done: a panic since did not reach it
        self.worker_times(sys::steady_ns()); // a block the engine gave up on, done since
                                             // Its sound is gone, its output events come now, at this block's start; one the worker's host did not render (a
                                             // control silence there) lost its events, so the plugin is reset before this block.
        if a.abandoned {
            a.abandoned = false;
            self.take_outputs(offset, true);
            a.reset = a.reset || s.reset != 0;
            if s.ok == 0 {
                s.panic.store(1, Relaxed);
            }
        }
        // The events carried, before this block's, all bounded as one block's.
        if a.carried_count != 0 {
            let mut lost = false;
            for i in 0..count as usize {
                // SAFETY: as above.
                lost = !self.carry(unsafe { &*events.add(i) }, false) || lost;
            }
            if lost {
                s.panic.store(1, Relaxed); // the request below publishes it
            }
            events = a.carried.as_ptr();
            count = a.carried_count;
        }
        // In a group's block the worker mixes the input from the other nodes' outputs (RFC 0045's plugin groups).
        s.fusedCount = a.group_count;
        for i in 0..a.group_count as usize {
            // SAFETY: the routes start_grouped holds for this call, each source a live node.
            let r = unsafe { &*a.group.add(i) };
            let source = unsafe { &*r.source };
            s.fused[i] = Fused {
                node: source.node.load(Relaxed),
                from: r.from,
                to: r.to,
                live: u32::from(r.live),
                first: u32::from(r.first),
                published: u32::from(!source.handed()),
                gain: r.gain,
                start: r.start,
                end: r.end,
            };
        }
        if a.group_count == 0 {
            for c in 0..self.in_channels {
                // SAFETY: the engine's inputs (ni, each frames long) and our block's planes.
                unsafe {
                    let from = if !inputs.is_null() && c < ni { channel(inputs.cast::<*mut f32>(), c) } else { std::ptr::null_mut() };
                    if from.is_null() {
                        fill(self.audio_in(c), frames, 0.0);
                    } else {
                        copy(from, self.audio_in(c), frames);
                    }
                }
            }
        }
        self.count(
            COPIED,
            u64::from(a.group_count) * size_of::<Fused>() as u64 + if a.group_count != 0 { 0 } else { u64::from(self.in_channels) * u64::from(frames) * 4 },
        );
        let mut kept = 0u32;
        if self.replay_again.swap(false, Relaxed) {
            a.replay = true;
        }
        // A panic drops a block's controllers, the replay with them: one reaching this block (or the block it was in) has it
        // sent again.
        if a.replay {
            self.track(std::ptr::null(), 0);
            kept = self.replay(0, MAX_EVENTS - count);
            a.replay = s.panic.load(Acquire) != 0;
            self.replay_unconfirmed.store(true, Relaxed);
        }
        let pool = self.input_pool();
        if !pool.is_null() {
            // SAFETY: our block's pool.
            unsafe { (*pool).used = 0 };
        }
        for i in 0..count as usize {
            // SAFETY: as above.
            let e = unsafe { &*events.add(i) };
            // The beat's and the harmony's go to a plugin that asked for them; its host would drop them on arrival.
            let space = e.header().space_id;
            if (space == BEAT_SPACE && self.wants & 1 == 0) || (space == HARMONY_SPACE && self.wants & 2 == 0) {
                continue;
            }
            *host(&mut s.events[kept as usize]) = *e;
            if crate::worker::share(host(&mut s.events[kept as usize]), pool) {
                kept += 1;
            } else {
                self.sysex_drops.fetch_add(1, Relaxed);
            }
        }
        a.carried_count = 0;
        if let Some(b) = &mut a.carried_bytes {
            b.used = 0;
        }
        self.count(COPIED, u64::from(kept) * 64 + if transport.is_null() { 0 } else { size_of::<clap_event_transport>() as u64 });
        s.frames = frames;
        s.eventCount = kept;
        s.hasTransport = u32::from(!transport.is_null());
        if a.rested_blocks != 0 || a.rested_sent {
            // written only while there is something to tell
            s.restedBlocks = a.rested_blocks;
            s.restedFrames = a.rested_frames;
            a.rested_sent = a.rested_blocks != 0;
            a.rested_blocks = 0;
            a.rested_frames = 0;
        }
        self.called.store(self.called.load(Relaxed) + 1, Relaxed); // one writer: no locked add
        self.events.store(self.events.load(Relaxed) + u64::from(kept), Relaxed); // one writer
        let _ = self.most_events.fetch_max(u64::from(kept), Relaxed); // the reader's reset may race: lock-free, never waits
        s.setLimits = u32::from(a.limits_waiting && self.share_limits());
        if s.setLimits != 0 {
            a.limits_waiting = false;
        }
        let ring = if self.ring_out { 4 } else { 0 };
        let ctx_ch = self.context_buses.saturating_mul(2);
        let ctx_start = self.out_channels.saturating_sub(ring).saturating_sub(ctx_ch);
        let want_ctx = ctx_ch != 0
            && no >= ctx_start + ctx_ch
            && !outputs.is_null()
            && (ctx_start..ctx_start + ctx_ch).any(|c| {
                // SAFETY: caller passed `no` output pointers and `c < no`.
                !unsafe { channel(outputs, c) }.is_null()
            });
        s.ringOut = u32::from(self.ring_out && no >= self.out_channels);
        s.contextOutputs = u32::from(want_ctx);
        if !transport.is_null() {
            // SAFETY: the engine's transport, copied whole.
            unsafe { std::ptr::copy_nonoverlapping(transport, &mut s.transport, 1) };
        }
        // The worker spins for the next block only while every worker's audio thread and this one have a core each.
        s.spinNs = if !self.offline() && AUDIO_THREADS.load(Relaxed) < *CORES { p.spin_ns.load(Relaxed) as u32 } else { 0 };
        a.sent = sys::steady_ns();
        self.requested_at.store(a.sent, Release);
        a.sequence = a.sequence.wrapping_add(1);
        self.requested.store(a.sequence, Release);
        s.request.store(a.sequence, Release);
        self.count(HANDED, 1);
        // One doorbell for all the worker's nodes (RFC 0045): a system call only while its audio thread sleeps.
        let bell = p.doorbell();
        bell.ring.fetch_add(1, SeqCst);
        if bell.sleeping.load(SeqCst) != 0 {
            sys::wake(&bell.ring, p.bell_event);
            self.count(WAKES, 1);
        }
        a.started_outputs = outputs;
        a.started_channels = no;
        a.started_frames = frames;
        a.started_offset = offset;
        true
    }
    /// collect: take the block if it is done, without waiting (the extra block's last block, which had a period).
    fn finish(&self, collect: bool) -> bool {
        struct Idle<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Idle<'_> {
            fn drop(&mut self) {
                self.0.store(false, SeqCst);
            }
        }
        let _idle = Idle(&self.busy);
        let a = self.audio();
        let p = self.process();
        let s = self.s();
        let (outputs, no, frames, offset, sent) = (a.started_outputs, a.started_channels, a.started_frames, a.started_offset, a.sent);
        let sequence = a.sequence;
        // The block handed lost nothing: the worker renders it, and the plugin keeps its notes (RFC 0045).
        let silence = |a: &mut Audio| {
            self.fade_out(outputs, no, frames);
            a.abandoned = true;
            false
        };
        // The budget counts from the request, however long the caller did other work since; with the extra block, from the
        // request a call earlier, so a period more.
        let mut budget = if self.offline() {
            OFFLINE_NS
        } else if a.extra {
            p.budget() + (1e9 * f64::from(p.block.load(Relaxed)) / p.rate()) as i64
        } else {
            p.budget()
        };
        // RFC 0045: never past the wave's deadline, the callback's own at the latest; with step 6, for the extra block's
        // block in flight, and in a plugin host, that deadline in place of the allowance.
        if a.deadline != 0 && !self.offline() {
            let to_deadline = a.deadline - sent;
            budget = if collect {
                0
            } else if a.deadline_only || a.extra || p.pooled.load(Relaxed) {
                to_deadline
            } else {
                budget.min(to_deadline)
            };
            budget = budget.max(0);
        }
        let ready = s.done.load(Acquire) == sequence;
        let checked = sys::steady_ns();
        // RFC 0045's spin: polled for up to the spin window (within the allowance) before sleeping, only while every worker's
        // audio thread and this one have a core each.
        let mut spun = false;
        if !ready && !self.offline() && !a.extra && AUDIO_THREADS.load(Relaxed) < *CORES {
            let until = checked + p.spin_ns.load(Relaxed).min(budget - (checked - sent));
            loop {
                spun = s.done.load(Acquire) == sequence;
                if spun || sys::steady_ns() >= until {
                    break;
                }
                sys::relax();
            }
        }
        let left = (budget - (sys::steady_ns() - sent)).max(0);
        // Asleep on done, saying so: the worker makes the wake-up's system call only then (Shared::waiting).
        let sleep = || {
            self.count(SLEEPS, 1);
            s.waiting.store(1, Relaxed);
            fence(SeqCst);
            let woke = sys::wait_shared_realtime(&s.done, sequence.wrapping_sub(1), std::time::Duration::from_nanos(left as u64), self.done_event);
            s.waiting.store(0, Relaxed);
            woke
        };
        let done = ready || spun || (sleep() && s.done.load(Acquire) == sequence);
        // Late by the clock even when the wait itself woke late; a block done before the caller came for it was not late.
        let seen = if ready { checked } else { sys::steady_ns() };
        self.time(ROUND_TRIP, seen - sent, seen, 0);
        self.time(COLLECT, checked - sent, seen, 0);
        if done {
            self.worker_times(seen);
        }
        match block_outcome(ready, done, seen - sent, budget) {
            BlockOutcome::Silent => {
                self.silent.fetch_add(1, Relaxed);
                return silence(a);
            }
            BlockOutcome::Late => {
                self.late.fetch_add(1, Relaxed);
            }
            BlockOutcome::OnTime => {}
        }
        for c in 0..no {
            // SAFETY: the started outputs, no of them, each frames long.
            let out = unsafe { channel(outputs, c) };
            if out.is_null() {
                continue;
            }
            self.count(COPIED, u64::from(frames) * 4);
            // SAFETY: as above; the block's output planes hold frames.
            let o = unsafe {
                if c < self.out_channels {
                    copy(self.audio_out(c), out, frames);
                } else {
                    fill(out, frames, 0.0);
                }
                std::slice::from_raw_parts_mut(out, frames as usize)
            };
            let mut f = 0u32;
            while f < frames && a.faded + f < a.fade_frames {
                o[f as usize] *= (a.faded + f) as f32 / a.fade_frames as f32;
                f += 1;
            }
            if (c as usize) < a.last.len() {
                a.last[c as usize] = fade_start(o[frames as usize - 1]);
            }
        }
        a.faded = a.fade_frames.min(a.faded + frames);
        a.faded_out = 0;
        self.take_outputs(offset, false);
        // The worker's voice report, copied and bounded: the worker may write anything.
        if self.voice_budget {
            a.active_voices = s.activeVoices.min(MAX_VOICES);
            let cost = s.voiceCost;
            a.voice_cost = if cost.is_finite() && cost > 0.0 { cost.min(1e6) } else { 0.0 };
            a.voice_note_count = s.voiceNoteCount.min(MAX_VOICE_NOTES);
            self.count(COPIED, u64::from(a.voice_note_count) * size_of::<oscairn_voice_budget_note_t>() as u64);
            for i in 0..a.voice_note_count as usize {
                // SAFETY: the block's notes, as many as bounded; read as the C struct both sides lay out.
                let mut n: oscairn_voice_budget_note_t = unsafe { std::ptr::addr_of!(s.voiceNotes[i]).cast::<oscairn_voice_budget_note_t>().read() };
                if !(n.loudness.is_finite() && n.loudness > 0.0) {
                    n.loudness = 0.0;
                }
                a.voice_notes[i] = n;
            }
            // Its importance report, copied when asked (importance_report); none (at rest) is none.
            a.importance_fresh = s.importanceCount != 0;
            if !a.importance_fresh {
                a.importance_count = 0;
            }
        }
        a.reset = a.reset || s.reset != 0;
        if s.ok == 0 {
            a.kept = false; // not rendered in the worker (its control gate busy): events lost there
        }
        s.ok != 0
    }
    /// The worker's importance report out of the shared block, bounded: each list under the engine's ID for its context
    /// (unknown: SELECTED); none while the IDs are being republished.
    fn take_importance(&self) {
        let a = self.audio();
        let s = self.shared();
        let version = self.id_version.load(Acquire);
        let known = (self.id_count.load(Relaxed) as usize).min(MAX_IDS);
        a.importance_count = if version & 1 != 0 { 0 } else { s.importanceCount.min(MAX_CONTEXTS) };
        let weight = |w: f32, none: f32| if w.is_finite() && w > 0.0 { w.min(1e6) } else { none };
        for i in 0..a.importance_count as usize {
            // The list and the entries it counts: past `count` nothing is read.
            let from = &s.importance[i];
            let c = &mut a.importance[i];
            c.context = from.context;
            c.voices = from.voices;
            c.count = from.count;
            c.weight = from.weight;
            if self.contexts != 0 {
                let mut j = 0;
                while j < known && self.id_table[j].load(Relaxed) as u32 != c.context {
                    j += 1;
                }
                c.context = if j < known { (self.id_table[j].load(Relaxed) >> 32) as u32 } else { SELECTED };
            }
            c.voices = u32::from(c.voices).min(MAX_VOICES) as u16;
            c.count = u32::from(c.count).min(LEAST) as u16;
            c.weight = weight(c.weight, f32::from(c.voices));
            let n = c.count as usize;
            // SAFETY: the same C struct on both sides (bindings and oscairn_clap_sys), n entries within the list.
            unsafe { std::ptr::copy_nonoverlapping(from.least.as_ptr().cast::<u8>(), c.least.as_mut_ptr().cast::<u8>(), n * size_of_val(&c.least[0])) };
            self.count(COPIED, (size_of_val(c) - size_of_val(&c.least) + n * size_of_val(&c.least[0])) as u64);
            for v in &mut c.least[..n] {
                v.tier = v.tier.min(2);
                v.level_db = if v.level_db.is_finite() { v.level_db.clamp(-120.0, 24.0) } else { -120.0 };
                v.weight = weight(v.weight, 1.0);
            }
        }
        fence(Acquire);
        if self.id_version.load(Relaxed) != version {
            a.importance_count = 0;
        }
    }
    /// The worker's output events into this call's. SysEx bytes are copied out of the shared block. Late: a block given up
    /// on, its events at the start of this one (`offset`), else moved by it.
    fn take_outputs(&self, offset: u32, late: bool) {
        let a = self.audio();
        let s = self.shared();
        let pool = self.output_pool();
        for i in 0..s.outputCount.min(MAX_OUTPUT_EVENTS) as usize {
            if a.output_count >= MAX_OUTPUT_EVENTS {
                break;
            }
            let at = a.output_count as usize;
            a.output[at] = *host(&mut self.s().outputs[i]);
            let e = &mut a.output[at];
            if is_sysex(e) && (!crate::worker::unshare(e, pool) || a.sysex_output.as_mut().is_none_or(|p| !p.hold(e))) {
                self.sysex_drops.fetch_add(1, Relaxed);
                continue;
            }
            let h = e.header_mut();
            h.time = if late { offset } else { h.time.wrapping_add(offset) };
            a.output_count += 1;
            self.count(COPIED, 64);
        }
    }
    /// A block not heard (RFC 0045): each channel's last sample heard fades to zero over about 1 ms, then silence, and the
    /// next block heard fades in over as long (a restart's 10 ms fade-in left as it is).
    fn fade_out(&self, outputs: *const *mut f32, no: u32, frames: u32) {
        let a = self.audio();
        let n = 1u32.max((self.process().rate() * 0.001) as u32);
        if !outputs.is_null() {
            for c in 0..no {
                // SAFETY: the engine's outputs, no of them, each frames long.
                let out = unsafe { channel(outputs, c) };
                if out.is_null() {
                    continue;
                }
                let from = a.last.get(c as usize).copied().unwrap_or(0.0);
                // SAFETY: as above.
                let o = unsafe { std::slice::from_raw_parts_mut(out, frames as usize) };
                for (f, v) in o.iter_mut().enumerate() {
                    let f = f as u32;
                    *v = if a.faded_out + f < n { from * (n - 1 - a.faded_out - f) as f32 / n as f32 } else { 0.0 };
                }
            }
        }
        a.faded_out = n.min(a.faded_out + frames);
        if a.faded >= a.fade_frames {
            a.fade_frames = n;
        }
        a.faded = 0;
    }
    /// Adds an event to the carry, in order; at the block's start when it waits for a later block (its SysEx bytes copied).
    /// Bounded as one block's events: when full, the oldest event that is not a release goes (RFC 0045). False: a release was
    /// lost.
    fn carry(&self, event: &Event, later: bool) -> bool {
        let a = self.audio();
        let mut e = *event;
        if later {
            e.header_mut().time = 0;
            if is_sysex(&e) && a.carried_bytes.as_mut().is_none_or(|b| !b.hold(&mut e)) {
                self.carry_drops.fetch_add(1, Relaxed);
                return true;
            }
        }
        if a.carried_count == MAX_EVENTS {
            self.carry_drops.fetch_add(1, Relaxed);
            let n = a.carried_count as usize;
            let mut i = 0;
            while i < n && is_release(&a.carried[i]) {
                i += 1;
            }
            if i == n {
                return !is_release(&e); // all releases: a release in drops itself, anything else goes
            }
            a.carried.copy_within(i + 1..n, i);
            a.carried_count -= 1;
        }
        a.carried[a.carried_count as usize] = e;
        a.carried_count += 1;
        true
    }

    // ---- RFC 0045's extra block ----
    // Each call plays the block handed a call earlier, so the node sounds exactly one block late. The block in flight is
    // taken at the call's start when it is done, and the call's own block handed at once; otherwise the call's block is kept
    // (staged), and finish_delayed, which the graph calls after the wave's other workers, waits for the one in flight to the
    // deadline the graph sets for it, then hands the kept block. A block that misses even that is faded; the block kept
    // behind it goes to the worker as soon as the worker is free and is heard in that call when what the worker's blocks
    // usually take fits before the deadline, else its sound is given up too, its events going with the call's own block.

    /// The held buffer the block in flight is not in.
    fn spare(&self) -> *const *mut f32 {
        let a = self.audio();
        let base = a.held_pointers.as_ptr();
        // SAFETY: held_pointers holds two sets of out_channels.
        if a.started_outputs == base {
            unsafe { base.add(self.out_channels as usize) }
        } else {
            base
        }
    }
    /// Hands the idle worker a block into the spare buffer, a panic waiting for it first.
    fn hand_delayed(
        &self,
        inputs: *const *const f32,
        ni: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
        offset: u32,
    ) {
        let a = self.audio();
        let p = self.process();
        if self.panic_later.swap(false, AcqRel) && !p.failed.load(SeqCst) {
            self.shared().panic.store(1, Release);
        }
        // shortcut: a block longer than the worker's is silenced here; a realtime block never is, only an offline one.
        let fits = frames <= p.frames;
        let next = self.spare();
        a.kept = true;
        a.previous = if fits && self.start(inputs, ni, next, a.play_channels.min(self.out_channels), frames, events, count, transport, offset) {
            Previous::Started
        } else {
            Previous::NotStarted
        };
        if a.previous == Previous::NotStarted {
            a.not_started_kept = fits && a.kept;
            a.started_outputs = next;
            a.started_frames = frames.min(p.frames);
        }
    }
    /// The call's block kept to hand over later: its inputs, events (SysEx bytes copied) and transport.
    fn stage(&self, inputs: *const *const f32, ni: u32, frames: u32, events: *const Event, count: u32, transport: *const clap_event_transport, offset: u32) {
        let a = self.audio();
        a.staged_frames = frames;
        a.staged_offset = offset;
        let n = frames.min(self.process().frames);
        for c in 0..self.in_channels {
            // SAFETY: the engine's inputs (ni of them) and our staged planes, each at least n long.
            unsafe {
                let from = if !inputs.is_null() && c < ni { channel(inputs.cast::<*mut f32>(), c) } else { std::ptr::null_mut() };
                let to = a.staged_in_pointers[c as usize];
                if from.is_null() {
                    fill(to, n, 0.0);
                } else {
                    copy(from, to, n);
                }
            }
        }
        if let Some(b) = &mut a.staged_bytes {
            b.used = 0;
        }
        a.staged_count = 0;
        if !events.is_null() {
            for i in 0..count.min(MAX_EVENTS) as usize {
                // SAFETY: the engine's events, count of them.
                let mut e = unsafe { *events.add(i) };
                if is_sysex(&e) && a.staged_bytes.as_mut().is_none_or(|b| !b.hold(&mut e)) {
                    self.sysex_drops.fetch_add(1, Relaxed);
                    continue;
                }
                a.staged[a.staged_count as usize] = e;
                a.staged_count += 1;
            }
        }
        a.staged_has_transport = !transport.is_null();
        // SAFETY: zeros, then the engine's transport copied whole.
        a.staged_transport = unsafe { std::mem::zeroed() };
        if !transport.is_null() {
            // SAFETY: as above.
            unsafe { std::ptr::copy_nonoverlapping(transport, &mut a.staged_transport, 1) };
        }
    }
    fn hand_staged(&self) {
        let a = self.audio();
        let transport: *const clap_event_transport = if a.staged_has_transport { &a.staged_transport } else { std::ptr::null() };
        self.hand_delayed(
            a.staged_in_pointers.as_ptr().cast(),
            self.in_channels,
            a.staged_frames,
            a.staged.as_ptr(),
            a.staged_count,
            transport,
            a.staged_offset,
        );
    }
    fn start_delayed(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
        offset: u32,
    ) {
        let a = self.audio();
        let p = self.process();
        a.play_outputs = outputs;
        a.play_channels = no;
        a.play_frames = frames;
        a.deferred = false;
        a.played = std::ptr::null();
        // Nothing the worker had before it failed or restarted is heard.
        let stale = p.failed.load(SeqCst) || p.generation.load(SeqCst) != a.generation;
        if a.previous == Previous::Waiting {
            if stale {
                a.previous = Previous::NotStarted;
                a.not_started_kept = false;
            } else if self.shared().done.load(Acquire) == a.sequence {
                // Free again: the block kept behind a missed one goes now and is heard in this call, when what a block
                // usually takes fits before the deadline.
                if a.deadline == 0 || sys::steady_ns() + a.run_ns < a.deadline {
                    self.hand_staged();
                    if a.previous == Previous::Started {
                        self.stage(inputs, ni, frames, events, count, transport, offset);
                        a.deferred = true;
                        return;
                    }
                } else {
                    // It would miss too, and every block after it: its sound is given up, its events go with this call's
                    // block, handed now with a whole period more, and the part is in step again.
                    self.silent.fetch_add(1, Relaxed);
                    let mut kept = true;
                    for i in 0..a.staged_count as usize {
                        let e = a.staged[i];
                        kept = self.carry(&e, true) && kept;
                    }
                    a.played_ok = false;
                    a.played_kept = kept;
                    self.hand_delayed(inputs, ni, frames, events, count, transport, offset);
                    return;
                }
            } else {
                // Still busy: the kept block is not heard; its events go with the next block handed.
                self.silent.fetch_add(1, Relaxed);
                self.busy_blocks.fetch_add(1, Relaxed);
                let mut kept = true;
                for i in 0..a.staged_count as usize {
                    let e = a.staged[i];
                    kept = self.carry(&e, true) && kept;
                }
                a.played_ok = false;
                a.played_kept = kept;
                self.stage(inputs, ni, frames, events, count, transport, offset);
                return;
            }
        }
        let mut kept = true;
        if a.previous == Previous::Started {
            self.busy.store(true, SeqCst);
            if stale {
                self.busy.store(false, SeqCst);
                a.played_ok = false;
                kept = false;
            } else if self.shared().done.load(Acquire) == a.sequence {
                a.kept = true;
                a.played_ok = self.finish(true);
                kept = a.kept;
                a.played = a.started_outputs;
                a.played_frames = a.started_frames;
            } else {
                self.stage(inputs, ni, frames, events, count, transport, offset);
                a.deferred = true;
                return; // waited for in finish_delayed
            }
        } else if a.previous == Previous::NotStarted {
            a.played_ok = false;
            kept = a.not_started_kept;
        } else {
            a.played_ok = true; // a first block is silent
        }
        a.played_kept = kept;
        self.hand_delayed(inputs, ni, frames, events, count, transport, offset);
    }
    fn finish_delayed(&self) -> bool {
        let a = self.audio();
        if a.deferred {
            self.busy.store(true, SeqCst);
            a.kept = true;
            // Waited for to the deadline the graph gives it: the callback's less what the plugins after it took.
            a.played_ok = self.finish(false); // its sound, or (missed) the fade
            a.played_kept = a.kept;
            a.played = a.started_outputs;
            a.played_frames = a.started_frames;
            if self.shared().done.load(Acquire) == a.sequence {
                self.hand_staged();
            } else {
                a.previous = Previous::Waiting;
            }
        }
        if a.played.is_null() && !a.played_ok {
            self.fade_out(a.play_outputs, a.play_channels, a.play_frames);
        } else {
            for c in 0..a.play_channels {
                // SAFETY: the call's outputs, play_channels of them, each play_frames long; played holds the block's planes.
                unsafe {
                    let out = channel(a.play_outputs, c);
                    if out.is_null() {
                        continue;
                    }
                    // shortcut: a block of another length than the last plays what the last had, then silence; a device's
                    // blocks keep one length.
                    let n = if !a.played.is_null() && c < self.out_channels { a.played_frames.min(a.play_frames) } else { 0 };
                    if n != 0 {
                        copy(channel(a.played, c), out, n);
                    }
                    fill(out.add(n as usize), a.play_frames - n, 0.0);
                }
            }
        }
        a.played_ok
    }

    /// The waiting limits into the block, each context under the worker's ID for it; false while the IDs are being
    /// republished, to try again at the next block. A context the worker does not know is left out.
    fn share_limits(&self) -> bool {
        let a = self.audio();
        let s = self.s();
        let version = self.id_version.load(Acquire);
        if version & 1 != 0 {
            return false;
        }
        let known = (self.id_count.load(Relaxed) as usize).min(MAX_IDS);
        let mut n = 0;
        for i in 0..a.voice_context_count as usize {
            let mut c = a.voice_contexts[i];
            if self.contexts != 0 && c.context != SELECTED {
                let mut j = 0;
                while j < known && (self.id_table[j].load(Relaxed) >> 32) as u32 != c.context {
                    j += 1;
                }
                if j == known {
                    continue;
                }
                c.context = self.id_table[j].load(Relaxed) as u32;
            }
            s.voiceContexts[n] = c;
            n += 1;
        }
        fence(Acquire);
        if self.id_version.load(Relaxed) != version {
            return false;
        }
        s.voiceLimit = a.voice_limit;
        s.voiceContextCount = n as u32;
        true
    }

    // ---- What a restart replays ----

    fn forget_sent(&self, slot: usize) {
        let a = self.audio();
        let mut i = slot;
        while i < a.sent_kinds.len() {
            a.sent_kinds[i] = 0;
            i += 17;
        }
    }
    fn track(&self, events: *const Event, count: u32) {
        let a = self.audio();
        if self.controls_reset.swap(false, Acquire) {
            a.channels = [Channel::new(); 16];
        }
        for slot in 0..17 {
            let n = self.selections[slot].load(Acquire);
            if n != a.selections_seen[slot] {
                a.selections_seen[slot] = n;
                if slot != 0 {
                    self.forget_sent(slot);
                } else {
                    for all in 0..17 {
                        self.forget_sent(all);
                    }
                }
            }
        }
        for i in 0..count as usize {
            // SAFETY: the engine's events, count of them.
            self.track_one(unsafe { &*events.add(i) });
        }
    }
    fn track_one(&self, event: &Event) {
        let a = self.audio();
        let h = event.header();
        if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
            return;
        }
        if h.type_ == CLAP_EVENT_MIDI {
            let m = event.get::<clap_event_midi>();
            if m.port_index != 0 {
                return;
            }
            let c = &mut a.channels[(m.data[0] & 15) as usize];
            match m.data[0] & 0xf0 {
                0xb0 => {
                    for (i, k) in KEPT_CONTROLLERS.iter().enumerate() {
                        if m.data[1] == *k {
                            c.cc[i] = i16::from(m.data[2] & 127);
                        }
                    }
                }
                0xd0 => c.pressure = i16::from(m.data[1] & 127),
                0xe0 => c.bend = i32::from(m.data[2] & 127) << 7 | i32::from(m.data[1] & 127),
                _ => {}
            }
        } else if h.type_ == CLAP_EVENT_NOTE_EXPRESSION {
            let x = event.get::<clap_event_note_expression>();
            if x.note_id != -1 || x.key != -1 || x.channel < 0 || x.channel > 15 || x.expression_id < 0 || x.expression_id > 6 {
                return;
            }
            let c = &mut a.channels[x.channel as usize];
            c.expression[x.expression_id as usize] = x.value;
            c.expressed |= 1 << x.expression_id;
        } else if h.type_ == CLAP_EVENT_PARAM_VALUE || h.type_ == CLAP_EVENT_PARAM_MOD {
            let value = h.type_ == CLAP_EVENT_PARAM_VALUE;
            let v = event.get::<clap_event_param_value>();
            let m = event.get::<clap_event_param_mod>();
            let (id, note, key, channel) = if value { (v.param_id, v.note_id, v.key, v.channel) } else { (m.param_id, m.note_id, m.key, m.channel) };
            if note != -1 || key != -1 || !(-1..=15).contains(&channel) {
                return;
            }
            let Some(&i) = self.index.get(&id) else { return };
            let at = i as usize * 17 + (channel + 1) as usize;
            if at >= a.sent_kinds.len() {
                return;
            }
            if value {
                a.sent_values[at] = v.value;
                a.sent_kinds[at] |= 1;
            } else {
                a.sent_modulation[at] = m.amount;
                a.sent_kinds[at] |= 2;
            }
        }
    }
    /// The replay after a restart, into the block's events from `at`; returns the new count, at most `capacity`.
    /// shortcut: what does not fit the block's events after its own is dropped; carry it to the next block if a plugin ever
    /// keeps that much.
    fn replay(&self, mut at: u32, capacity: u32) -> u32 {
        let a = self.audio();
        let s = self.s();
        let mut put = |e: Event| {
            if at < capacity {
                *host(&mut s.events[at as usize]) = e;
                at += 1;
            }
        };
        for ch in 0..16u8 {
            let c = a.channels[ch as usize];
            for (i, k) in KEPT_CONTROLLERS.iter().enumerate() {
                if c.cc[i] >= 0 {
                    put(Event::midi(0xb0 | ch, *k, c.cc[i] as u8, 0, 0));
                }
            }
            if c.bend >= 0 {
                put(Event::midi(0xe0 | ch, (c.bend & 127) as u8, (c.bend >> 7) as u8, 0, 0));
            }
            if c.pressure >= 0 {
                put(Event::midi(0xd0 | ch, c.pressure as u8, 0, 0, 0));
            }
            for x in 0..7i16 {
                if c.expressed >> x & 1 != 0 {
                    // SAFETY: plain old data, all zeros valid.
                    let mut e: clap_event_note_expression = unsafe { std::mem::zeroed() };
                    e.header = clap_event_header {
                        size: size_of::<clap_event_note_expression>() as u32,
                        time: 0,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        type_: CLAP_EVENT_NOTE_EXPRESSION,
                        flags: 0,
                    };
                    e.expression_id = i32::from(x);
                    e.note_id = -1;
                    e.port_index = -1;
                    e.channel = i16::from(ch);
                    e.key = -1;
                    e.value = c.expression[x as usize];
                    put(Event::from(&e));
                }
            }
        }
        for at2 in 0..a.sent_kinds.len() {
            let id = a.sent_ids[at2 / 17];
            let channel = (at2 % 17) as i16 - 1;
            if a.sent_kinds[at2] & 1 != 0 {
                // SAFETY: as above.
                let mut v: clap_event_param_value = unsafe { std::mem::zeroed() };
                v.header = clap_event_header {
                    size: size_of::<clap_event_param_value>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    type_: CLAP_EVENT_PARAM_VALUE,
                    flags: 0,
                };
                v.param_id = id;
                v.note_id = -1;
                v.port_index = -1;
                v.channel = channel;
                v.key = -1;
                v.value = a.sent_values[at2];
                put(Event::from(&v));
            }
            if a.sent_kinds[at2] & 2 != 0 && a.sent_modulation[at2] != 0.0 {
                // SAFETY: as above.
                let mut m: clap_event_param_mod = unsafe { std::mem::zeroed() };
                m.header = clap_event_header {
                    size: size_of::<clap_event_param_mod>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    type_: CLAP_EVENT_PARAM_MOD,
                    flags: 0,
                };
                m.param_id = id;
                m.note_id = -1;
                m.port_index = -1;
                m.channel = channel;
                m.key = -1;
                m.amount = a.sent_modulation[at2];
                put(Event::from(&m));
            }
        }
        at
    }
}

/// A block's outcome from the times the engine saw (realtime.h's BlockOutcome).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BlockOutcome {
    OnTime,
    Late,
    Silent,
}
/// realtime.h's blockOutcome: a block done when the engine came for it is on time, however long since; found done within the
/// allowance on time, past it late (and played); never found done, silent.
fn block_outcome(ready: bool, done: bool, elapsed: i64, allowance: i64) -> BlockOutcome {
    if ready {
        BlockOutcome::OnTime
    } else if !done {
        BlockOutcome::Silent
    } else if elapsed > allowance {
        BlockOutcome::Late
    } else {
        BlockOutcome::OnTime
    }
}

/// A channel's last sample, kept as where a fade out starts: never one past the output bound (the guard may not see the fade).
fn fade_start(x: f32) -> f32 {
    if x.abs() <= crate::audio::OUTPUT_BOUND {
        x
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn block_outcomes() {
        let allowance = 1_333_000; // 1333 us
        assert_eq!(block_outcome(true, true, 5_000_000, allowance), BlockOutcome::OnTime, "done when the engine came for it, however long since");
        assert_eq!(block_outcome(false, true, 1_333_000, allowance), BlockOutcome::OnTime, "found done by the allowance");
        assert_eq!(block_outcome(false, true, 1_334_000, allowance), BlockOutcome::Late, "found done past the allowance is late, and played");
        assert_eq!(block_outcome(false, true, 3_750_000, allowance), BlockOutcome::Late);
        assert_eq!(block_outcome(false, false, 1_333_000, allowance), BlockOutcome::Silent, "never found done is silent");
        assert_eq!(block_outcome(false, false, 200_000, allowance), BlockOutcome::Silent);
    }
    #[test]
    fn a_fade_starts_from_a_bounded_sample() {
        assert_eq!(fade_start(0.5), 0.5);
        assert_eq!(fade_start(-1e6), -1e6);
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e7, -2e6] {
            assert_eq!(fade_start(x), 0.0, "{x}");
        }
    }
    #[test]
    fn lists() {
        assert!(listed(Some("a,org.x,b"), b"org.x"));
        assert!(!listed(Some("org.xy"), b"org.x"));
        assert!(!listed(None, b"org.x"));
    }
    #[test]
    fn releases() {
        assert!(is_release(&Event::midi(0x80, 60, 0, 0, 0)));
        assert!(is_release(&Event::midi(0x90, 60, 0, 0, 0)));
        assert!(!is_release(&Event::midi(0x90, 60, 1, 0, 0)));
        assert!(is_release(&Event::midi(0xb0, 64, 10, 0, 0)));
        assert!(!is_release(&Event::midi(0xb0, 64, 100, 0, 0)));
    }
}
