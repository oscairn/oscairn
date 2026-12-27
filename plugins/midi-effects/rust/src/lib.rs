// SPDX-License-Identifier: AGPL-3.0-or-later
//! Port of `plugins/midi-effects/midi_effect.cpp` (Oscairn Transpose and Oscairn MIDI Delay) onto the Rust plugin
//! SDK's CLAP bindings. The C++ source is the specification; every state transition, bound and byte format here
//! follows it function by function.
//!
//! The SDK's `Plugin` trait has no note-event output, so this crate uses the SDK's `clap_sys` bindings, `CLAP_VERSION`
//! and `Param` table directly and exports the same CLAP entry, factory and plugin callbacks the C++ module does.

use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::clap_sys::events::*;
use oscairn_plugin::clap_sys::ext::audio_ports::*;
use oscairn_plugin::clap_sys::ext::note_ports::*;
use oscairn_plugin::clap_sys::ext::params::*;
use oscairn_plugin::clap_sys::ext::state::*;
use oscairn_plugin::clap_sys::factory::plugin_factory::*;
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::id::clap_id;
use oscairn_plugin::clap_sys::plugin::*;
use oscairn_plugin::clap_sys::plugin_features::CLAP_PLUGIN_FEATURE_NOTE_EFFECT;
use oscairn_plugin::clap_sys::process::*;
use oscairn_plugin::clap_sys::stream::*;
use oscairn_plugin::{Param, CLAP_VERSION};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::mem::size_of;
use std::ptr::{self, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};

unsafe extern "C" {
    fn snprintf(s: *mut c_char, n: usize, format: *const c_char, ...) -> c_int;
}

/// The compile-time constants the C++ source sets with `OSCAIRN_MIDI_DELAY`.
#[derive(Clone, Copy)]
pub struct Spec {
    pub delayed: bool,
    pub id: &'static CStr,
    pub name: &'static CStr,
    pub param_name: &'static str,
    pub min: i32,
    pub max: i32,
    pub default: i32,
    pub format: &'static CStr,
}

pub const TRANSPOSE: Spec = Spec {
    delayed: false,
    id: c"org.oscairn.transpose",
    name: c"Oscairn Transpose",
    param_name: "Transpose",
    min: -48,
    max: 48,
    default: 0,
    format: c"%+.0f st",
};

pub const MIDI_DELAY: Spec = Spec {
    delayed: true,
    id: c"org.oscairn.midi-delay",
    name: c"Oscairn MIDI Delay",
    param_name: "Delay (ms)",
    min: 0,
    max: 2000,
    default: 250,
    format: c"%.0f ms",
};

pub const fn spec<const DELAYED: bool>() -> Spec {
    if DELAYED {
        MIDI_DELAY
    } else {
        TRANSPOSE
    }
}

pub const TRANSPOSE_PARAM: Param = Param::new(1, "Transpose", -48.0, 48.0, 0.0).stepped();
pub const MIDI_DELAY_PARAM: Param = Param::new(1, "Delay (ms)", 0.0, 2000.0, 250.0).stepped();

pub const fn param<const DELAYED: bool>() -> Param {
    if DELAYED {
        MIDI_DELAY_PARAM
    } else {
        TRANSPOSE_PARAM
    }
}

const fn zeroed_header() -> clap_event_header {
    clap_event_header { size: 0, time: 0, space_id: 0, type_: 0, flags: 0 }
}

const ZERO_NOTE: clap_event_note = clap_event_note { header: zeroed_header(), note_id: 0, port_index: 0, channel: 0, key: 0, velocity: 0.0 };

#[derive(Clone, Copy)]
struct Voice {
    input: clap_event_note,
    output_id: i32,
    output_key: i16,
    used: bool,
    held: bool,
    started: bool,
    off_delivered: bool,
    midi: bool,
}

const EMPTY_VOICE: Voice = Voice { input: ZERO_NOTE, output_id: 0, output_key: 0, used: false, held: false, started: false, off_delivered: false, midi: false };

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Packet {
    bytes: [u8; 64],
    due: u64,
    order: u64,
    voice: i32,
}

impl Packet {
    const EMPTY: Packet = Packet { bytes: [0; 64], due: 0, order: 0, voice: -1 };
}

const VOICES: usize = 128;
const QUEUE: usize = 1024;

/// State the audio thread mutates. Main-thread calls touch only the atomics on `Processor`, so a shared
/// `&Processor` never aliases this state; `process` (and `activate`, which CLAP serializes against
/// processing) takes a `&mut Audio` out of the `UnsafeCell`.
struct Audio {
    rate: f64,
    voices: [Voice; VOICES],
    queue: [Packet; QUEUE],
    queued: usize,
    pedal: [bool; 16],
    clock: u64,
    order: u64,
    delay: u64,
    next_id: i32,
    playing: bool,
    transport_seen: bool,
}

