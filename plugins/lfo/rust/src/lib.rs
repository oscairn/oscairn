// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn LFO in Rust: a port of `plugins/lfo/lfo.cpp` on the Rust plugin SDK's CLAP bindings.
//!
//! The SDK's `Plugin` trait does not yet pass the transport, expose `oscairn.param-target` lanes or let a plugin push
//! `oscairn_event_param_target_t` output events, so this crate uses the SDK's re-exported `clap_sys`/`sys` bindings
//! and its `Param`/`Params` parameter table directly, with the same CLAP tables the C++ plugin offers.
//!
//! Every rule here is the C++ file's: rate is a log position 0.01..1357 Hz, points every 32 samples or closer at
//! high rates, polyBLEP on saw and square once the points come closer than 32 samples, transport sync, note
//! retrigger, sample-and-hold's fixed xorshift seed, and no saved state beyond the host's parameters.

use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::clap_sys::events::{
    clap_event_header, clap_event_midi, clap_event_param_value, CLAP_CORE_EVENT_SPACE_ID,
    CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE, CLAP_TRANSPORT_HAS_BEATS_TIMELINE,
    CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_IS_PLAYING,
};
use oscairn_plugin::clap_sys::ext::event_registry::{
    clap_host_event_registry, CLAP_EXT_EVENT_REGISTRY,
};
use oscairn_plugin::clap_sys::ext::note_ports::{
    clap_note_port_info, clap_plugin_note_ports, CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_CLAP,
    CLAP_NOTE_DIALECT_MIDI,
};
use oscairn_plugin::clap_sys::ext::params::{clap_param_info, clap_plugin_params, CLAP_EXT_PARAMS};
use oscairn_plugin::clap_sys::factory::plugin_factory::{
    clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID,
};
use oscairn_plugin::clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR;
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::id::CLAP_INVALID_ID;
use oscairn_plugin::clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use oscairn_plugin::clap_sys::process::{
    clap_process, clap_process_status, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR,
};
use oscairn_plugin::sys;
use oscairn_plugin::{Param, Params, CLAP_VERSION};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

// plugins/lfo/lfo.cpp constants (lines 30-33): pi, interval (most samples between points), perCycle (fewest
// points a cycle) and lowest/highest (the rate's ends, 0.01 Hz to 1,357 Hz, Yamaha's Extended LFO).
const PI: f64 = std::f64::consts::PI;
const INTERVAL: u32 = 32; // most samples between points: 1.5 kHz at 48 kHz, smooth for low rates
const PER_CYCLE: f64 = 16.0; // fewest points a cycle, up to a point every sample
const LOWEST: f64 = 0.01;
const HIGHEST: f64 = 1357.0;

// Parameter indices, matching Id - 1 in plugins/lfo/lfo.cpp.
const RATE: usize = 0;
const SYNC: usize = 1;
const DIVISION: usize = 2;
const SHAPE: usize = 3;
const DEPTH: usize = 4;
const PHASE: usize = 5;
const RETRIGGER: usize = 6;
const POLARITY: usize = 7;
const MODE: usize = 8;
const COUNT: usize = 9;

// plugins/lfo/lfo.cpp ShapeKind: Sine is 0 (the default arm), then Triangle, Saw, Square, SampleHold.
const SHAPE_TRIANGLE: i32 = 1;
const SHAPE_SAW: i32 = 2;
const SHAPE_SQUARE: i32 = 3;
const SHAPE_SAMPLE_HOLD: i32 = 4;

// Synced: a cycle as so many beats (quarter notes). plugins/lfo/lfo.cpp divisionBeats.
const DIVISION_BEATS: [f64; 8] = [16.0, 8.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125];

unsafe extern "C" {
    fn pow(x: f64, y: f64) -> f64;
    fn log(x: f64) -> f64;
    fn sin(x: f64) -> f64;
    fn floor(x: f64) -> f64;
    fn round(x: f64) -> f64;
    fn snprintf(s: *mut c_char, n: usize, format: *const c_char, ...) -> c_int;
    fn strtod(nptr: *const c_char, endptr: *mut *mut c_char) -> f64;
}

fn c_pow(x: f64, y: f64) -> f64 {
    // SAFETY: libm's pow on two doubles.
    unsafe { pow(x, y) }
}
fn c_log(x: f64) -> f64 {
    // SAFETY: libm's log on a double.
    unsafe { log(x) }
}
fn c_sin(x: f64) -> f64 {
    // SAFETY: libm's sin on a double.
    unsafe { sin(x) }
}
fn c_floor(x: f64) -> f64 {
    // SAFETY: libm's floor on a double.
    unsafe { floor(x) }
}
fn c_round(x: f64) -> f64 {
    // SAFETY: libm's round on a double.
    unsafe { round(x) }
}

