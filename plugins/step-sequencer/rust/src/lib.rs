// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn Step Sequencer: two tracks and two editable patterns that follow the host's transport. A pattern request
//! launches at a bar's start, and a note's release keeps the id and channel it started with across edits, mutes and
//! pattern changes.
//!
//! On the SDK's CLAP bindings, not its `Plugin` trait: the trait applies every event of a block whatever the host
//! refuses, and always offers `clap.state`. This plugin ends a block at a refused note and tries again in the next, and
//! saves nothing but its parameters, which the host keeps.
use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::clap_sys::events::*;
use oscairn_plugin::clap_sys::ext::event_registry::{clap_host_event_registry, CLAP_EXT_EVENT_REGISTRY};
use oscairn_plugin::clap_sys::ext::note_ports::*;
use oscairn_plugin::clap_sys::ext::params::*;
use oscairn_plugin::clap_sys::factory::plugin_factory::*;
use oscairn_plugin::clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR;
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::id::clap_id;
use oscairn_plugin::clap_sys::plugin::*;
use oscairn_plugin::clap_sys::plugin_features::CLAP_PLUGIN_FEATURE_NOTE_EFFECT;
use oscairn_plugin::clap_sys::process::*;
use oscairn_plugin::{sys, CLAP_VERSION};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::mem::{size_of, MaybeUninit};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub mod params;
use params::{StepKind, COUNT, TRACKS};

extern "C" {
    fn strtod(text: *const c_char, end: *mut *mut c_char) -> f64;
}

const STEP_BEATS: f64 = 0.25;
/// Of a step.
const GATE: f64 = 0.5;

/// Every parameter's value: written by events and by the audio thread's readbacks, read from any thread.
struct Values([AtomicU64; COUNT as usize]);

impl Values {
    fn new() -> Values {
        Values(std::array::from_fn(|i| AtomicU64::new(params::spec(i as u32).map_or(0.0, |s| s.default).to_bits())))
    }
    fn get(&self, id: u32) -> Option<f64> {
        params::index(id).map(|i| f64::from_bits(self.0[i].load(Relaxed)))
    }
    /// The value of one of this plugin's own ids.
    fn of(&self, id: u32) -> f64 {
        self.get(id).unwrap_or(0.0)
    }
    fn store(&self, id: u32, value: f64) {
        if let Some(i) = params::index(id) {
            self.0[i].store(value.to_bits(), Relaxed);
        }
    }
    /// Takes a parameter event for every note; any other event, an unknown or read-only id and a value that is not
    /// finite are ignored.
    ///
    /// # Safety
    /// `h` is null or an event as large as its header says.
    unsafe fn apply(&self, h: *const clap_event_header) {
        // SAFETY: the caller's.
        let Some(header) = (unsafe { h.as_ref() }) else { return };
        if header.space_id != CLAP_CORE_EVENT_SPACE_ID || header.type_ != CLAP_EVENT_PARAM_VALUE || (header.size as usize) < size_of::<clap_event_param_value>()
        {
            return;
        }
        // SAFETY: the size was checked above; a host's list need not align its events.
        let e = unsafe { h.cast::<clap_event_param_value>().read_unaligned() };
        let Some(spec) = params::index(e.param_id).and_then(|i| params::spec(i as u32)) else { return };
        if spec.is_read_only() || !e.value.is_finite() || e.note_id != -1 || e.port_index != -1 || e.channel != -1 || e.key != -1 {
            return;
        }
        self.store(e.param_id, spec.clamp(e.value));
    }
}

/// The host's input events, taken in order.
struct Input<'a> {
    list: Option<&'a clap_input_events>,
    count: u32,
    next: u32,
}