impl Audio {
    const fn new() -> Self {
        Audio {
            rate: 48000.0,
            voices: [EMPTY_VOICE; VOICES],
            queue: [Packet::EMPTY; QUEUE],
            queued: 0,
            pedal: [false; 16],
            clock: 0,
            order: 0,
            delay: 0,
            next_id: 0,
            playing: false,
            transport_seen: false,
        }
    }
}

/// One plugin instance. The layout and the state fields mirror `Processor` in `midi_effect.cpp`.
pub struct Processor<const DELAYED: bool> {
    pub api: clap_plugin,
    value: AtomicI32,
    panic: AtomicBool,
    audio: UnsafeCell<Audio>,
}

fn read_header(p: *const clap_event_header) -> clap_event_header {
    // SAFETY: the caller's pointer heads a CLAP event header; read_unaligned tolerates a hostile host's alignment.
    unsafe { ptr::read_unaligned(p) }
}

fn copy_event_bytes<T>(h: *const clap_event_header) -> T {
    let mut e = unsafe { std::mem::zeroed::<T>() };
    // SAFETY: the caller checked the event's size is at least size_of::<T>().
    unsafe { ptr::copy_nonoverlapping(h.cast::<u8>(), (&mut e as *mut T).cast::<u8>(), size_of::<T>()) };
    e
}

fn copy_str(s: &str, to: &mut [c_char]) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(to.len().saturating_sub(1));
    for (d, b) in to.iter_mut().zip(bytes[..n].iter()) {
        *d = *b as c_char;
    }
    if let Some(end) = to.get_mut(n) {
        *end = 0;
    }
}

impl Audio {
    fn less(a: &Packet, b: &Packet) -> bool {
        a.due < b.due || (a.due == b.due && a.order < b.order)
    }

    fn sift_up(&mut self, mut i: usize) {
        while i > 0 {
            let parent = (i - 1) / 2;
            if Self::less(&self.queue[i], &self.queue[parent]) {
                self.queue.swap(i, parent);
                i = parent;
            } else {
                break;
            }
        }
    }

    fn sift_down(&mut self, mut i: usize, n: usize) {
        loop {
            let left = i * 2 + 1;
            if left >= n {
                break;
            }
            let mut smallest = left;
            let right = left + 1;
            if right < n && Self::less(&self.queue[right], &self.queue[left]) {
                smallest = right;
            }
            if Self::less(&self.queue[smallest], &self.queue[i]) {
                self.queue.swap(i, smallest);
                i = smallest;
            } else {
                break;
            }
        }
    }

    fn pop_min(&mut self) -> Option<Packet> {
        if self.queued == 0 {
            return None;
        }
        let last = self.queued - 1;
        self.queue.swap(0, last);
        self.queued = last;
        if last > 0 {
            self.sift_down(0, last);
        }
        Some(self.queue[last])
    }

    fn send_ptr(&mut self, panic: &AtomicBool, out: *const clap_output_events, event: *const u8, time: u32) -> bool {
        if event.is_null() {
            return false;
        }
        // SAFETY: every event this plugin sends starts with the CLAP header's u32 size.
        let size = unsafe { ptr::read_unaligned(event.cast::<u32>()) };
        let mut p = Packet::EMPTY;
        let n = (size as usize).min(64);
        if n > 0 {
            // SAFETY: the event has `size` bytes, at least n.
            unsafe { ptr::copy_nonoverlapping(event, p.bytes.as_mut_ptr(), n) };
        }
        // SAFETY: bytes is 64 bytes, aligned to 8; offset 4 holds header.time.
        unsafe { ptr::write_unaligned(p.bytes.as_mut_ptr().add(4).cast::<u32>(), time) };
        let pushed = if out.is_null() {
            false
        } else {
            // SAFETY: the host's output list for this call; try_push copies the event before returning.
            unsafe { (*out).try_push.map_or(false, |f| f(out, p.bytes.as_ptr().cast::<clap_event_header>())) }
        };
        if !pushed {
            panic.store(true, Relaxed);
            false
        } else {
            true
        }
    }

    fn send_typed<T>(&mut self, panic: &AtomicBool, out: *const clap_output_events, event: &T, time: u32) -> bool {
        self.send_ptr(panic, out, (event as *const T).cast::<u8>(), time)
    }

    fn schedule_ptr(&mut self, panic: &AtomicBool, event: *const u8, due: u64, voice: i32) -> bool {
        if self.queued == QUEUE {
            panic.store(true, Relaxed);
            return false;
        }
        // SAFETY: the event pointer heads a CLAP event whose first field is the header size.
        let size = unsafe { ptr::read_unaligned(event.cast::<u32>()) };
        let idx = self.queued;
        let p = &mut self.queue[idx];
        if size > 0 {
            let n = (size as usize).min(64);
            // SAFETY: the event has `size` bytes, at least n; the packet has 64 bytes.
            unsafe { ptr::copy_nonoverlapping(event, p.bytes.as_mut_ptr(), n) };
        }
        p.due = due;
        p.order = self.order;
        self.order = self.order.wrapping_add(1);
        p.voice = voice;
        self.queued += 1;
        self.sift_up(idx);
        true
    }