// plugins/lfo/lfo.cpp hertz() and position() (lines 34-35): the log rate law, 0.01 Hz to 1357 Hz.
fn hertz(position: f64) -> f64 {
    LOWEST * c_pow(HIGHEST / LOWEST, position)
}
fn position(hz: f64) -> f64 {
    c_log(hz / LOWEST) / c_log(HIGHEST / LOWEST)
}

// plugins/lfo/lfo.cpp parameters (lines 61-71) and the labels in shapes/divisions/syncs/retriggers/
// polarities/modes (lines 53-57): ids, names, ranges, defaults, steps/labels, widgets, priorities, groups.
// The default Rate is position(1), the knob position of 1 Hz, as in the C++ table.
fn params_table() -> &'static [Param] {
    static TABLE: OnceLock<[Param; COUNT]> = OnceLock::new();
    TABLE.get_or_init(|| {
        use sys::oscairn_widget::{
            OSCAIRN_WIDGET_BUTTONS, OSCAIRN_WIDGET_KNOB, OSCAIRN_WIDGET_LIST, OSCAIRN_WIDGET_SWITCH,
        };
        [
            Param::new(1, "Rate", 0.0, 1.0, position(1.0))
                .widget(OSCAIRN_WIDGET_KNOB)
                .priority(1)
                .group(1),
            Param::new(2, "Sync", 0.0, 1.0, 0.0)
                .labels(&["Free", "Synced"])
                .widget(OSCAIRN_WIDGET_SWITCH)
                .priority(4)
                .group(1),
            Param::new(3, "Synced rate", 0.0, 7.0, 4.0)
                .labels(&[
                    "4 bars", "2 bars", "1 bar", "1/2", "1/4", "1/8", "1/16", "1/32",
                ])
                .widget(OSCAIRN_WIDGET_LIST)
                .priority(5)
                .group(1),
            Param::new(4, "Shape", 0.0, 4.0, 0.0)
                .labels(&["Sine", "Triangle", "Saw", "Square", "Sample and hold"])
                .widget(OSCAIRN_WIDGET_BUTTONS)
                .priority(3)
                .group(0),
            Param::new(5, "Depth", 0.0, 1.0, 1.0)
                .widget(OSCAIRN_WIDGET_KNOB)
                .priority(2)
                .group(0),
            Param::new(6, "Phase", 0.0, 1.0, 0.0)
                .widget(OSCAIRN_WIDGET_KNOB)
                .priority(6)
                .group(0),
            Param::new(7, "Retrigger", 0.0, 1.0, 0.0)
                .labels(&["Off", "On"])
                .widget(OSCAIRN_WIDGET_SWITCH)
                .priority(7)
                .group(0),
            Param::new(8, "Polarity", 0.0, 1.0, 0.0)
                .labels(&["Bipolar", "Unipolar"])
                .widget(OSCAIRN_WIDGET_BUTTONS)
                .priority(8)
                .group(0),
            Param::new(9, "Mode", 0.0, 1.0, 0.0)
                .labels(&["Modulate", "Set"])
                .widget(OSCAIRN_WIDGET_BUTTONS)
                .priority(9)
                .group(0),
        ]
    })
}

// Writes a C string as snprintf("%s") does: at most cap - 1 bytes and a NUL, leaving the rest untouched.
fn write_cstr_bytes(src: &[u8], dst: *mut c_char, cap: usize) {
    if dst.is_null() || cap == 0 {
        return;
    }
    let n = src.len().min(cap - 1);
    // SAFETY: dst is the host's buffer of cap bytes; n < cap and src has n bytes.
    unsafe {
        if n > 0 {
            std::ptr::copy_nonoverlapping(src.as_ptr(), dst.cast::<u8>(), n);
        }
        *dst.add(n) = 0;
    }
}

// polyBLEP: the correction near a step of 2 at phase 0, for points `dt` of a cycle apart (plugins/lfo/lfo.cpp blep, lines 93-98).
fn blep(mut p: f64, dt: f64) -> f64 {
    if p < dt {
        p /= dt;
        return p + p - p * p - 1.0;
    }
    if p > 1.0 - dt {
        p = (p - 1.0) / dt;
        return p * p + p + p + 1.0;
    }
    0.0
}

struct AudioState {
    phase: f64,
    wait: u32,
    held: f64,
    random: u32,
}