impl<'a> Input<'a> {
    /// # Safety
    /// `list` is null or the host's list, live for 'a.
    unsafe fn new(list: *const clap_input_events) -> Input<'a> {
        // SAFETY: the caller's.
        let list = unsafe { list.as_ref() };
        // SAFETY: the host's own list.
        let count = list.map_or(0, |l| l.size.map_or(0, |size| unsafe { size(l) }));
        Input { list, count, next: 0 }
    }
    /// The next event, null when the host gives none for its place; None after the last.
    fn peek(&self) -> Option<*const clap_event_header> {
        // SAFETY: the host's own list and a place within it.
        (self.next < self.count).then(|| self.list.map_or(null(), |l| l.get.map_or(null(), |get| unsafe { get(l, self.next) })))
    }
    /// The next event's time, 0 for a null one.
    fn due(&self) -> Option<u32> {
        // SAFETY: null or the host's event.
        self.peek().map(|h| unsafe { h.as_ref() }.map_or(0, |h| h.time))
    }
    /// Applies the events up to `time`.
    fn apply_until(&mut self, time: u32, values: &Values) {
        while let Some(h) = self.peek() {
            // SAFETY: null or the host's event, whole as its header says.
            unsafe {
                if h.as_ref().is_some_and(|h| h.time > time) {
                    break;
                }
                values.apply(h);
            }
            self.next += 1;
        }
    }
}

/// A sounding note, released with the id, key and channel it started with.
#[derive(Clone, Copy)]
struct Held {
    step: i64,
    key: i16,
    channel: i16,
    id: i32,
}

impl Held {
    /// The beat its gate closes at.
    fn end(&self) -> f64 {
        (self.step as f64 + GATE) * STEP_BEATS
    }
}

/// What the audio thread keeps from block to block.
struct State {
    /// The host's id for `oscairn.param-target` events; None when it does not know them, and no lock is sent.
    lock_space: Option<u16>,
    rate: f64,
    held: [Option<Held>; TRACKS as usize],
    /// Read-only values the host refused, to send again: the playing pattern, then each track's step.
    unsent: [bool; TRACKS as usize + 1],
    /// Below 0 while stopped.
    last_step: i64,
    pattern_start: i64,
    /// Where the requested pattern starts; below 0 when none waits.
    launch_beat: f64,
    queued: u32,
    next_note: i32,
}

impl State {
    fn stop(&mut self) {
        self.last_step = -1;
        self.pattern_start = 0;
        self.launch_beat = -1.0;
        self.held = [None; TRACKS as usize];
    }
}

/// The host refused a note or a lock: the block ends there, and the next one tries again.
struct Refused;

/// One process call.
struct Run<'a> {
    values: &'a Values,
    s: &'a mut State,
    out: Option<&'a clap_output_events>,
}