    fn schedule_typed<T>(&mut self, panic: &AtomicBool, event: &T, due: u64, voice: i32) -> bool {
        self.schedule_ptr(panic, (event as *const T).cast::<u8>(), due, voice)
    }

    fn matches(v: &Voice, note: i32, channel: i16, key: i16) -> bool {
        v.used && (note < 0 || note == v.input.note_id) && (channel < 0 || channel == v.input.channel) && (key < 0 || key == v.input.key)
    }

    fn end(&mut self, panic: &AtomicBool, i: usize, time: u32, out: *const clap_output_events) {
        let mut e = self.voices[i].input;
        e.header.type_ = CLAP_EVENT_NOTE_END;
        self.send_typed(panic, out, &e, time);
        self.voices[i].used = false;
        let mut write = 0usize;
        for read in 0..self.queued {
            if self.queue[read].voice != i as i32 {
                if write != read {
                    self.queue[write] = self.queue[read];
                }
                write += 1;
            }
        }
        self.queued = write;
        let n = self.queued;
        let mut start = n / 2;
        while start > 0 {
            start -= 1;
            self.sift_down(start, n);
        }
    }

    fn recover(&mut self, panic: &AtomicBool, time: u32, out: *const clap_output_events) {
        self.queued = 0;
        for v in self.voices.iter_mut() {
            v.used = false;
        }
        self.pedal = [false; 16];
        self.next_id = 0;
        panic.store(false, Relaxed);
        let mut e: clap_event_note = unsafe { std::mem::zeroed() };
        e.header =
            clap_event_header { size: size_of::<clap_event_note>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_NOTE_CHOKE, flags: 0 };
        e.note_id = -1;
        e.channel = -1;
        e.key = -1;
        e.port_index = 0;
        self.send_typed(panic, out, &e, time);
        e.header.type_ = CLAP_EVENT_NOTE_END;
        self.send_typed(panic, out, &e, time);
        for channel in 0u8..16 {
            let mut m: clap_event_midi = unsafe { std::mem::zeroed() };
            m.header =
                clap_event_header { size: size_of::<clap_event_midi>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_MIDI, flags: 0 };
            m.port_index = 0;
            m.data[0] = 0xb0 | channel;
            m.data[1] = 64;
            self.send_typed(panic, out, &m, time);
        }
    }

    fn note<const DELAYED: bool>(
        &mut self,
        value: &AtomicI32,
        panic: &AtomicBool,
        mut event: clap_event_note,
        time: u32,
        out: *const clap_output_events,
        midi: bool,
    ) {
        if event.port_index < -1
            || event.port_index > 0
            || event.channel < -1
            || event.channel > 15
            || event.key < -1
            || event.key > 127
            || !event.velocity.is_finite()
        {
            return;
        }
        if event.header.type_ == CLAP_EVENT_NOTE_ON {
            if event.channel < 0 || event.key < 0 {
                return;
            }
            let key = i32::from(event.key) + if DELAYED { 0 } else { value.load(Relaxed) };
            if !(0..=127).contains(&key) {
                event.header.type_ = CLAP_EVENT_NOTE_END;
                self.send_typed(panic, out, &event, time);
                return;
            }
            let mut free = None;
            for i in 0..VOICES {
                if !self.voices[i].used {
                    free = Some(i);
                    break;
                }
            }
            let Some(i) = free else {
                panic.store(true, Relaxed);
                return;
            };
            if self.next_id == i32::MAX {
                panic.store(true, Relaxed);
                return;
            }
            let output_id = self.next_id;
            self.next_id += 1;
            self.voices[i] = Voice { input: event, output_id, output_key: key as i16, used: true, held: true, started: false, off_delivered: false, midi };
            event.key = key as i16;
            event.note_id = output_id;
            let due = self.clock.wrapping_add(u64::from(time)).wrapping_add(self.delay);
            self.schedule_typed(panic, &event, due, i as i32);
            return;
        }
        let mut oldest: i32 = -1;
        if midi {
            for i in 0..VOICES {
                let v = &self.voices[i];
                if v.midi && v.held && Self::matches(v, -1, event.channel, event.key) {
                    if oldest < 0 || v.output_id < self.voices[oldest as usize].output_id {
                        oldest = i as i32;
                    }
                }
            }
        }
        for i in 0..VOICES {
            let v = self.voices[i];
            if !Self::matches(&v, event.note_id, event.channel, event.key) || (midi && i as i32 != oldest) {
                continue;
            }
            let mut e = event;
            e.port_index = 0;
            e.key = v.output_key;
            e.channel = v.input.channel;
            e.note_id = v.output_id;
            if event.header.type_ == CLAP_EVENT_NOTE_CHOKE {
                if v.started {
                    self.send_typed(panic, out, &e, time);
                }
                self.end(panic, i, time, out);
            } else if v.held {
                self.voices[i].held = false;
                let due = self.clock.wrapping_add(u64::from(time)).wrapping_add(self.delay);
                self.schedule_typed(panic, &e, due, i as i32);
            }
        }
    }