impl AudioState {
    // plugins/lfo/lfo.cpp Lfo's defaults: phase 0, wait 0, held 0, random 0x9e3779b9.
    fn new() -> AudioState {
        AudioState {
            phase: 0.0,
            wait: 0,
            held: 0.0,
            random: 0x9e3779b9,
        }
    }

    // plugins/lfo/lfo.cpp Lfo::start: phase from the Phase parameter, the running point count zeroed,
    // the sample-and-hold seed reset and its first value drawn.
    fn start(&mut self, params: &Params) {
        self.phase = params.at(PHASE);
        self.wait = 0;
        self.random = 0x9e3779b9;
        self.hold();
    }

    // plugins/lfo/lfo.cpp Lfo::hold: xorshift32, mapped to -1..1 by / 2147483647.5 - 1.
    fn hold(&mut self) {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.held = (self.random as f64) / 2147483647.5 - 1.0;
    }

    // plugins/lfo/lfo.cpp wave: the shape at phase p, -1..1, steps smoothed over dt of a cycle (0: sharp).
    fn wave(&self, params: &Params, p: f64, dt: f64) -> f64 {
        match params.at(SHAPE) as i32 {
            SHAPE_TRIANGLE => {
                if p < 0.5 {
                    4.0 * p - 1.0
                } else {
                    3.0 - 4.0 * p
                }
            }
            SHAPE_SAW => 2.0 * p - 1.0 - if dt > 0.0 { blep(p, dt) } else { 0.0 },
            SHAPE_SQUARE => {
                (if p < 0.5 { 1.0 } else { -1.0 })
                    + if dt > 0.0 {
                        blep(p, dt) - blep(if p < 0.5 { p + 0.5 } else { p - 0.5 }, dt)
                    } else {
                        0.0
                    }
            }
            SHAPE_SAMPLE_HOLD => self.held,
            _ => c_sin(2.0 * PI * p),
        }
    }

    // plugins/lfo/lfo.cpp send: one oscairn_event_param_target_t on lane 0 at the current phase.
    fn send(
        &self,
        params: &Params,
        out: *const oscairn_plugin::clap_sys::events::clap_output_events,
        space: u16,
        time: u32,
        dt: f64,
    ) {
        let w = self.wave(params, self.phase, dt);
        let depth = params.at(DEPTH);
        let unipolar = params.at(POLARITY) != 0.0;
        let set = params.at(MODE) != 0.0;
        // Modulate: an amount, -depth..depth (bipolar) or 0..depth. Set: a position around the middle, or up from 0.
        let amount = if unipolar {
            depth * (w + 1.0) / 2.0
        } else {
            depth * w
        };
        let value = if set && !unipolar {
            0.5 + amount / 2.0
        } else {
            amount
        };
        // SAFETY: all-zero is valid for this C struct (ints and one double).
        let mut e: sys::oscairn_event_param_target_t = unsafe { std::mem::zeroed() };
        e.header = clap_event_header {
            size: std::mem::size_of::<sys::oscairn_event_param_target_t>() as u32,
            time,
            space_id: space,
            type_: sys::OSCAIRN_EVENT_PARAM_TARGET as u16,
            flags: 0,
        };
        e.lane = 0;
        e.mode = if set {
            sys::oscairn_param_target_mode::OSCAIRN_PARAM_TARGET_SET
        } else {
            sys::oscairn_param_target_mode::OSCAIRN_PARAM_TARGET_MODULATE
        };
        e.note_id = -1;
        e.port_index = -1;
        e.channel = -1;
        e.key = -1;
        e.value = value;
        if out.is_null() {
            return;
        }
        // SAFETY: the host's output event queue for this process call; try_push copies the event before returning.
        unsafe {
            if let Some(push) = (*out).try_push {
                let _ = push(out, &e.header);
            }
        }
    }
}

#[repr(C)]
struct Lfo {
    plugin: clap_plugin,
    host: *const clap_host,
    can_send: bool,
    space: u16,
    sample_rate: f64,
    params: Params,
    // Audio-thread state only; the main thread reads Params (atomics) while process runs, as the C++ plugin's
    // atomic values allow. Keeping the state behind UnsafeCell means process never holds a &mut Lfo.
    audio: UnsafeCell<AudioState>,
}