impl Run<'_> {
    /// Sends the event `fill` writes into zeroed memory, so that its padding is zero as well: a host may copy whole
    /// events to a worker or a file.
    fn push<T>(&self, space_id: u16, type_: u16, time: u32, fill: impl FnOnce(*mut T)) -> bool {
        let mut event = MaybeUninit::<T>::zeroed();
        let header = clap_event_header { size: size_of::<T>() as u32, time, space_id, type_, flags: 0 };
        // SAFETY: T is a CLAP event, which starts with its header.
        unsafe { event.as_mut_ptr().cast::<clap_event_header>().write(header) };
        fill(event.as_mut_ptr());
        // SAFETY: the host's queue during its process call; it copies the event before it returns.
        self.out.is_some_and(|out| out.try_push.is_some_and(|push| unsafe { push(out, event.as_ptr().cast()) }))
    }
    fn note(&self, type_: u16, time: u32, note: &Held, velocity: f64) -> Result<(), Refused> {
        // SAFETY: push's own event.
        let sent = self.push::<clap_event_note>(CLAP_CORE_EVENT_SPACE_ID, type_, time, |e| unsafe {
            (*e).note_id = note.id;
            (*e).port_index = 0;
            (*e).channel = note.channel;
            (*e).key = note.key;
            (*e).velocity = velocity;
        });
        sent.then_some(()).ok_or(Refused)
    }
    /// Sends the step's lock on the track's lane, when the host knows such events.
    fn lock(&self, time: u32, track: u32, channel: i16, value: f64) -> Result<(), Refused> {
        let Some(space) = self.s.lock_space else { return Ok(()) };
        let channel = if self.values.of(params::lock_scope(track)) != 0.0 { channel } else { -1 };
        // SAFETY: push's own event.
        let sent = self.push::<sys::oscairn_event_param_target>(space, sys::OSCAIRN_EVENT_PARAM_TARGET as u16, time, |e| unsafe {
            (*e).lane = track;
            (*e).mode = sys::oscairn_param_target_mode::OSCAIRN_PARAM_TARGET_SET;
            (*e).note_id = -1;
            (*e).port_index = -1;
            (*e).channel = channel;
            (*e).key = -1;
            (*e).value = value;
        });
        sent.then_some(()).ok_or(Refused)
    }
    /// Stores a read-only parameter and tells the host when it changed, or when the host refused it before.
    fn readback(&mut self, id: u32, value: f64, time: u32) {
        let place = if id == params::ACTIVE_PATTERN { 0 } else { ((id - params::playhead(0)) / 10 + 1) as usize };
        if self.values.of(id) == value && !self.s.unsent[place] {
            return;
        }
        self.values.store(id, value);
        // SAFETY: push's own event.
        let sent = self.push::<clap_event_param_value>(CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, time, |e| unsafe {
            (*e).param_id = id;
            (*e).note_id = -1;
            (*e).port_index = -1;
            (*e).channel = -1;
            (*e).key = -1;
            (*e).value = value;
        });
        self.s.unsent[place] = !sent;
    }
    /// Releases the tracks' notes that `which` names, in track order.
    fn release(&mut self, time: u32, which: impl Fn(&Values, u32, &Held) -> bool) -> Result<(), Refused> {
        for track in 0..TRACKS {
            if let Some(held) = self.s.held[track as usize].filter(|h| which(self.values, track, h)) {
                self.note(CLAP_EVENT_NOTE_OFF, time, &held, 0.0)?;
                self.s.held[track as usize] = None;
            }
        }
        Ok(())
    }

    fn block(&mut self, input: &mut Input, transport: Option<&clap_event_transport>, frames: u32) -> Result<clap_process_status, Refused> {
        const NEEDED: u32 = CLAP_TRANSPORT_IS_PLAYING | CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE;
        let values = self.values;
        let Some(t) = transport.filter(|t| t.flags & NEEDED == NEEDED && (1.0..=1000.0).contains(&t.tempo)) else {
            input.apply_until(frames, values);
            self.release(0, |_, _, _| true)?;
            self.s.stop();
            self.readback(params::ACTIVE_PATTERN, values.of(params::REQUESTED_PATTERN), 0);
            for track in 0..TRACKS {
                self.readback(params::playhead(track), -1.0, 0);
            }
            return Ok(CLAP_PROCESS_CONTINUE);
        };
        let beat_start = t.song_pos_beats as f64 / CLAP_BEATTIME_FACTOR as f64;
        let samples_per_beat = self.s.rate * 60.0 / t.tempo;
        // A beat's sample in this block: 0 when it is past, `frames` when it is after the block.
        let offset = |beat: f64| {
            let v = (beat - beat_start) * samples_per_beat;
            if v <= 0.0 {
                0
            } else if v >= f64::from(frames) {
                frames
            } else {
                v.round() as u32
            }
        };
        let mut next = self.s.last_step + 1;
        let starting = self.s.last_step < 0;
        // Starting, or the transport jumped: from the step under it, or the next one when its gate has closed.
        if starting || next as f64 * STEP_BEATS < beat_start - STEP_BEATS || self.s.last_step as f64 * STEP_BEATS > beat_start + 1e-9 {
            self.release(0, |_, _, _| true)?;
            let current = (beat_start / STEP_BEATS + 1e-9).floor() as i64;
            let open = beat_start - current as f64 * STEP_BEATS < GATE * STEP_BEATS;
            next = if open { current } else { current + 1 }.max(0);
            if !starting {
                self.s.pattern_start = 0;
                self.s.launch_beat = -1.0;
            }
        }
        let bar_beats = if t.flags & CLAP_TRANSPORT_HAS_TIME_SIGNATURE != 0 && t.tsig_num != 0 && t.tsig_denom != 0 {
            f64::from(t.tsig_num) * 4.0 / f64::from(t.tsig_denom)
        } else {
            4.0
        };
        let bar_start = t.bar_start as f64 / CLAP_BEATTIME_FACTOR as f64;
        let mut time = 0;
        // Bounded against hostile hosts: normal rates, blocks and the host's own event limits fit comfortably.
        for _ in 0..4096 {
            self.release(time, |_, _, held| offset(held.end()) <= time)?;
            input.apply_until(time, values);
            self.release(time, |v, track, held| v.of(params::mute(track)) != 0.0 || f64::from(held.channel) != v.of(params::channel(track)))?;

            let request = values.of(params::REQUESTED_PATTERN) as u32;
            if f64::from(request) == values.of(params::ACTIVE_PATTERN) {
                self.s.launch_beat = -1.0;
            } else if starting && time == 0 {
                self.readback(params::ACTIVE_PATTERN, f64::from(request), time);
                self.s.launch_beat = -1.0;
            } else if self.s.launch_beat < 0.0 || self.s.queued != request {
                let beat = beat_start + f64::from(time) / samples_per_beat;
                self.s.launch_beat = bar_start + ((beat - bar_start) / bar_beats - 1e-9).ceil() * bar_beats;
                self.s.queued = request;
            }
            if self.s.launch_beat >= 0.0 && offset(self.s.launch_beat) <= time {
                self.release(time, |_, _, _| true)?;
                next = ((self.s.launch_beat / STEP_BEATS - 1e-9).ceil() as i64).max(0);
                self.s.pattern_start = next;
                self.readback(params::ACTIVE_PATTERN, f64::from(request), time);
                self.s.launch_beat = -1.0;
            }
            self.readback(params::ACTIVE_PATTERN, values.of(params::ACTIVE_PATTERN), time);

            if offset(next as f64 * STEP_BEATS) <= time {
                self.release(time, |_, _, _| true)?;
                let pattern = values.of(params::ACTIVE_PATTERN) as u32;
                self.s.last_step = next;
                for track in 0..TRACKS {
                    let length = values.of(params::length(pattern, track)) as i64; // at least 1, its range's lowest
                    let step = (next - self.s.pattern_start).rem_euclid(length) as u32;
                    self.readback(params::playhead(track), f64::from(step), time);
                    let of = |kind| values.of(params::step(pattern, track, kind, step));
                    if values.of(params::mute(track)) != 0.0 || of(StepKind::On) == 0.0 {
                        continue;
                    }
                    let held = Held { step: next, key: of(StepKind::Note) as i16, channel: values.of(params::channel(track)) as i16, id: self.s.next_note };
                    self.s.next_note = self.s.next_note.wrapping_add(1) & i32::MAX;
                    self.lock(time, track, held.channel, of(StepKind::Lock))?;
                    self.note(CLAP_EVENT_NOTE_ON, time, &held, if step.is_multiple_of(4) { 1.0 } else { 0.7 })?;
                    self.s.held[track as usize] = Some(held);
                }
                next += 1;
            }

            let mut due = offset(next as f64 * STEP_BEATS);
            for track in 0..TRACKS {
                if let Some(held) = self.s.held[track as usize] {
                    due = due.min(offset(held.end()));
                }
                self.readback(params::playhead(track), values.of(params::playhead(track)), time);
            }
            due = due.min(input.due().unwrap_or(due));
            if self.s.launch_beat >= 0.0 {
                due = due.min(offset(self.s.launch_beat));
            }
            if due >= frames {
                return Ok(CLAP_PROCESS_CONTINUE);
            }
            time = time.max(due);
        }
        Ok(CLAP_PROCESS_ERROR)
    }
}