    fn expression(&mut self, panic: &AtomicBool, event: clap_event_note_expression, time: u32) {
        if event.port_index > 0 || !event.value.is_finite() {
            return;
        }
        for i in 0..VOICES {
            let v = self.voices[i];
            if Self::matches(&v, event.note_id, event.channel, event.key) {
                let mut e = event;
                e.port_index = 0;
                e.key = v.output_key;
                e.channel = v.input.channel;
                e.note_id = v.output_id;
                let due = self.clock.wrapping_add(u64::from(time)).wrapping_add(self.delay);
                self.schedule_typed(panic, &e, due, i as i32);
            }
        }
    }

    fn input<const DELAYED: bool>(&mut self, value: &AtomicI32, panic: &AtomicBool, h: *const clap_event_header, time: u32, out: *const clap_output_events) {
        if h.is_null() {
            return;
        }
        let header = read_header(h);
        if header.space_id != CLAP_CORE_EVENT_SPACE_ID || header.size > 64 {
            return;
        }
        match header.type_ {
            CLAP_EVENT_PARAM_VALUE => parameter::<DELAYED>(value, h),
            CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE => {
                if header.size as usize == size_of::<clap_event_note>() {
                    let e: clap_event_note = copy_event_bytes(h);
                    self.note::<DELAYED>(value, panic, e, time, out, false);
                }
            }
            CLAP_EVENT_NOTE_EXPRESSION => {
                if header.size as usize == size_of::<clap_event_note_expression>() {
                    let e: clap_event_note_expression = copy_event_bytes(h);
                    self.expression(panic, e, time);
                }
            }
            CLAP_EVENT_MIDI => {
                if header.size as usize != size_of::<clap_event_midi>() {
                    return;
                }
                let m: clap_event_midi = copy_event_bytes(h);
                if m.port_index != 0 || m.data[1] > 127 || m.data[2] > 127 {
                    return;
                }
                let kind = m.data[0] & 0xf0;
                let channel = i16::from(m.data[0] & 0x0f);
                if kind == 0x90 || kind == 0x80 || (kind == 0xb0 && (m.data[1] == 120 || m.data[1] == 123)) {
                    let on = kind == 0x90 && m.data[2] != 0;
                    let type_ = if on {
                        CLAP_EVENT_NOTE_ON
                    } else if kind == 0xb0 && m.data[1] == 120 {
                        CLAP_EVENT_NOTE_CHOKE
                    } else {
                        CLAP_EVENT_NOTE_OFF
                    };
                    let mut e: clap_event_note = unsafe { std::mem::zeroed() };
                    e.header =
                        clap_event_header { size: size_of::<clap_event_note>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: header.flags };
                    e.note_id = -1;
                    e.channel = channel;
                    e.key = if kind == 0xb0 { -1 } else { i16::from(m.data[1]) };
                    e.velocity = f64::from(m.data[2]) / 127.0;
                    self.note::<DELAYED>(value, panic, e, time, out, kind != 0xb0);
                } else if kind == 0xa0 || kind == 0xd0 {
                    let mut e: clap_event_note_expression = unsafe { std::mem::zeroed() };
                    e.header = clap_event_header {
                        size: size_of::<clap_event_note_expression>() as u32,
                        time,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        type_: CLAP_EVENT_NOTE_EXPRESSION,
                        flags: header.flags,
                    };
                    e.expression_id = CLAP_NOTE_EXPRESSION_PRESSURE;
                    e.note_id = -1;
                    e.channel = channel;
                    e.key = if kind == 0xa0 { i16::from(m.data[1]) } else { -1 };
                    e.value = f64::from(if kind == 0xa0 { m.data[2] } else { m.data[1] }) / 127.0;
                    self.expression(panic, e, time);
                } else {
                    let due = self.clock.wrapping_add(u64::from(time)).wrapping_add(self.delay);
                    self.schedule_ptr(panic, h.cast::<u8>(), due, -1);
                }
            }
            _ => {}
        }
    }