impl Lfo {
    fn create(host: *const clap_host) -> *const clap_plugin {
        let lfo = Box::new(Lfo {
            plugin: clap_plugin {
                desc: &DESCRIPTOR,
                plugin_data: null_mut(),
                init: Some(plugin_init),
                destroy: Some(plugin_destroy),
                activate: Some(plugin_activate),
                deactivate: Some(plugin_deactivate),
                start_processing: Some(plugin_start_processing),
                stop_processing: Some(plugin_stop_processing),
                reset: Some(plugin_reset),
                process: Some(plugin_process),
                get_extension: Some(plugin_get_extension),
                on_main_thread: Some(plugin_on_main_thread),
            },
            host,
            can_send: false,
            space: 0,
            sample_rate: 48000.0,
            params: Params::new(params_table()),
            audio: UnsafeCell::new(AudioState::new()),
        });
        let raw: *mut Lfo = Box::into_raw(lfo);
        // SAFETY: raw is the live allocation; plugin_data points back to it and the host destroys it through plugin_destroy.
        unsafe {
            (*raw).plugin.plugin_data = raw.cast();
            std::ptr::from_ref(&(*raw).plugin)
        }
    }
}

// plugins/lfo/lfo.cpp applyParam: core param-value events only, ids 1..Count, finite values, clamped and rounded.
fn apply_param(params: &Params, h: &clap_event_header) {
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID
        || h.type_ != CLAP_EVENT_PARAM_VALUE
        || (h.size as usize) < std::mem::size_of::<clap_event_param_value>()
    {
        return;
    }
    // SAFETY: h heads at least sizeof(clap_event_param_value) bytes; read_unaligned tolerates a hostile alignment.
    let e: clap_event_param_value =
        unsafe { std::ptr::read_unaligned(std::ptr::from_ref(h).cast::<clap_event_param_value>()) };
    if e.param_id < 1 || e.param_id > COUNT as u32 || !e.value.is_finite() {
        return;
    }
    // Clamp, then round when stepped, as plugins/lfo/lfo.cpp applyParam (Params::set rounds first, which
    // leaves -0.0 where the C++ gives 0.0 for a stepped value in (-0.5, 0)).
    params.set_exact(e.param_id, params_table()[e.param_id as usize - 1].clamp(e.value));
}

// The Lfo pointer behind a host's clap_plugin pointer, or None for null inputs.
unsafe fn plugin_data(p: *const clap_plugin) -> Option<*mut Lfo> {
    if p.is_null() {
        return None;
    }
    // SAFETY: p is the host's plugin pointer for this call.
    let data = unsafe { (*p).plugin_data };
    if data.is_null() {
        None
    } else {
        // SAFETY: plugin_data was set to the Box<Lfo> pointer in Lfo::create and lives until destroy.
        Some(data.cast::<Lfo>())
    }
}

/// `f`'s answer, or `fallback` when it panics: a panic must not unwind into the host.
fn caught<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}

unsafe extern "C" fn plugin_init(p: *const clap_plugin) -> bool {
    // SAFETY: the host's call, passed on.
    caught(false, || unsafe { init(p) })
}

unsafe fn init(p: *const clap_plugin) -> bool {
    // SAFETY: p is the host's plugin pointer, valid for this call.
    let Some(s) = (unsafe { plugin_data(p) }) else {
        return false;
    };
    // SAFETY: s is the live Lfo; init runs on the main thread before processing starts.
    unsafe {
        (*s).can_send = false;
        let host = (*s).host;
        if host.is_null() {
            return true;
        }
        // SAFETY: host is the live clap_host table the host passed to create_plugin.
        let Some(get_extension) = (*host).get_extension else {
            return true;
        };
        // SAFETY: CLAP_EXT_EVENT_REGISTRY is a NUL-terminated static id; get_extension returns the host's table or null.
        let registry = get_extension(host, CLAP_EXT_EVENT_REGISTRY.as_ptr());
        if registry.is_null() {
            return true;
        }
        // SAFETY: the host returned a clap_host_event_registry for CLAP_EXT_EVENT_REGISTRY, live during this call.
        let registry = &*registry.cast::<clap_host_event_registry>();
        if let Some(query) = registry.query {
            // SAFETY: query is the host's; the space name is NUL-terminated and space is our u16 out parameter.
            let ok = query(
                host,
                sys::OSCAIRN_EVENT_SPACE_PARAM_TARGET.as_ptr().cast(),
                &mut (*s).space,
            );
            (*s).can_send = ok;
        }
    }
    true
}

unsafe extern "C" fn plugin_destroy(p: *const clap_plugin) {
    if p.is_null() {
        return;
    }
    // SAFETY: p is the plugin this crate made; plugin_data is the Box<Lfo> from Lfo::create, destroyed once.
    let data = unsafe { (*p).plugin_data };
    if !data.is_null() {
        // SAFETY: as above; Box::from_raw reclaims the allocation made in Lfo::create.
        caught((), || drop(unsafe { Box::from_raw(data.cast::<Lfo>()) }));
    }
}