struct Sequencer {
    plugin: clap_plugin,
    host: *const clap_host,
    values: Values,
    state: UnsafeCell<State>,
}

/// # Safety
/// `p` is a plugin [`factory_create`] made, not yet destroyed.
unsafe fn this<'a>(p: *const clap_plugin) -> &'a Sequencer {
    // SAFETY: plugin_data is the instance's own box, until destroy.
    unsafe { &*(*p).plugin_data.cast::<Sequencer>() }
}

/// `f`'s answer, or `fallback` when it panics: a panic must not unwind into the host.
fn caught<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

/// Whether `p` is not null and carries its instance.
///
/// # Safety
/// `p` is null or a clap_plugin.
unsafe fn live(p: *const clap_plugin) -> bool {
    // SAFETY: the caller's.
    !p.is_null() && !unsafe { (*p).plugin_data }.is_null()
}

/// # Safety
/// As [`this`], in a call CLAP never makes while another that uses the state runs: init, activate, reset and process.
#[allow(clippy::mut_from_ref)]
unsafe fn state<'a>(p: *const clap_plugin) -> &'a mut State {
    // SAFETY: the caller's: no other reference to the state lives.
    unsafe { &mut *this(p).state.get() }
}

unsafe extern "C" fn init(p: *const clap_plugin) -> bool {
    // SAFETY: null or the host's plugin.
    if !unsafe { live(p) } {
        return false;
    }
    // SAFETY: as init_live.
    caught(false, || unsafe { init_live(p) })
}