    fn deliver(&mut self, panic: &AtomicBool, time: u32, out: *const clap_output_events) {
        let now = self.clock.wrapping_add(u64::from(time));
        while self.queued > 0 && self.queue[0].due <= now && !panic.load(Relaxed) {
            let Some(p) = self.pop_min() else { break };
            if !self.send_ptr(panic, out, p.bytes.as_ptr(), time) {
                return;
            }
            let header = read_header(p.bytes.as_ptr().cast::<clap_event_header>());
            if p.voice >= 0 {
                let vi = p.voice as usize;
                if vi >= VOICES {
                    continue;
                }
                if header.type_ == CLAP_EVENT_NOTE_ON {
                    self.voices[vi].started = true;
                }
                if header.type_ == CLAP_EVENT_NOTE_OFF {
                    self.voices[vi].off_delivered = true;
                    let channel = self.voices[vi].input.channel;
                    if channel >= 0 && (channel as usize) < 16 && !self.pedal[channel as usize] {
                        self.end(panic, vi, time, out);
                    }
                }
            } else if header.type_ == CLAP_EVENT_MIDI {
                let m: clap_event_midi = copy_event_bytes(p.bytes.as_ptr().cast::<clap_event_header>());
                if (m.data[0] & 0xf0) == 0xb0 && m.data[1] == 64 {
                    let c = (m.data[0] & 0x0f) as usize;
                    self.pedal[c] = m.data[2] >= 64;
                    if !self.pedal[c] {
                        for i in 0..VOICES {
                            if self.voices[i].used && self.voices[i].off_delivered && self.voices[i].input.channel as usize == c {
                                self.end(panic, i, time, out);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn parameter<const DELAYED: bool>(value: &AtomicI32, h: *const clap_event_header) {
    if h.is_null() {
        return;
    }
    let header = read_header(h);
    if header.space_id != CLAP_CORE_EVENT_SPACE_ID || header.type_ != CLAP_EVENT_PARAM_VALUE || header.size as usize != size_of::<clap_event_param_value>() {
        return;
    }
    let e: clap_event_param_value = copy_event_bytes(h);
    if e.param_id == 1 && e.note_id < 0 && e.key < 0 && e.value.is_finite() {
        let s = spec::<DELAYED>();
        let v = e.value.clamp(f64::from(s.min), f64::from(s.max)) as i32;
        value.store(v.clamp(s.min, s.max), Relaxed);
    }
}

impl<const DELAYED: bool> Processor<DELAYED> {
    pub fn new() -> Self {
        Processor {
            api: clap_plugin {
                desc: descriptor::<DELAYED>(),
                plugin_data: null_mut(),
                init: Some(plugin_init::<DELAYED>),
                destroy: Some(plugin_destroy::<DELAYED>),
                activate: Some(plugin_activate::<DELAYED>),
                deactivate: Some(plugin_deactivate::<DELAYED>),
                start_processing: Some(plugin_start_processing),
                stop_processing: Some(plugin_stop_processing),
                reset: Some(plugin_reset::<DELAYED>),
                process: Some(plugin_process::<DELAYED>),
                get_extension: Some(plugin_get_extension::<DELAYED>),
                on_main_thread: Some(plugin_on_main_thread),
            },
            value: AtomicI32::new(spec::<DELAYED>().default),
            panic: AtomicBool::new(false),
            audio: UnsafeCell::new(Audio::new()),
        }
    }

    pub fn activate(&self, rate: f64) -> bool {
        if !(1.0..=768_000.0).contains(&rate) {
            return false;
        }
        // SAFETY: CLAP serializes activate against process; no `&mut Audio` is live here.
        unsafe {
            (*self.audio.get()).rate = rate;
        }
        true
    }

    pub fn deactivate(&self) {
        self.panic.store(true, Relaxed);
    }

    pub fn reset(&self) {
        self.panic.store(true, Relaxed);
    }

    pub fn value(&self) -> i32 {
        self.value.load(Relaxed)
    }

    pub fn state_bytes(&self) -> [u8; 8] {
        let s = spec::<DELAYED>();
        let v = (self.value.load(Relaxed) - s.min) as u32;
        [b'O', b'M', b'F', b'X', 1, u8::from(DELAYED), (v & 0xff) as u8, ((v >> 8) & 0xff) as u8]
    }

    pub fn load_state_bytes(&self, data: &[u8; 8]) -> bool {
        let s = spec::<DELAYED>();
        let v = s.min + i32::from(data[6]) + (i32::from(data[7]) << 8);
        if &data[0..4] != b"OMFX" || data[4] != 1 || data[5] != u8::from(DELAYED) || v > s.max {
            return false;
        }
        self.value.store(v, Relaxed);
        true
    }

    pub fn process(&self, b: &clap_process) -> clap_process_status {
        let out = b.out_events;
        // SAFETY: CLAP calls process on one thread at a time; main-thread calls touch only `value` and
        // `panic`, never the Audio behind this cell.
        let audio = unsafe { &mut *self.audio.get() };
        if !b.transport.is_null() {
            // SAFETY: the host's transport for this block, or null checked above.
            let transport = unsafe { &*b.transport };
            let playing = transport.flags & CLAP_TRANSPORT_IS_PLAYING != 0;
            if audio.transport_seen && audio.playing && !playing {
                self.panic.store(true, Relaxed);
            }
            audio.playing = playing;
            audio.transport_seen = true;
        }
        if self.panic.load(Relaxed) {
            audio.recover(&self.panic, 0, out);
        }
        let in_events = b.in_events;
        let count = if in_events.is_null() {
            0
        } else {
            // SAFETY: the host's input event list for this call.
            unsafe { (*in_events).size.map_or(0, |f| f(in_events)) }
        };
        let mut event: u32 = 0;
        for frame in 0..b.frames_count {
            audio.deliver(&self.panic, frame, out);
            while event < count {
                let h = if in_events.is_null() {
                    null()
                } else {
                    // SAFETY: the host's input list and a valid index below count.
                    unsafe { (*in_events).get.map_or(null(), |f| f(in_events, event)) }
                };
                if h.is_null() {
                    event += 1;
                    continue;
                }
                let header = read_header(h);
                if header.time > frame {
                    break;
                }
                // Delay changes wait for an idle stream so releases/controllers cannot overtake notes.
                if audio.queued == 0 && audio.voices.iter().all(|v| !v.used) {
                    audio.delay = if DELAYED {
                        // The reference rounds with std::llround (half away from zero) and casts the signed result
                        // to uint64_t; round() plus an i64 cast matches that for every activated sample rate.
                        let samples = (self.value.load(Relaxed) as f64 * audio.rate) / 1000.0;
                        (samples.round() as i64) as u64
                    } else {
                        0
                    };
                }
                audio.input::<DELAYED>(&self.value, &self.panic, h, frame, out);
                event += 1;
                if self.panic.load(Relaxed) {
                    break;
                }
                audio.deliver(&self.panic, frame, out);
            }
            if self.panic.load(Relaxed) {
                audio.recover(&self.panic, frame, out);
                break;
            }
        }
        audio.clock = audio.clock.wrapping_add(u64::from(b.frames_count));
        CLAP_PROCESS_CONTINUE
    }
}

impl<const DELAYED: bool> Default for Processor<DELAYED> {
    fn default() -> Self {
        Self::new()
    }
}

struct Features([*const c_char; 2]);
// SAFETY: the array holds 'static C strings only.
unsafe impl Sync for Features {}
static FEATURES: Features = Features([CLAP_PLUGIN_FEATURE_NOTE_EFFECT.as_ptr(), null()]);

static DESC_TRANSPOSE: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"org.oscairn.transpose".as_ptr(),
    name: c"Oscairn Transpose".as_ptr(),
    vendor: c"Oscairn".as_ptr(),
    url: c"https://github.com/oscairn/oscairn".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"0.1.1".as_ptr(),
    description: c"Sample-timed note processor".as_ptr(),
    features: FEATURES.0.as_ptr(),
};

static DESC_DELAY: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"org.oscairn.midi-delay".as_ptr(),
    name: c"Oscairn MIDI Delay".as_ptr(),
    vendor: c"Oscairn".as_ptr(),
    url: c"https://github.com/oscairn/oscairn".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"0.1.1".as_ptr(),
    description: c"Sample-timed note processor".as_ptr(),
    features: FEATURES.0.as_ptr(),
};

fn descriptor<const DELAYED: bool>() -> *const clap_plugin_descriptor {
    if DELAYED {
        &DESC_DELAY
    } else {
        &DESC_TRANSPOSE
    }
}

/// `f`'s answer, or `fallback` when it panics: a panic must not unwind into the host.
fn caught<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}
unsafe extern "C" fn plugin_init<const DELAYED: bool>(_: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy<const DELAYED: bool>(p: *const clap_plugin) {
    if p.is_null() {
        return;
    }
    // SAFETY: p is this crate's plugin; plugin_data is the Box<Processor> made in factory_create.
    let data = unsafe { (*p).plugin_data };
    if !data.is_null() {
        caught((), || drop(unsafe { Box::from_raw(data.cast::<Processor<DELAYED>>()) }));
    }
}

unsafe extern "C" fn plugin_activate<const DELAYED: bool>(p: *const clap_plugin, rate: f64, _min: u32, _max: u32) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: p is this crate's live plugin; the host serializes activate with process.
    let data = unsafe { (*p).plugin_data };
    if data.is_null() {
        return false;
    }
    // SAFETY: plugin_data points at the Box<Processor<DELAYED>> until destroy.
    caught(false, || unsafe { &*data.cast::<Processor<DELAYED>>() }.activate(rate))
}

unsafe extern "C" fn plugin_deactivate<const DELAYED: bool>(p: *const clap_plugin) {
    if p.is_null() {
        return;
    }
    let data = unsafe { (*p).plugin_data };
    if !data.is_null() {
        // SAFETY: plugin_data points at the live Processor; deactivate only touches its atomic panic flag.
        unsafe { &*data.cast::<Processor<DELAYED>>() }.deactivate();
    }
}

unsafe extern "C" fn plugin_start_processing(_: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn plugin_stop_processing(_: *const clap_plugin) {}

unsafe extern "C" fn plugin_reset<const DELAYED: bool>(p: *const clap_plugin) {
    if p.is_null() {
        return;
    }
    let data = unsafe { (*p).plugin_data };
    if !data.is_null() {
        // SAFETY: as deactivate.
        unsafe { &*data.cast::<Processor<DELAYED>>() }.reset();
    }
}

unsafe extern "C" fn plugin_on_main_thread(_: *const clap_plugin) {}

unsafe extern "C" fn plugin_process<const DELAYED: bool>(p: *const clap_plugin, b: *const clap_process) -> clap_process_status {
    if p.is_null() || b.is_null() {
        return CLAP_PROCESS_CONTINUE;
    }
    let data = unsafe { (*p).plugin_data };
    if data.is_null() {
        return CLAP_PROCESS_CONTINUE;
    }
    // SAFETY: plugin_data points at the live Processor; CLAP calls process on one thread at a time.
    let proc = unsafe { &*data.cast::<Processor<DELAYED>>() };
    // SAFETY: the host's process structure for this call.
    caught(CLAP_PROCESS_ERROR, || proc.process(unsafe { &*b }))
}

unsafe extern "C" fn audio_ports_count(_: *const clap_plugin, _: bool) -> u32 {
    0
}

unsafe extern "C" fn audio_ports_get(_: *const clap_plugin, _: u32, _: bool, _: *mut clap_audio_port_info) -> bool {
    false
}

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(audio_ports_count), get: Some(audio_ports_get) };

unsafe extern "C" fn note_ports_count(_: *const clap_plugin, _: bool) -> u32 {
    1
}

unsafe extern "C" fn note_ports_get(_: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_note_port_info) -> bool {
    if index != 0 || info.is_null() {
        return false;
    }
    // SAFETY: the host's info structure to fill.
    unsafe {
        ptr::write(info, std::mem::zeroed::<clap_note_port_info>());
        let p = &mut *info;
        p.id = 0;
        p.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
        p.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        copy_str(if is_input { "Input" } else { "Output" }, &mut p.name);
    }
    true
}

static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_ports_count), get: Some(note_ports_get) };

unsafe extern "C" fn params_count(_: *const clap_plugin) -> u32 {
    1
}

unsafe extern "C" fn params_info<const DELAYED: bool>(_: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    if index != 0 || info.is_null() {
        return false;
    }
    let param = param::<DELAYED>();
    // SAFETY: the host's info structure to fill.
    unsafe {
        ptr::write(info, std::mem::zeroed::<clap_param_info>());
        let p = &mut *info;
        p.id = 1;
        p.flags = param.flags;
        p.cookie = null_mut();
        copy_str(param.name, &mut p.name);
        copy_str(param.module, &mut p.module);
        p.min_value = param.min;
        p.max_value = param.max;
        p.default_value = param.default;
    }
    true
}

unsafe extern "C" fn params_value<const DELAYED: bool>(p: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    if id != 1 || out.is_null() || p.is_null() {
        return false;
    }
    let data = unsafe { (*p).plugin_data };
    if data.is_null() {
        return false;
    }
    // SAFETY: plugin_data points at the live Processor; value is an atomic.
    let value = unsafe { &*data.cast::<Processor<DELAYED>>() }.value();
    // SAFETY: the host's out value.
    unsafe { *out = f64::from(value) };
    true
}

unsafe extern "C" fn params_to_text<const DELAYED: bool>(_: *const clap_plugin, id: clap_id, value: f64, out: *mut c_char, capacity: u32) -> bool {
    if id != 1 {
        return false;
    }
    if out.is_null() {
        return capacity == 0;
    }
    let format = spec::<DELAYED>().format.as_ptr();
    // SAFETY: the host's buffer of capacity bytes; snprintf writes at most capacity-1 chars and a NUL.
    unsafe { snprintf(out, capacity as usize, format, value) };
    true
}

unsafe extern "C" fn params_flush<const DELAYED: bool>(p: *const clap_plugin, input: *const clap_input_events, _: *const clap_output_events) {
    if p.is_null() || input.is_null() {
        return;
    }
    let data = unsafe { (*p).plugin_data };
    if data.is_null() {
        return;
    }
    // SAFETY: plugin_data points at the live Processor; flush only reads events and updates its atomic value.
    let proc = unsafe { &*data.cast::<Processor<DELAYED>>() };
    let Some(size) = (unsafe { (*input).size }) else { return };
    caught((), || {
        let mut i: u32 = 0;
        while i < unsafe { size(input) } {
            let h = unsafe { (*input).get.map_or(null(), |get| get(input, i)) };
            parameter::<DELAYED>(&proc.value, h);
            i += 1;
        }
    });
}

static PARAMS_TRANSPOSE: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info::<false>),
    get_value: Some(params_value::<false>),
    value_to_text: Some(params_to_text::<false>),
    text_to_value: None,
    flush: Some(params_flush::<false>),
};

static PARAMS_DELAY: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info::<true>),
    get_value: Some(params_value::<true>),
    value_to_text: Some(params_to_text::<true>),
    text_to_value: None,
    flush: Some(params_flush::<true>),
};