unsafe extern "C" fn plugin_activate(
    p: *const clap_plugin,
    rate: f64,
    _min: u32,
    _max: u32,
) -> bool {
    // SAFETY: p is the host's plugin pointer, valid for this call.
    let Some(s) = (unsafe { plugin_data(p) }) else {
        return false;
    };
    // plugins/lfo/lfo.cpp activate: rates of at least 8000 Hz only; and no more than 768 kHz.
    if !(8000.0..=768_000.0).contains(&rate) {
        return false;
    }
    // SAFETY: s is the live Lfo; activate runs on the main thread while no audio block is in progress.
    caught(false, || unsafe {
        (*s).sample_rate = rate;
        let params = &(*s).params;
        (*s).audio.get().as_mut().unwrap().start(params);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(_: *const clap_plugin) {}

unsafe extern "C" fn plugin_start_processing(_: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn plugin_stop_processing(_: *const clap_plugin) {}

unsafe extern "C" fn plugin_reset(p: *const clap_plugin) {
    // SAFETY: p is the host's plugin pointer, valid for this call.
    let Some(s) = (unsafe { plugin_data(p) }) else {
        return;
    };
    // SAFETY: s is the live Lfo; reset runs between blocks, as CLAP specifies.
    caught((), || unsafe {
        let params = &(*s).params;
        (*s).audio.get().as_mut().unwrap().start(params);
    });
}

unsafe extern "C" fn plugin_process(
    p: *const clap_plugin,
    block: *const clap_process,
) -> clap_process_status {
    // SAFETY: the host's call, passed on.
    caught(CLAP_PROCESS_ERROR, || unsafe { process(p, block) })
}

unsafe fn process(p: *const clap_plugin, block: *const clap_process) -> clap_process_status {
    // SAFETY: p is the host's plugin pointer and block its process structure, valid for this call.
    let (Some(s), false) = (unsafe { plugin_data(p) }, block.is_null()) else {
        return CLAP_PROCESS_CONTINUE;
    };
    // SAFETY: block is non-null, the host's process structure for this call.
    let block = unsafe { &*block };
    // SAFETY: s is the live Lfo; params is the atomics the main thread may read, and audio is only touched here.
    let params = unsafe { &(*s).params };
    // SAFETY: audio is only touched on the audio thread, and UnsafeCell gives exclusive access here.
    let audio = unsafe { &mut *(*s).audio.get() };
    // SAFETY: sample_rate, can_send and space are set on the main thread before processing and only read here.
    let sample_rate = unsafe { (*s).sample_rate };
    // SAFETY: as above.
    let can_send = unsafe { (*s).can_send };
    // SAFETY: as above.
    let space = unsafe { (*s).space };
    let frames = block.frames_count;
    let in_events = block.in_events;
    let (count, get) = if in_events.is_null() {
        (0u32, None)
    } else {
        // SAFETY: in_events is the host's input event list for this call.
        let list = unsafe { &*in_events };
        let size = list.size.map_or(0, |size| {
            // SAFETY: size is the host's list function for this call.
            unsafe { size(list) }
        });
        (size, list.get)
    };
    let t = if block.transport.is_null() {
        None
    } else {
        // SAFETY: block.transport is the host's transport for this call.
        Some(unsafe { &*block.transport })
    };
    let playing = t.is_some_and(|t| {
        (t.flags & CLAP_TRANSPORT_IS_PLAYING) != 0
            && (t.flags & CLAP_TRANSPORT_HAS_BEATS_TIMELINE) != 0
    });
    // plugins/lfo/lfo.cpp process: tempo defaults to 120 unless finite and >= 1; and no more than 1000.
    let tempo = match t {
        Some(t)
            if (t.flags & CLAP_TRANSPORT_HAS_TEMPO) != 0 && (1.0..=1000.0).contains(&t.tempo) =>
        {
            t.tempo
        }
        _ => 120.0,
    };
    let beat = if playing {
        t.map_or(0.0, |t| {
            t.song_pos_beats as f64 / CLAP_BEATTIME_FACTOR as f64
        })
    } else {
        0.0
    };
    let mut input = 0u32;
    for i in 0..frames {
        let mut restart = false;
        while input < count {
            let Some(get) = get else { break };
            // SAFETY: in_events is the host's list, input is below its size, and get returns the event header or null.
            let h = unsafe { get(in_events, input) };
            if h.is_null() {
                break;
            }
            // SAFETY: h is a host event for this call, valid until the next get.
            let h = unsafe { &*h };
            if h.time > i {
                break;
            }
            apply_param(params, h);
            if h.space_id == CLAP_CORE_EVENT_SPACE_ID && params.at(RETRIGGER) != 0.0 {
                if h.type_ == CLAP_EVENT_NOTE_ON {
                    restart = true;
                } else if h.type_ == CLAP_EVENT_MIDI
                    && (h.size as usize) >= std::mem::size_of::<clap_event_midi>()
                {
                    // SAFETY: h heads at least sizeof(clap_event_midi) bytes; read_unaligned tolerates alignment.
                    let m = unsafe {
                        std::ptr::read_unaligned(std::ptr::from_ref(h).cast::<clap_event_midi>())
                    };
                    if (m.data[0] & 0xf0) == 0x90 && m.data[2] != 0 {
                        restart = true;
                    }
                }
            }
            input += 1;
        }
        let synced = params.at(SYNC) != 0.0;
        let division = (params.at(DIVISION) as usize).min(DIVISION_BEATS.len() - 1);
        let cycle_beats = DIVISION_BEATS[division];
        if restart {
            audio.phase = params.at(PHASE);
            audio.hold();
        } else if synced && playing {
            let at = beat + (i as f64) * tempo / 60.0 / sample_rate;
            let next = at / cycle_beats + params.at(PHASE);
            audio.phase = next - c_floor(next);
        }
        let rate = if synced {
            tempo / 60.0 / cycle_beats
        } else {
            hertz(params.at(RATE))
        };
        // plugins/lfo/lfo.cpp process: a point every `spacing` samples, 1e-6 so a round rate keeps its spacing.
        let spacing =
            c_floor(sample_rate / (rate * PER_CYCLE) + 1e-6).clamp(1.0, INTERVAL as f64) as u32;
        let point = audio.wait == 0;
        if point {
            audio.wait = spacing;
        }
        if can_send && (restart || point) {
            let dt = if spacing < INTERVAL {
                rate * spacing as f64 / sample_rate
            } else {
                0.0
            };
            audio.send(params, block.out_events, space, i, dt);
        }
        audio.wait = audio.wait.wrapping_sub(1);
        audio.phase += rate / sample_rate;
        if audio.phase >= 1.0 {
            audio.phase -= c_floor(audio.phase);
            audio.hold();
        }
    }
    CLAP_PROCESS_CONTINUE
}

unsafe extern "C" fn plugin_get_extension(
    _: *const clap_plugin,
    id: *const c_char,
) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated extension id.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_PARAMS {
        return std::ptr::from_ref(&PARAMS).cast();
    }
    if id == CLAP_EXT_NOTE_PORTS {
        return std::ptr::from_ref(&NOTE_PORTS).cast();
    }
    if id == sys::ids::OSCAIRN_EXT_PARAM_TARGET_LANES {
        return std::ptr::from_ref(&LANES).cast();
    }
    if id == sys::ids::OSCAIRN_EXT_UI {
        return std::ptr::from_ref(&UI).cast();
    }
    null()
}

unsafe extern "C" fn plugin_on_main_thread(_: *const clap_plugin) {}

unsafe extern "C" fn params_count(_: *const clap_plugin) -> u32 {
    COUNT as u32
}

unsafe extern "C" fn params_info(
    _: *const clap_plugin,
    index: u32,
    info: *mut clap_param_info,
) -> bool {
    let Some(p) = params_table().get(index as usize) else {
        return false;
    };
    if info.is_null() {
        return false;
    }
    // SAFETY: info is the host's structure to fill; zeroing it matches the C++ plugin's `*info = {}`.
    let info = unsafe {
        std::ptr::write_bytes(info.cast::<u8>(), 0, std::mem::size_of::<clap_param_info>());
        &mut *info
    };
    info.id = index + 1;
    info.flags = p.flags;
    info.cookie = null_mut();
    write_cstr_bytes(p.name.as_bytes(), info.name.as_mut_ptr(), info.name.len());
    info.min_value = p.min;
    info.max_value = p.max;
    info.default_value = p.default;
    true
}

unsafe extern "C" fn params_value(p: *const clap_plugin, id: u32, value: *mut f64) -> bool {
    if id < 1 || id > COUNT as u32 || value.is_null() {
        return false;
    }
    // SAFETY: p is the host's plugin pointer, valid for this call.
    let Some(s) = (unsafe { plugin_data(p) }) else {
        return false;
    };
    // SAFETY: s is the live Lfo; value is the host's out value, and params holds atomics the audio thread shares.
    unsafe {
        *value = (*s).params.at((id - 1) as usize);
    }
    true
}

unsafe extern "C" fn params_to_text(
    _: *const clap_plugin,
    id: u32,
    value: f64,
    text: *mut c_char,
    capacity: u32,
) -> bool {
    if id < 1 || id > COUNT as u32 || !value.is_finite() {
        return false;
    }
    if text.is_null() {
        return capacity == 0;
    }
    let p = &params_table()[(id - 1) as usize];
    if !p.labels.is_empty() {
        let rounded = c_round(value);
        let index = if rounded > 0.0 { rounded as usize } else { 0 };
        let label = p.labels[index.min(p.labels.len() - 1)];
        write_cstr_bytes(label.as_bytes(), text, capacity as usize);
    } else if id == (RATE + 1) as u32 {
        let hz = hertz(value);
        let format: &CStr = if hz < 10.0 {
            c"%.2f Hz"
        } else if hz < 100.0 {
            c"%.1f Hz"
        } else {
            c"%.0f Hz"
        };
        // SAFETY: text is the host's buffer of capacity bytes; snprintf writes at most capacity bytes.
        unsafe {
            snprintf(text, capacity as usize, format.as_ptr(), hz);
        }
    } else if id == (PHASE + 1) as u32 {
        // SAFETY: as above; the format is a static NUL-terminated string.
        unsafe {
            snprintf(text, capacity as usize, c"%.0f°".as_ptr(), value * 360.0);
        }
    } else {
        // SAFETY: as above.
        unsafe {
            snprintf(text, capacity as usize, c"%.0f%%".as_ptr(), value * 100.0);
        }
    }
    true
}

unsafe extern "C" fn params_from_text(
    _: *const clap_plugin,
    id: u32,
    text: *const c_char,
    value: *mut f64,
) -> bool {
    if id < 1 || id > COUNT as u32 {
        return false;
    }
    if text.is_null() || value.is_null() {
        return false;
    }
    let p = &params_table()[(id - 1) as usize];
    if !p.labels.is_empty() {
        // SAFETY: text is the host's NUL-terminated string.
        let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
        for (i, label) in p.labels.iter().enumerate() {
            if bytes == label.as_bytes() {
                // SAFETY: value is the host's out value.
                unsafe { *value = i as f64 };
                return true;
            }
        }
        return false;
    }
    let mut end: *mut c_char = null_mut();
    // SAFETY: text is the host's NUL-terminated string and end is our out pointer.
    let mut v = unsafe { strtod(text, &mut end) };
    if std::ptr::eq(end.cast_const(), text) || !v.is_finite() {
        return false;
    }
    // SAFETY: strtod's end points into text's NUL-terminated bytes.
    while unsafe { *end } == b' ' as c_char {
        // SAFETY: the previous byte was a space before the string's NUL, so end + 1 is still in it.
        end = unsafe { end.add(1) };
    }
    if id == (PHASE + 1) as u32 {
        v /= 360.0;
    } else if id == (RATE + 1) as u32 {
        v = if (LOWEST..=HIGHEST).contains(&v) {
            position(v).clamp(0.0, 1.0)
        } else {
            -1.0
        };
    } else {
        v /= 100.0;
    }
    if v < p.min || v > p.max {
        return false;
    }
    // SAFETY: value is the host's out value.
    unsafe { *value = v };
    true
}

unsafe extern "C" fn params_flush(
    p: *const clap_plugin,
    input: *const oscairn_plugin::clap_sys::events::clap_input_events,
    _out: *const oscairn_plugin::clap_sys::events::clap_output_events,
) {
    if input.is_null() {
        return;
    }
    // SAFETY: p is the host's plugin pointer and input its event list, valid for this call.
    let (Some(s), input) = (unsafe { plugin_data(p) }, unsafe { &*input }) else {
        return;
    };
    // SAFETY: s is the live Lfo; params holds atomics the audio thread shares.
    let params = unsafe { &(*s).params };
    let count = input.size.map_or(0, |size| {
        // SAFETY: size is the host's list function for this call.
        unsafe { size(input) }
    });
    let Some(get) = input.get else { return };
    caught((), || {
        for i in 0..count {
            // SAFETY: i is below the list's size; get returns the event header or null.
            let h = unsafe { get(input, i) };
            if h.is_null() {
                continue;
            }
            // SAFETY: h is a host event for this call.
            apply_param(params, unsafe { &*h });
        }
    });
}

unsafe extern "C" fn note_ports_count(_: *const clap_plugin, input: bool) -> u32 {
    if input {
        1
    } else {
        0
    }
}

unsafe extern "C" fn note_ports_get(
    _: *const clap_plugin,
    index: u32,
    input: bool,
    info: *mut clap_note_port_info,
) -> bool {
    if !input || index != 0 || info.is_null() {
        return false;
    }
    // SAFETY: info is the host's structure to fill; zeroing it matches the C++ plugin's `*info = {}`.
    let info = unsafe {
        std::ptr::write_bytes(
            info.cast::<u8>(),
            0,
            std::mem::size_of::<clap_note_port_info>(),
        );
        &mut *info
    };
    info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    write_cstr_bytes(b"Retrigger", info.name.as_mut_ptr(), info.name.len());
    true
}

unsafe extern "C" fn lanes_count(_: *const clap_plugin) -> u32 {
    1
}

unsafe extern "C" fn lanes_get(
    _: *const clap_plugin,
    index: u32,
    info: *mut sys::oscairn_param_target_lane_info_t,
) -> bool {
    if index != 0 || info.is_null() {
        return false;
    }
    // SAFETY: info is the host's structure to fill; the C++ plugin sets lane and name without zeroing the rest.
    let info = unsafe { &mut *info };
    info.lane = 0;
    write_cstr_bytes(b"LFO", info.name.as_mut_ptr(), info.name.len());
    true
}

unsafe extern "C" fn ui_param_hint(
    _: *const clap_plugin,
    id: u32,
    hint: *mut sys::oscairn_param_hint_t,
) -> bool {
    if id < 1 || id > COUNT as u32 || hint.is_null() {
        return false;
    }
    let p = &params_table()[(id - 1) as usize];
    // SAFETY: hint is the host's structure to fill.
    unsafe {
        *hint = sys::oscairn_param_hint {
            widget: p.hint.widget,
            priority: p.hint.priority,
            range_high: CLAP_INVALID_ID,
            group: p.hint.group,
            role: sys::oscairn_role::OSCAIRN_ROLE_NONE,
            view: 0,
            field: sys::oscairn_field::OSCAIRN_FIELD_NONE,
            index: 0,
        };
    }
    true
}

// plugins/lfo/lfo.cpp features[] (line 37): CLAP_PLUGIN_FEATURE_NOTE_EFFECT and UTILITY, null terminated.
struct Features([*const c_char; 3]);
// SAFETY: the array is read-only and holds pointers to 'static C strings.
unsafe impl Sync for Features {}
static FEATURES: Features = Features([c"note-effect".as_ptr(), c"utility".as_ptr(), null()]);

// plugins/lfo/lfo.cpp descriptor (lines 38-49): the same id, name, vendor, URLs, version, description and features.
static DESCRIPTOR: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"org.oscairn.lfo".as_ptr(),
    name: c"Oscairn LFO".as_ptr(),
    vendor: c"Oscairn".as_ptr(),
    url: c"https://github.com/oscairn/oscairn".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"0.1.2".as_ptr(),
    description:
        c"A low-frequency oscillator that modulates other plugins' parameters and controls".as_ptr(),
    features: FEATURES.0.as_ptr(),
};

static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info),
    get_value: Some(params_value),
    value_to_text: Some(params_to_text),
    text_to_value: Some(params_from_text),
    flush: Some(params_flush),
};