/// # Safety
/// `p` is a live plugin, in its init.
unsafe fn init_live(p: *const clap_plugin) -> bool {
    // SAFETY: the host's table, which outlives the plugin; the id is NUL-terminated.
    let registry = unsafe {
        this(p)
            .host
            .as_ref()
            .and_then(|h| h.get_extension.map(|get| get(h, CLAP_EXT_EVENT_REGISTRY.as_ptr()).cast::<clap_host_event_registry>().as_ref()))
            .flatten()
    };
    let mut space = 0;
    let known = registry.and_then(|r| r.query).is_some_and(|query| {
        // SAFETY: the host's call with a NUL-terminated name and our own out value.
        unsafe { query(this(p).host, sys::OSCAIRN_EVENT_SPACE_PARAM_TARGET.as_ptr().cast(), &mut space) }
    });
    // SAFETY: init, before any other call.
    unsafe { state(p) }.lock_space = known.then_some(space);
    true
}

unsafe extern "C" fn destroy(p: *const clap_plugin) {
    // SAFETY: null or the host's plugin.
    if unsafe { live(p) } {
        // SAFETY: the box factory_create leaked; the host's last call for it.
        caught((), || drop(unsafe { Box::from_raw((*p).plugin_data.cast::<Sequencer>()) }));
    }
}

unsafe extern "C" fn activate(p: *const clap_plugin, rate: f64, _min: u32, _max: u32) -> bool {
    // SAFETY: null or the host's plugin.
    if !(8000.0..=768_000.0).contains(&rate) || !unsafe { live(p) } {
        return false;
    }
    // SAFETY: CLAP does not process a plugin while activating it.
    let s = unsafe { state(p) };
    s.rate = rate;
    s.stop();
    true
}

unsafe extern "C" fn deactivate(_: *const clap_plugin) {}
unsafe extern "C" fn start_processing(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn stop_processing(_: *const clap_plugin) {}
unsafe extern "C" fn on_main_thread(_: *const clap_plugin) {}

unsafe extern "C" fn reset(p: *const clap_plugin) {
    // SAFETY: null or the host's plugin.
    if unsafe { live(p) } {
        // SAFETY: on the audio thread, never during process.
        caught((), || unsafe { state(p) }.stop());
    }
}

unsafe extern "C" fn process(p: *const clap_plugin, block: *const clap_process) -> clap_process_status {
    // SAFETY: null or the host's plugin.
    if block.is_null() || !unsafe { live(p) } {
        return CLAP_PROCESS_ERROR;
    }
    // SAFETY: the host's block with its lists and transport, live for this call, on the one audio thread.
    caught(CLAP_PROCESS_ERROR, || unsafe {
        let block = &*block;
        let transport = (!block.transport.is_null()).then(|| block.transport.read_unaligned());
        let mut run = Run { values: &this(p).values, s: state(p), out: block.out_events.as_ref() };
        run.block(&mut Input::new(block.in_events), transport.as_ref(), block.frames_count).unwrap_or(CLAP_PROCESS_CONTINUE)
    })
}

/// Copies `text` and its NUL into `to`, cut to fit.
fn copy(text: &str, to: &mut [c_char]) {
    let Some(room) = to.len().checked_sub(1) else { return };
    let n = text.len().min(room);
    for (d, b) in to.iter_mut().zip(&text.as_bytes()[..n]) {
        *d = *b as c_char;
    }
    to[n] = 0;
}

unsafe extern "C" fn note_ports_count(_: *const clap_plugin, input: bool) -> u32 {
    u32::from(!input)
}
unsafe extern "C" fn note_ports_get(_: *const clap_plugin, index: u32, input: bool, info: *mut clap_note_port_info) -> bool {
    if input || index != 0 || info.is_null() {
        return false;
    }
    // SAFETY: the host's structure to fill; all zero is a valid one.
    let info = unsafe {
        info.write_bytes(0, 1);
        &mut *info
    };
    info.supported_dialects = CLAP_NOTE_DIALECT_CLAP;
    info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    copy("Tracks", &mut info.name);
    true
}
static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_ports_count), get: Some(note_ports_get) };