unsafe extern "C" fn state_save<const DELAYED: bool>(p: *const clap_plugin, stream: *const clap_ostream) -> bool {
    if p.is_null() || stream.is_null() {
        return false;
    }
    let data = unsafe { (*p).plugin_data };
    if data.is_null() {
        return false;
    }
    // SAFETY: plugin_data points at the live Processor; save only reads its atomic value.
    let Some(bytes) = caught(None, || Some(unsafe { &*data.cast::<Processor<DELAYED>>() }.state_bytes())) else { return false };
    let Some(write) = (unsafe { (*stream).write }) else { return false };
    let mut offset = 0usize;
    while offset < bytes.len() {
        let remaining = bytes.len() - offset;
        // SAFETY: the host's stream, our 8-byte buffer at offset.
        let n = unsafe { write(stream, bytes[offset..].as_ptr().cast(), remaining as u64) };
        if n <= 0 || n as u64 > remaining as u64 {
            return false;
        }
        offset += n as usize;
    }
    true
}

unsafe extern "C" fn state_load<const DELAYED: bool>(p: *const clap_plugin, stream: *const clap_istream) -> bool {
    if p.is_null() || stream.is_null() {
        return false;
    }
    let data = unsafe { (*p).plugin_data };
    if data.is_null() {
        return false;
    }
    // SAFETY: plugin_data points at the live Processor; load only updates its atomic value.
    let proc = unsafe { &*data.cast::<Processor<DELAYED>>() };
    let Some(read) = (unsafe { (*stream).read }) else { return false };
    let mut bytes = [0u8; 8];
    let mut offset = 0usize;
    while offset < bytes.len() {
        let remaining = bytes.len() - offset;
        // SAFETY: the host's stream, our 8-byte buffer at offset.
        let n = unsafe { read(stream, bytes.as_mut_ptr().add(offset).cast(), remaining as u64) };
        if n <= 0 || n as u64 > remaining as u64 {
            return false;
        }
        offset += n as usize;
    }
    caught(false, || proc.load_state_bytes(&bytes))
}