static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports {
    count: Some(note_ports_count),
    get: Some(note_ports_get),
};

static LANES: sys::oscairn_plugin_param_target_lanes_t = sys::oscairn_plugin_param_target_lanes {
    count: Some(lanes_count),
    get: Some(lanes_get),
};

static UI: sys::oscairn_plugin_ui = sys::oscairn_plugin_ui {
    param_hint: Some(ui_param_hint),
    algorithm: None,
    seconds: None,
    tab_count: None,
    tab: None,
    param_tab: None,
    value_icon: None,
};

unsafe extern "C" fn factory_count(_: *const clap_plugin_factory) -> u32 {
    1
}

unsafe extern "C" fn factory_descriptor(
    _: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    if index == 0 {
        &DESCRIPTOR
    } else {
        null()
    }
}

unsafe extern "C" fn factory_create(
    _: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated plugin id.
    if unsafe { CStr::from_ptr(id) } != c"org.oscairn.lfo" {
        return null();
    }
    Lfo::create(host)
}

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(factory_create),
};

unsafe extern "C" fn entry_init(_: *const c_char) -> bool {
    true
}

unsafe extern "C" fn entry_deinit() {}

unsafe extern "C" fn entry_get_factory(id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated factory id.
    if unsafe { CStr::from_ptr(id) } != CLAP_PLUGIN_FACTORY_ID {
        return null();
    }
    std::ptr::from_ref(&FACTORY).cast()
}

/// The CLAP entry point, the same symbol and factory as plugins/lfo/lfo.cpp.
#[no_mangle]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(entry_get_factory),
};