unsafe extern "C" fn params_count(_: *const clap_plugin) -> u32 {
    COUNT
}
unsafe extern "C" fn params_info(_: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    let Some(spec) = params::spec(index).filter(|_| !info.is_null()) else { return false };
    // SAFETY: the host's structure to fill; all zero is a valid one.
    let info = unsafe {
        info.write_bytes(0, 1);
        &mut *info
    };
    info.id = params::id(index);
    info.flags = spec.flags;
    (info.min_value, info.max_value, info.default_value) = (spec.min, spec.max, spec.default);
    let (module, name) = params::names(index);
    copy(&module, &mut info.module);
    copy(&name, &mut info.name);
    true
}
unsafe extern "C" fn params_value(p: *const clap_plugin, id: clap_id, value: *mut f64) -> bool {
    // SAFETY: null or the host's plugin.
    if value.is_null() || !unsafe { live(p) } {
        return false;
    }
    // SAFETY: our live instance, of which only the atomic values are read, and the host's out value.
    unsafe { this(p).values.get(id).map(|v| value.write(v)).is_some() }
}
/// Whether `id` is a track's MIDI channel, 0 to 15 and shown as 1 to 16.
fn is_channel(id: clap_id) -> bool {
    (0..TRACKS).any(|t| id == params::channel(t))
}
fn spec_of(id: clap_id) -> Option<params::Spec> {
    params::spec(params::index(id)? as u32)
}
unsafe extern "C" fn params_to_text(_: *const clap_plugin, id: clap_id, value: f64, text: *mut c_char, size: u32) -> bool {
    let Some(spec) = spec_of(id).filter(|_| !text.is_null()) else { return false };
    let number = |v: f64| if v.is_nan() { "nan".into() } else { format!("{v:.0}") }; // as C prints it
    let shown = match id {
        params::REQUESTED_PATTERN | params::ACTIVE_PATTERN => if value >= 0.5 { "B" } else { "A" }.into(),
        _ if is_channel(id) => number(value + 1.0),
        _ if spec.is_stepped() => number(value),
        _ => number(value * 100.0) + "%",
    };
    if size > 0 {
        // SAFETY: the host's buffer of `size` characters.
        copy(&shown, unsafe { std::slice::from_raw_parts_mut(text, size as usize) });
    }
    true
}
unsafe extern "C" fn params_from_text(_: *const clap_plugin, id: clap_id, text: *const c_char, value: *mut f64) -> bool {
    let Some(spec) = spec_of(id).filter(|s| !s.is_read_only() && !text.is_null() && !value.is_null()) else { return false };
    // SAFETY: the host's NUL-terminated text.
    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
    let parsed = if id == params::REQUESTED_PATTERN && matches!(bytes, b"A" | b"B") {
        f64::from(bytes == b"B")
    } else {
        let mut end = null_mut();
        // SAFETY: the same text; strtod sets `end` within it.
        let number = unsafe { strtod(text, &mut end) };
        if std::ptr::eq(end, text) || !number.is_finite() {
            return false;
        }
        match number {
            n if is_channel(id) => n - 1.0,
            n if spec.is_stepped() => n,
            n => n / 100.0,
        }
    };
    // SAFETY: the host's out value.
    unsafe { value.write(spec.clamp(parsed)) };
    true
}
unsafe extern "C" fn params_flush(p: *const clap_plugin, input: *const clap_input_events, _: *const clap_output_events) {
    // SAFETY: null or the host's plugin.
    if unsafe { live(p) } {
        // SAFETY: our live instance, of which only the atomic values are touched, and the host's list.
        caught((), || unsafe { Input::new(input).apply_until(u32::MAX, &this(p).values) });
    }
}
static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info),
    get_value: Some(params_value),
    value_to_text: Some(params_to_text),
    text_to_value: Some(params_from_text),
    flush: Some(params_flush),
};