static STATE_TRANSPOSE: clap_plugin_state = clap_plugin_state { save: Some(state_save::<false>), load: Some(state_load::<false>) };
static STATE_DELAY: clap_plugin_state = clap_plugin_state { save: Some(state_save::<true>), load: Some(state_load::<true>) };

unsafe extern "C" fn plugin_get_extension<const DELAYED: bool>(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated extension id.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_AUDIO_PORTS {
        return (&AUDIO_PORTS as *const clap_plugin_audio_ports).cast();
    }
    if id == CLAP_EXT_NOTE_PORTS {
        return (&NOTE_PORTS as *const clap_plugin_note_ports).cast();
    }
    if id == CLAP_EXT_PARAMS {
        let table = if DELAYED { &PARAMS_DELAY } else { &PARAMS_TRANSPOSE };
        return (table as *const clap_plugin_params).cast();
    }
    if id == CLAP_EXT_STATE {
        let table = if DELAYED { &STATE_DELAY } else { &STATE_TRANSPOSE };
        return (table as *const clap_plugin_state).cast();
    }
    null()
}

const DELAYED: bool = cfg!(feature = "delay");

unsafe extern "C" fn factory_count(_: *const clap_plugin_factory) -> u32 {
    1
}

unsafe extern "C" fn factory_descriptor(_: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    if index == 0 {
        descriptor::<DELAYED>()
    } else {
        null()
    }
}

unsafe extern "C" fn factory_create(_: *const clap_plugin_factory, _: *const clap_host, id: *const c_char) -> *const clap_plugin {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated plugin id.
    let id = unsafe { CStr::from_ptr(id) };
    if id != spec::<DELAYED>().id {
        return null();
    }
    let ptr = Box::into_raw(Box::new(Processor::<DELAYED>::new()));
    // SAFETY: freshly boxed, so the pointer is stable until destroy.
    unsafe {
        (*ptr).api.plugin_data = ptr.cast();
        &(*ptr).api as *const clap_plugin
    }
}

static FACTORY: clap_plugin_factory =
    clap_plugin_factory { get_plugin_count: Some(factory_count), get_plugin_descriptor: Some(factory_descriptor), create_plugin: Some(factory_create) };

unsafe extern "C" fn entry_init(_: *const c_char) -> bool {
    true
}

unsafe extern "C" fn entry_deinit() {}

unsafe extern "C" fn entry_get_factory(id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated factory id.
    if unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID {
        (&FACTORY as *const clap_plugin_factory).cast()
    } else {
        null()
    }
}

#[no_mangle]
pub static clap_entry: clap_plugin_entry =
    clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(entry_init), deinit: Some(entry_deinit), get_factory: Some(entry_get_factory) };