unsafe extern "C" fn lanes_count(_: *const clap_plugin) -> u32 {
    TRACKS
}
unsafe extern "C" fn lanes_get(_: *const clap_plugin, index: u32, info: *mut sys::oscairn_param_target_lane_info) -> bool {
    if index >= TRACKS || info.is_null() {
        return false;
    }
    // SAFETY: the host's structure to fill.
    let info = unsafe { &mut *info };
    info.lane = index;
    copy(&format!("Track {} Lock", index + 1), &mut info.name);
    true
}
static LANES: sys::oscairn_plugin_param_target_lanes = sys::oscairn_plugin_param_target_lanes { count: Some(lanes_count), get: Some(lanes_get) };

unsafe extern "C" fn get_extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated id.
    match unsafe { CStr::from_ptr(id) } {
        id if id == CLAP_EXT_NOTE_PORTS => from_ref(&NOTE_PORTS).cast(),
        id if id == CLAP_EXT_PARAMS => from_ref(&PARAMS).cast(),
        id if id.to_bytes_with_nul() == sys::OSCAIRN_EXT_PARAM_TARGET_LANES => from_ref(&LANES).cast(),
        _ => null(),
    }
}

struct Features([*const c_char; 2]);
// SAFETY: pointers to 'static text only.
unsafe impl Sync for Features {}
static FEATURES: Features = Features([CLAP_PLUGIN_FEATURE_NOTE_EFFECT.as_ptr(), null()]);
const ID: &CStr = c"org.oscairn.step-sequencer";
static DESCRIPTOR: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: ID.as_ptr(),
    name: c"Oscairn Step Sequencer".as_ptr(),
    vendor: c"Oscairn".as_ptr(),
    url: c"https://github.com/oscairn/oscairn".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
    description: c"Two tracks and two patterns following the host transport".as_ptr(),
    features: FEATURES.0.as_ptr(),
};

unsafe extern "C" fn factory_count(_: *const clap_plugin_factory) -> u32 {
    1
}
unsafe extern "C" fn factory_descriptor(_: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    if index == 0 {
        &DESCRIPTOR
    } else {
        null()
    }
}
unsafe extern "C" fn factory_create(_: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    // SAFETY: the host's NUL-terminated id.
    if id.is_null() || unsafe { CStr::from_ptr(id) } != ID {
        return null();
    }
    let plugin = clap_plugin {
        desc: &DESCRIPTOR,
        plugin_data: null_mut(),
        init: Some(init),
        destroy: Some(destroy),
        activate: Some(activate),
        deactivate: Some(deactivate),
        start_processing: Some(start_processing),
        stop_processing: Some(stop_processing),
        reset: Some(reset),
        process: Some(process),
        get_extension: Some(get_extension),
        on_main_thread: Some(on_main_thread),
    };
    let state = State {
        lock_space: None,
        rate: 48000.0,
        held: [None; TRACKS as usize],
        unsent: [false; TRACKS as usize + 1],
        last_step: -1,
        pattern_start: 0,
        launch_beat: -1.0,
        queued: 0,
        next_note: 0,
    };
    let s = Box::into_raw(Box::new(Sequencer { plugin, host, values: Values::new(), state: UnsafeCell::new(state) }));
    // SAFETY: the box just leaked, which destroy frees.
    unsafe {
        (*s).plugin.plugin_data = s.cast();
        &raw const (*s).plugin
    }
}
static FACTORY: clap_plugin_factory =
    clap_plugin_factory { get_plugin_count: Some(factory_count), get_plugin_descriptor: Some(factory_descriptor), create_plugin: Some(factory_create) };

unsafe extern "C" fn entry_init(_: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_factory(id: *const c_char) -> *const c_void {
    // SAFETY: the host's NUL-terminated id.
    if !id.is_null() && unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID {
        from_ref(&FACTORY).cast()
    } else {
        null()
    }
}
/// The CLAP entry point.
#[no_mangle]
#[allow(non_upper_case_globals)]
pub static clap_entry: clap_plugin_entry =
    clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(entry_init), deinit: Some(entry_deinit), get_factory: Some(entry_factory) };
