// SPDX-License-Identifier: MIT
//! The CLAP side: the entry, the factory and an instance's tables, each calling a [`Plugin`]. Every call is guarded
//! against a panic (with `panic = "unwind"`; a plugin built with `panic = "abort"` ends its process instead, and
//! Oscairn restarts a worker), and an instance whose plugin panicked outputs silence from then on.
use crate::state;
use crate::{copy, Asset, Block, Event, Host, Note, Params, Plugin, Status, CLAP_VERSION};
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::*;
use clap_sys::ext::audio_ports::*;
use clap_sys::ext::note_ports::*;
use clap_sys::ext::params::*;
use clap_sys::ext::state::*;
use clap_sys::factory::plugin_factory::*;
use clap_sys::host::clap_host;
use clap_sys::id::{clap_id, CLAP_INVALID_ID};
use clap_sys::plugin::*;
use clap_sys::process::*;
use clap_sys::stream::{clap_istream, clap_ostream};
use oscairn_clap_sys as sys;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::OnceLock;

/// One plugin type in a factory (what [`crate::entry!`] lists).
pub struct Class {
    descriptor: fn() -> &'static crate::Descriptor,
    create: unsafe fn(*const clap_host, *const clap_plugin_descriptor) -> *const clap_plugin,
}

impl Class {
    pub const fn of<P: Plugin>() -> Class {
        Class { descriptor: descriptor_of::<P>, create: create::<P> }
    }
}

fn descriptor_of<P: Plugin>() -> &'static crate::Descriptor {
    &P::DESCRIPTOR
}

/// The descriptors as CLAP takes them, made on first use; the feature lists end in a null.
struct Built(Vec<(clap_plugin_descriptor, Box<[*const c_char]>)>);
// SAFETY: every pointer is to 'static data (the descriptors' C strings) or to the boxes beside it, never written.
unsafe impl Send for Built {}
// SAFETY: as Send.
unsafe impl Sync for Built {}

/// A binary's plugin factory: [`crate::entry!`] makes one static.
#[repr(C)]
pub struct Factory {
    raw: clap_plugin_factory, // first: the host's pointer to it is a pointer to the Factory
    classes: &'static [Class],
    built: OnceLock<Built>,
}

impl Factory {
    pub const fn new(classes: &'static [Class]) -> Factory {
        Factory {
            raw: clap_plugin_factory {
                get_plugin_count: Some(factory_count),
                get_plugin_descriptor: Some(factory_descriptor),
                create_plugin: Some(factory_create),
            },
            classes,
            built: OnceLock::new(),
        }
    }
    /// # Safety
    /// `id` is a NUL-terminated string.
    pub unsafe fn get(&'static self, id: *const c_char) -> *const c_void {
        // SAFETY: the caller's.
        if !id.is_null() && unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID {
            std::ptr::from_ref(&self.raw).cast()
        } else {
            null()
        }
    }
    /// clap_entry.init: nothing to set up.
    pub extern "C" fn init(_path: *const c_char) -> bool {
        true
    }
    pub extern "C" fn deinit() {}
    fn built(&self) -> &Built {
        self.built.get_or_init(|| {
            Built(
                self.classes
                    .iter()
                    .map(|class| {
                        let d = (class.descriptor)();
                        let features: Box<[*const c_char]> = d.features.iter().map(|f| f.as_ptr()).chain([null()]).collect();
                        let raw = clap_plugin_descriptor {
                            clap_version: CLAP_VERSION,
                            id: d.id.as_ptr(),
                            name: d.name.as_ptr(),
                            vendor: d.vendor.as_ptr(),
                            url: d.url.as_ptr(),
                            manual_url: c"".as_ptr(),
                            support_url: c"".as_ptr(),
                            version: d.version.as_ptr(),
                            description: d.description.as_ptr(),
                            features: features.as_ptr(),
                        };
                        (raw, features)
                    })
                    .collect(),
            )
        })
    }
    /// # Safety
    /// `f` is the `raw` of a live Factory.
    unsafe fn of<'a>(f: *const clap_plugin_factory) -> &'a Factory {
        // SAFETY: the caller's; raw is the first field of a repr(C) Factory.
        unsafe { &*f.cast::<Factory>() }
    }
}

unsafe extern "C" fn factory_count(f: *const clap_plugin_factory) -> u32 {
    // SAFETY: the host passes back our factory.
    unsafe { Factory::of(f) }.classes.len() as u32
}

unsafe extern "C" fn factory_descriptor(f: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    // SAFETY: as factory_count.
    let f = unsafe { Factory::of(f) };
    catch_unwind(|| f.built().0.get(index as usize).map_or(null(), |(d, _)| std::ptr::from_ref(d))).unwrap_or(null())
}

unsafe extern "C" fn factory_create(f: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    // SAFETY: as factory_count.
    let f = unsafe { Factory::of(f) };
    if host.is_null() || id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated id.
    let id = unsafe { CStr::from_ptr(id) };
    catch_unwind(AssertUnwindSafe(|| {
        let built = f.built();
        // SAFETY: our descriptors' ids, 'static C strings.
        let Some(i) = built.0.iter().position(|(d, _)| unsafe { CStr::from_ptr(d.id) }.eq(id)) else {
            return null();
        };
        // SAFETY: the host's table, and our 'static descriptor.
        unsafe { (f.classes[i].create)(host, &built.0[i].0) }
    }))
    .unwrap_or(null())
}

/// What only one thread at a time may touch: the plugin, and what it was activated with.
struct Inner<P> {
    plugin: Option<P>,
    rate: f64,
    max_frames: u32,
}

#[repr(C)]
struct Instance<P: Plugin> {
    raw: clap_plugin,
    host: Host,
    params: Params,
    busy: AtomicBool,          // Inner is held (Guard)
    failed: AtomicBool,        // the plugin panicked
    reset_pending: AtomicBool, // a reset came while Inner was held: done at the next block
    inner: UnsafeCell<Inner<P>>,
}

// SAFETY: Inner is reached only through a Guard, which `busy` makes exclusive; the rest is atomics or read-only.
unsafe impl<P: Plugin> Sync for Instance<P> {}

struct Guard<'a, P: Plugin>(&'a Instance<P>);

impl<P: Plugin> std::ops::Deref for Guard<'_, P> {
    type Target = Inner<P>;
    fn deref(&self) -> &Inner<P> {
        // SAFETY: this guard holds `busy`, so nothing else reaches Inner.
        unsafe { &*self.0.inner.get() }
    }
}

impl<P: Plugin> std::ops::DerefMut for Guard<'_, P> {
    fn deref_mut(&mut self) -> &mut Inner<P> {
        // SAFETY: as deref.
        unsafe { &mut *self.0.inner.get() }
    }
}

impl<P: Plugin> Drop for Guard<'_, P> {
    fn drop(&mut self) {
        self.0.busy.store(false, Release);
    }
}

impl<P: Plugin> Instance<P> {
    /// # Safety
    /// `p` is the `raw` of a live Instance<P> (a plugin pointer this crate created, as the host passes it back).
    unsafe fn of<'a>(p: *const clap_plugin) -> &'a Instance<P> {
        // SAFETY: the caller's; plugin_data points at the Instance.
        unsafe { &*(*p).plugin_data.cast::<Instance<P>>() }
    }
    /// Inner if no other thread holds it; never waits (the audio thread's way).
    fn try_lock(&self) -> Option<Guard<'_, P>> {
        self.busy.compare_exchange(false, true, Acquire, Relaxed).ok().map(|_| Guard(self))
    }
    /// Inner, waiting for a block in progress to end (the main thread's way).
    fn lock(&self) -> Guard<'_, P> {
        loop {
            if let Some(g) = self.try_lock() {
                return g;
            }
            std::thread::yield_now();
        }
    }
    /// Runs f, turning a panic into `fallback` and marking the instance failed.
    fn guarded<R>(&self, fallback: R, f: impl FnOnce() -> R) -> R {
        catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
            self.failed.store(true, Relaxed);
            fallback
        })
    }
}

/// # Safety
/// `host` is the host's live table; `desc` a 'static descriptor.
unsafe fn create<P: Plugin>(host: *const clap_host, desc: *const clap_plugin_descriptor) -> *const clap_plugin {
    let ids = P::PARAMS.iter().map(|p| p.id);
    if ids.clone().enumerate().any(|(i, id)| P::PARAMS[..i].iter().any(|p| p.id == id)) {
        return null(); // a duplicate parameter id: the host would refuse it anyway, with less said
    }
    let instance = Box::into_raw(Box::new(Instance::<P> {
        raw: clap_plugin {
            desc,
            plugin_data: null_mut(),
            init: Some(init::<P>),
            destroy: Some(destroy::<P>),
            activate: Some(activate::<P>),
            deactivate: Some(deactivate::<P>),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset::<P>),
            process: Some(process::<P>),
            get_extension: Some(get_extension::<P>),
            on_main_thread: Some(on_main_thread::<P>),
        },
        host: Host(host),
        params: Params::new(P::PARAMS),
        busy: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        reset_pending: AtomicBool::new(false),
        inner: UnsafeCell::new(Inner { plugin: None, rate: 48000.0, max_frames: 0 }),
    }));
    // SAFETY: just made, not yet shared.
    unsafe {
        (*instance).raw.plugin_data = instance.cast();
        &(*instance).raw
    }
}

unsafe extern "C" fn init<P: Plugin>(p: *const clap_plugin) -> bool {
    // SAFETY: the host passes back our plugin (all the calls below likewise).
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(false, || {
        s.lock().plugin = Some(P::new(s.host));
        true
    })
}

unsafe extern "C" fn destroy<P: Plugin>(p: *const clap_plugin) {
    // SAFETY: our plugin, destroyed once (CLAP); nothing reaches it after this.
    let s = unsafe { Box::from_raw((*p).plugin_data.cast::<Instance<P>>()) };
    let _ = catch_unwind(AssertUnwindSafe(|| drop(s)));
}

unsafe extern "C" fn activate<P: Plugin>(p: *const clap_plugin, rate: f64, _min: u32, max: u32) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(false, || {
        let mut g = s.lock();
        g.rate = rate;
        g.max_frames = max;
        g.plugin.as_mut().map(|plugin| plugin.activate(rate, max)).is_some()
    })
}

unsafe extern "C" fn deactivate<P: Plugin>(p: *const clap_plugin) {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded((), || {
        if let Some(plugin) = s.lock().plugin.as_mut() {
            plugin.deactivate();
        }
    })
}

unsafe extern "C" fn start_processing(_: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn stop_processing(_: *const clap_plugin) {}

unsafe extern "C" fn reset<P: Plugin>(p: *const clap_plugin) {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded((), || match s.try_lock() {
        Some(mut g) => {
            if let Some(plugin) = g.plugin.as_mut() {
                plugin.reset();
            }
        }
        None => s.reset_pending.store(true, Relaxed),
    })
}

unsafe extern "C" fn on_main_thread<P: Plugin>(p: *const clap_plugin) {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded((), || {
        if let Some(plugin) = s.lock().plugin.as_mut() {
            plugin.on_main_thread();
        }
    })
}

/// A host array as a slice (empty for null).
///
/// # Safety
/// `p` points at `n` live items, or is null.
unsafe fn slice<'a, T>(p: *const T, n: u32) -> &'a [T] {
    if p.is_null() || n == 0 {
        &[]
    } else {
        // SAFETY: the caller's.
        unsafe { std::slice::from_raw_parts(p, n as usize) }
    }
}

/// A channel's samples, or None.
///
/// # Safety
/// `b` is a host buffer of the current block.
unsafe fn channel(b: &clap_audio_buffer, c: usize) -> Option<*mut f32> {
    if b.data32.is_null() || c >= b.channel_count as usize {
        return None;
    }
    // SAFETY: the caller's; data32 holds channel_count pointers.
    let p = unsafe { *b.data32.add(c) };
    (!p.is_null()).then_some(p)
}

/// Before the first run: whether every input sample is zero; then each input port copied into the output port of the
/// same index, and every output channel without an input zeroed.
///
/// # Safety
/// The buffers are the host's for this block, each channel `frames` long.
unsafe fn prefill(inputs: &[clap_audio_buffer], outputs: &[clap_audio_buffer], frames: usize) -> bool {
    let mut silent = true;
    for b in inputs {
        for c in 0..b.channel_count as usize {
            // SAFETY: the caller's.
            if let Some(p) = unsafe { channel(b, c) } {
                // SAFETY: the caller's: a channel of `frames` samples.
                silent &= unsafe { std::slice::from_raw_parts(p, frames) }.iter().all(|&x| x == 0.0);
            }
        }
    }
    for (i, b) in outputs.iter().enumerate() {
        for c in 0..b.channel_count as usize {
            // SAFETY: the caller's.
            let Some(to) = (unsafe { channel(b, c) }) else { continue };
            // SAFETY: the caller's.
            match inputs.get(i).and_then(|input| unsafe { channel(input, c) }) {
                Some(from) if from == to => {}
                // SAFETY: both channels hold `frames` samples; ptr::copy allows overlap.
                Some(from) => unsafe { std::ptr::copy(from, to, frames) },
                // SAFETY: as above.
                None => unsafe { std::ptr::write_bytes(to, 0, frames) },
            }
        }
    }
    silent
}

/// Every output sample zeroed.
///
/// # Safety
/// As prefill.
unsafe fn silence(outputs: &[clap_audio_buffer], frames: usize) {
    for b in outputs {
        for c in 0..b.channel_count as usize {
            // SAFETY: the caller's.
            if let Some(p) = unsafe { channel(b, c) } {
                // SAFETY: the caller's.
                unsafe { std::ptr::write_bytes(p, 0, frames) };
            }
        }
    }
}

/// An event as [`Event`], or None for one the crate does not pass on. A parameter value for every note is stored in
/// `params` here, so it holds even when the plugin is not called.
///
/// # Safety
/// `h` heads a whole event of its `size`.
unsafe fn decode(h: &clap_event_header, params: &Params) -> Option<Event> {
    fn get<T>(h: &clap_event_header) -> Option<&T> {
        // SAFETY: decode's caller: h heads `size` bytes, checked to hold a T; CLAP events are aligned for their type.
        (h.size as usize >= std::mem::size_of::<T>()).then(|| unsafe { &*std::ptr::from_ref(h).cast::<T>() })
    }
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return None;
    }
    let note = |id, port, channel, key| Note { id, port, channel, key };
    Some(match h.type_ {
        CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE => {
            let e = get::<clap_event_note>(h)?;
            let n = note(e.note_id, e.port_index, e.channel, e.key);
            match h.type_ {
                CLAP_EVENT_NOTE_ON => Event::NoteOn { note: n, velocity: e.velocity },
                CLAP_EVENT_NOTE_OFF => Event::NoteOff { note: n, velocity: e.velocity },
                _ => Event::Choke(n),
            }
        }
        CLAP_EVENT_NOTE_EXPRESSION => {
            let e = get::<clap_event_note_expression>(h)?;
            Event::Expression { note: note(e.note_id, e.port_index, e.channel, e.key), kind: e.expression_id, value: e.value }
        }
        CLAP_EVENT_PARAM_VALUE => {
            let e = get::<clap_event_param_value>(h)?;
            let n = note(e.note_id, e.port_index, e.channel, e.key);
            let mut value = e.value;
            if n == Note::ANY && params.set(e.param_id, value) {
                value = params.get(e.param_id);
            }
            Event::Param { id: e.param_id, value, note: n }
        }
        CLAP_EVENT_PARAM_MOD => {
            let e = get::<clap_event_param_mod>(h)?;
            Event::Modulation { id: e.param_id, amount: e.amount, note: note(e.note_id, e.port_index, e.channel, e.key) }
        }
        CLAP_EVENT_MIDI => {
            let e = get::<clap_event_midi>(h)?;
            let [status, key, velocity] = e.data;
            let n = note(-1, e.port_index as i16, i16::from(status & 0x0f), i16::from(key & 0x7f));
            match status & 0xf0 {
                0x90 if velocity > 0 => Event::NoteOn { note: n, velocity: f64::from(velocity) / 127.0 },
                0x80 | 0x90 => Event::NoteOff { note: n, velocity: f64::from(velocity) / 127.0 },
                _ => Event::Midi { port: e.port_index, data: e.data },
            }
        }
        _ => return None,
    })
}

/// The events of a host list, by index.
struct Events<'a>(Option<&'a clap_input_events>, u32);

impl<'a> Events<'a> {
    /// # Safety
    /// `list` is the host's list for this call, or null.
    unsafe fn new(list: *const clap_input_events) -> Events<'a> {
        // SAFETY: the caller's.
        let list = unsafe { list.as_ref() };
        // SAFETY: the host's list and its own size function.
        let n = list.and_then(|l| l.size.map(|size| unsafe { size(l) })).unwrap_or(0);
        Events(list, n)
    }
    fn get(&self, i: u32) -> Option<&'a clap_event_header> {
        let l = self.0?;
        // SAFETY: the host's list, an index below its size; the event lives through the call.
        l.get.and_then(|get| unsafe { get(l, i).as_ref() })
    }
}

unsafe extern "C" fn process<P: Plugin>(p: *const clap_plugin, pr: *const clap_process) -> clap_process_status {
    // SAFETY: as init; the host's process structure for this call.
    let (s, pr) = unsafe { (Instance::<P>::of(p), &*pr) };
    // SAFETY: the host's buffers for this block.
    let (inputs, outputs) = unsafe { (slice(pr.audio_inputs, pr.audio_inputs_count), slice(pr.audio_outputs.cast_const(), pr.audio_outputs_count)) };
    let frames = pr.frames_count;
    let failed = s.failed.load(Relaxed);
    let guard = if failed { None } else { s.try_lock() };
    let Some(mut g) = guard else {
        // SAFETY: as above.
        unsafe { silence(outputs, frames as usize) };
        return if failed { CLAP_PROCESS_ERROR } else { CLAP_PROCESS_CONTINUE };
    };
    let status = s.guarded(None, || {
        let rate = g.rate;
        let plugin = g.plugin.as_mut()?;
        if s.reset_pending.swap(false, Relaxed) {
            plugin.reset();
        }
        // SAFETY: as above.
        let silent = unsafe { prefill(inputs, outputs, frames as usize) };
        // SAFETY: the host's lists for this call.
        let (events, out) = unsafe { (Events::new(pr.in_events), pr.out_events.as_ref()) };
        // SAFETY: the host's transport for this block, or null.
        let transport = unsafe { pr.transport.as_ref() };
        let mut block = Block { inputs, outputs, out, transport, params: &s.params, start: 0, end: 0, rate, steady_time: pr.steady_time, frames };
        let (mut next, mut at) = (0, 0);
        loop {
            while let Some(h) = (next < events.1).then(|| events.get(next)).flatten().filter(|h| h.time <= at) {
                block.start = at;
                block.end = at;
                // SAFETY: a host event, whole.
                if let Some(e) = unsafe { decode(h, &s.params) } {
                    plugin.event(&e, &mut block);
                }
                next += 1;
            }
            // A null event in the list is skipped rather than stopping the block.
            let end = match (next < events.1).then(|| events.get(next)) {
                Some(Some(h)) => h.time.min(frames),
                Some(None) => {
                    next += 1;
                    continue;
                }
                None => frames,
            };
            if end > at {
                block.start = at;
                block.end = end;
                plugin.render(&mut block);
            }
            if end >= frames {
                break;
            }
            at = end;
        }
        // Events timed past the block (a host's mistake) still arrive, at its end.
        block.start = frames;
        block.end = frames;
        for i in next..events.1 {
            // SAFETY: as above.
            if let Some(e) = events.get(i).and_then(|h| unsafe { decode(h, &s.params) }) {
                plugin.event(&e, &mut block);
            }
        }
        Some(plugin.status(silent))
    });
    drop(g);
    match status {
        Some(Status::Continue) => CLAP_PROCESS_CONTINUE,
        Some(Status::ContinueIfNotQuiet) => CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
        Some(Status::Tail) => CLAP_PROCESS_TAIL,
        Some(Status::Sleep) => CLAP_PROCESS_SLEEP,
        None => {
            // SAFETY: as above.
            unsafe { silence(outputs, frames as usize) };
            CLAP_PROCESS_ERROR
        }
    }
}

/// The extension tables, one set per plugin type.
struct Tables<P>(PhantomData<P>);

impl<P: Plugin> Tables<P> {
    const PARAMS: clap_plugin_params = clap_plugin_params {
        count: Some(params_count::<P>),
        get_info: Some(params_info::<P>),
        get_value: Some(params_value::<P>),
        value_to_text: Some(params_to_text::<P>),
        text_to_value: Some(params_from_text::<P>),
        flush: Some(params_flush::<P>),
    };
    const STATE: clap_plugin_state = clap_plugin_state { save: Some(state_save::<P>), load: Some(state_load::<P>) };
    const AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(audio_ports_count::<P>), get: Some(audio_ports_get::<P>) };
    const NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_ports_count::<P>), get: Some(note_ports_get::<P>) };
    const UI: sys::oscairn_plugin_ui = sys::oscairn_plugin_ui {
        param_hint: Some(ui_param_hint::<P>),
        algorithm: None,
        seconds: None,
        tab_count: None,
        tab: None,
        param_tab: None,
        value_icon: None,
    };
    const MEMORY: sys::oscairn_plugin_memory = sys::oscairn_plugin_memory { estimate: Some(memory_estimate::<P>), current: Some(memory_current::<P>) };
    const ASSETS: sys::oscairn_plugin_asset_dependencies =
        sys::oscairn_plugin_asset_dependencies { count: Some(assets_count::<P>), get: Some(assets_get::<P>), optional: Some(assets_optional::<P>) };
    const VOICE_BUDGET_1: sys::oscairn_plugin_voice_budget = sys::oscairn_plugin_voice_budget {
        honors_volume: Some(budget_honors_volume::<P>),
        set_limits: Some(budget_set_limits::<P>),
        active_voices: Some(budget_active_voices::<P>),
        notes: Some(budget_notes::<P>),
        importance: None,
    };
    const VOICE_BUDGET_2: sys::oscairn_plugin_voice_budget =
        sys::oscairn_plugin_voice_budget { importance: Some(budget_importance::<P>), ..Self::VOICE_BUDGET_1 };
}

fn ptr<T>(table: &'static T) -> *const c_void {
    std::ptr::from_ref(table).cast()
}

unsafe extern "C" fn get_extension<P: Plugin>(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-terminated id.
    let id = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
    let is = |name: &CStr| id == name.to_bytes_with_nul();
    let any_hint = P::PARAMS.iter().any(|p| p.hint != crate::Hint::NONE);
    match id {
        _ if is(CLAP_EXT_PARAMS) && !P::PARAMS.is_empty() => ptr(&Tables::<P>::PARAMS),
        _ if is(CLAP_EXT_STATE) => ptr(&Tables::<P>::STATE),
        _ if is(CLAP_EXT_AUDIO_PORTS) => ptr(&Tables::<P>::AUDIO_PORTS),
        _ if is(CLAP_EXT_NOTE_PORTS) && !(P::NOTE_INPUTS.is_empty() && P::NOTE_OUTPUTS.is_empty()) => ptr(&Tables::<P>::NOTE_PORTS),
        x if any_hint
            && [sys::OSCAIRN_EXT_UI.as_slice(), sys::OSCAIRN_EXT_UI_DRAFT_5, sys::OSCAIRN_EXT_UI_DRAFT_4, sys::OSCAIRN_EXT_UI_DRAFT_3].contains(&x) =>
        {
            ptr(&Tables::<P>::UI)
        }
        x if P::DECLARES_MEMORY && x == sys::OSCAIRN_EXT_MEMORY => ptr(&Tables::<P>::MEMORY),
        x if P::LISTS_ASSETS && (x == sys::OSCAIRN_EXT_ASSET_DEPENDENCIES || x == sys::OSCAIRN_EXT_ASSET_DEPENDENCIES_DRAFT_1) => ptr(&Tables::<P>::ASSETS),
        x if P::VOICE_BUDGET && P::VOICE_IMPORTANCE && (x == sys::OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2 || x == sys::OSCAIRN_EXT_VOICE_BUDGET) => {
            ptr(&Tables::<P>::VOICE_BUDGET_2)
        }
        x if P::VOICE_BUDGET && x == sys::OSCAIRN_EXT_VOICE_BUDGET => ptr(&Tables::<P>::VOICE_BUDGET_1),
        _ => null(),
    }
}

unsafe extern "C" fn params_count<P: Plugin>(_: *const clap_plugin) -> u32 {
    P::PARAMS.len() as u32
}

unsafe extern "C" fn params_info<P: Plugin>(plugin: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    let (Some(p), false) = (P::PARAMS.get(index as usize), info.is_null()) else { return false };
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(plugin) };
    // A loaded model's default, else the table's (main thread: waits for a block in progress, as a state save does).
    let default = s.guarded(p.default, || s.lock().plugin.as_ref().and_then(|g| g.param_default(p.id)).map_or(p.default, |d| p.clamp(d)));
    // SAFETY: the host's structure to fill.
    let info = unsafe { &mut *info };
    info.id = p.id;
    info.flags = p.flags;
    info.cookie = null_mut();
    copy(p.name, &mut info.name);
    copy(p.module, &mut info.module);
    info.min_value = p.min;
    info.max_value = p.max;
    info.default_value = default;
    true
}

unsafe extern "C" fn params_value<P: Plugin>(p: *const clap_plugin, id: clap_id, value: *mut f64) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    match (s.params.index(id), value.is_null()) {
        (Some(i), false) => {
            // SAFETY: the host's out value.
            unsafe { *value = s.params.at(i) };
            true
        }
        _ => false,
    }
}

unsafe extern "C" fn params_to_text<P: Plugin>(_: *const clap_plugin, id: clap_id, value: f64, out: *mut c_char, capacity: u32) -> bool {
    let Some(p) = P::PARAMS.iter().find(|p| p.id == id) else { return false };
    if out.is_null() || capacity == 0 {
        return false;
    }
    let Ok(text) = catch_unwind(|| P::value_to_text(id, value).unwrap_or_else(|| p.text(value))) else { return false };
    // SAFETY: the host's buffer of `capacity` chars.
    copy(&text, unsafe { std::slice::from_raw_parts_mut(out, capacity as usize) });
    true
}

unsafe extern "C" fn params_from_text<P: Plugin>(_: *const clap_plugin, id: clap_id, text: *const c_char, value: *mut f64) -> bool {
    let Some(p) = P::PARAMS.iter().find(|p| p.id == id) else { return false };
    if text.is_null() || value.is_null() {
        return false;
    }
    // SAFETY: the host's NUL-terminated text.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    let Some(v) = p.parse(&text) else { return false };
    // SAFETY: the host's out value.
    unsafe { *value = v };
    true
}

unsafe extern "C" fn params_flush<P: Plugin>(p: *const clap_plugin, input: *const clap_input_events, out: *const clap_output_events) {
    // SAFETY: as init; the host's lists for this call.
    let (s, events, out) = unsafe { (Instance::<P>::of(p), Events::new(input), out.as_ref()) };
    s.guarded((), || {
        // Never concurrent with process (CLAP), so the lock is free; were it not, the values are still stored.
        let mut g = s.try_lock();
        let rate = g.as_ref().map_or(48000.0, |g| g.rate);
        let mut block = Block { inputs: &[], outputs: &[], out, transport: None, params: &s.params, start: 0, end: 0, rate, steady_time: -1, frames: 0 };
        for i in 0..events.1 {
            // SAFETY: a host event, whole.
            let Some(e) = events.get(i).and_then(|h| unsafe { decode(h, &s.params) }) else { continue };
            if let Some(plugin) = g.as_mut().and_then(|g| g.plugin.as_mut()) {
                plugin.event(&e, &mut block);
            }
        }
    })
}

/// Writes all of `bytes`; false when the host's stream refuses.
///
/// # Safety
/// `stream` is the host's stream for this call.
unsafe fn write_all(stream: *const clap_ostream, mut bytes: &[u8]) -> bool {
    // SAFETY: the caller's.
    let Some(write) = (unsafe { stream.as_ref() }).and_then(|s| s.write) else { return false };
    while !bytes.is_empty() {
        // SAFETY: the host's stream, our bytes' true length.
        let n = unsafe { write(stream, bytes.as_ptr().cast(), bytes.len() as u64) };
        if n <= 0 {
            return false;
        }
        bytes = &bytes[(n as usize).min(bytes.len())..];
    }
    true
}

/// Reads the whole stream; None when the host's stream fails.
///
/// # Safety
/// `stream` is the host's stream for this call.
unsafe fn read_all(stream: *const clap_istream) -> Option<Vec<u8>> {
    // SAFETY: the caller's.
    let read = (unsafe { stream.as_ref() })?.read?;
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        // SAFETY: the host's stream, our buffer's true length.
        let n = unsafe { read(stream, chunk.as_mut_ptr().cast(), chunk.len() as u64) };
        match n {
            0 => return Some(bytes),
            n if n < 0 => return None,
            n => bytes.extend_from_slice(&chunk[..(n as usize).min(chunk.len())]),
        }
    }
}

unsafe extern "C" fn state_save<P: Plugin>(p: *const clap_plugin, stream: *const clap_ostream) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let Some(bytes) = s.guarded(None, || {
        let g = s.lock();
        let mut body = Vec::new();
        g.plugin.as_ref()?.save(&mut body);
        let values = P::PARAMS.iter().enumerate().map(|(i, p)| (p.id, s.params.at(i)));
        Some(state::write(P::STATE_VERSION, values, &body))
    }) else {
        return false;
    };
    // SAFETY: the host's stream.
    unsafe { write_all(stream, &bytes) }
}

unsafe extern "C" fn state_load<P: Plugin>(p: *const clap_plugin, stream: *const clap_istream) -> bool {
    // SAFETY: as init; the host's stream.
    let (s, bytes) = unsafe { (Instance::<P>::of(p), read_all(stream)) };
    let Some(bytes) = bytes else { return false };
    s.guarded(false, || {
        let mut g = s.lock();
        let Some(plugin) = g.plugin.as_mut() else { return false };
        let before: Vec<f64> = (0..P::PARAMS.len()).map(|i| s.params.at(i)).collect();
        s.params.reset();
        let loaded = match state::read(&bytes) {
            Ok(Some(saved)) if saved.version > P::STATE_VERSION => {
                Err(format!("state version {} is newer than this build reads ({})", saved.version, P::STATE_VERSION))
            }
            Ok(Some(saved)) => {
                for (id, value) in saved.values {
                    s.params.set(id, value);
                }
                plugin.load(saved.version, saved.body, &s.params)
            }
            Ok(None) => plugin.load_foreign(&bytes, &s.params),
            Err(e) => Err(e),
        };
        if loaded.is_err() {
            for (p, v) in P::PARAMS.iter().zip(before) {
                s.params.set(p.id, v);
            }
        }
        loaded.is_ok()
    })
}

unsafe extern "C" fn audio_ports_count<P: Plugin>(_: *const clap_plugin, input: bool) -> u32 {
    (if input { P::AUDIO_INPUTS } else { P::AUDIO_OUTPUTS }).len() as u32
}

unsafe extern "C" fn audio_ports_get<P: Plugin>(_: *const clap_plugin, index: u32, input: bool, info: *mut clap_audio_port_info) -> bool {
    let ports = if input { P::AUDIO_INPUTS } else { P::AUDIO_OUTPUTS };
    let (Some(port), false) = (ports.get(index as usize), info.is_null()) else { return false };
    // SAFETY: the host's structure to fill.
    let info = unsafe { &mut *info };
    info.id = index;
    copy(port.name, &mut info.name);
    info.flags = if index == 0 { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
    info.channel_count = port.channels;
    info.port_type = match port.channels {
        1 => CLAP_PORT_MONO.as_ptr(),
        2 => CLAP_PORT_STEREO.as_ptr(),
        _ => null(),
    };
    info.in_place_pair = CLAP_INVALID_ID;
    true
}

unsafe extern "C" fn note_ports_count<P: Plugin>(_: *const clap_plugin, input: bool) -> u32 {
    (if input { P::NOTE_INPUTS } else { P::NOTE_OUTPUTS }).len() as u32
}

unsafe extern "C" fn note_ports_get<P: Plugin>(_: *const clap_plugin, index: u32, input: bool, info: *mut clap_note_port_info) -> bool {
    let ports = if input { P::NOTE_INPUTS } else { P::NOTE_OUTPUTS };
    let (Some(port), false) = (ports.get(index as usize), info.is_null()) else { return false };
    // SAFETY: the host's structure to fill.
    let info = unsafe { &mut *info };
    info.id = index;
    info.supported_dialects = port.dialects;
    info.preferred_dialect = if port.dialects & CLAP_NOTE_DIALECT_CLAP != 0 { CLAP_NOTE_DIALECT_CLAP } else { port.dialects & port.dialects.wrapping_neg() };
    copy(port.name, &mut info.name);
    true
}

unsafe extern "C" fn ui_param_hint<P: Plugin>(_: *const clap_plugin, id: clap_id, hint: *mut sys::oscairn_param_hint) -> bool {
    let Some(p) = P::PARAMS.iter().find(|p| p.id == id && p.hint != crate::Hint::NONE) else { return false };
    if hint.is_null() {
        return false;
    }
    let h = p.hint;
    // SAFETY: the host's structure to fill.
    unsafe {
        *hint = sys::oscairn_param_hint {
            widget: h.widget,
            priority: h.priority,
            range_high: h.range_high,
            group: h.group,
            role: h.role,
            view: h.view,
            field: h.field,
            index: h.index,
        }
    };
    true
}

unsafe extern "C" fn memory_estimate<P: Plugin>(p: *const clap_plugin, rate: f64, max_frames: u32, out: *mut sys::oscairn_memory) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let Some(m) = s.guarded(None, || s.lock().plugin.as_ref()?.memory(rate, max_frames)) else { return false };
    // SAFETY: the host's out structure, when given.
    unsafe { out.as_mut() }.map(|out| *out = m).is_some()
}

unsafe extern "C" fn memory_current<P: Plugin>(p: *const clap_plugin, out: *mut sys::oscairn_memory) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let Some(m) = s.guarded(None, || {
        let g = s.lock();
        g.plugin.as_ref()?.memory(g.rate, g.max_frames)
    }) else {
        return false;
    };
    // SAFETY: the host's out structure, when given.
    unsafe { out.as_mut() }.map(|out| *out = m).is_some()
}

/// The plugin's assets now (main thread).
fn assets<P: Plugin>(s: &Instance<P>) -> Vec<Asset> {
    s.guarded(Vec::new(), || {
        let mut out = Vec::new();
        if let Some(plugin) = s.lock().plugin.as_ref() {
            plugin.assets(&mut out);
        }
        out
    })
}

unsafe extern "C" fn assets_count<P: Plugin>(p: *const clap_plugin) -> u32 {
    // SAFETY: as init.
    assets(unsafe { Instance::<P>::of(p) }).len() as u32
}

unsafe extern "C" fn assets_get<P: Plugin>(p: *const clap_plugin, index: u32, out: *mut sys::oscairn_asset_ref) -> bool {
    // SAFETY: as init.
    let list = assets(unsafe { Instance::<P>::of(p) });
    let Some(r) = list.get(index as usize).and_then(|a| a.to_ref().ok()) else { return false };
    // SAFETY: the host's out structure, when given.
    unsafe { out.as_mut() }.map(|out| *out = r).is_some()
}

unsafe extern "C" fn assets_optional<P: Plugin>(p: *const clap_plugin, index: u32) -> bool {
    // SAFETY: as init.
    assets(unsafe { Instance::<P>::of(p) }).get(index as usize).is_some_and(|a| a.optional)
}

unsafe extern "C" fn budget_honors_volume<P: Plugin>(_: *const clap_plugin) -> bool {
    P::HONORS_VOLUME
}

// The voice budget's calls come on the audio thread between blocks, so Inner is free; were it held (a state save in
// a host that overlaps them, which Oscairn does not), a call is skipped rather than waited for.
unsafe extern "C" fn budget_set_limits<P: Plugin>(p: *const clap_plugin, limit: u32, contexts: *const sys::oscairn_voice_budget_context, count: u32) {
    // SAFETY: as init; the host's `count` contexts.
    let (s, contexts) = unsafe { (Instance::<P>::of(p), slice(contexts, count)) };
    s.guarded((), || {
        if let Some(plugin) = s.try_lock().as_mut().and_then(|g| g.plugin.as_mut()) {
            plugin.set_voice_limits(limit, contexts);
        }
    })
}

unsafe extern "C" fn budget_active_voices<P: Plugin>(p: *const clap_plugin, cost: *mut f64) -> u32 {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let (n, c) = s.guarded((0, 0.0), || s.try_lock().and_then(|g| g.plugin.as_ref().map(|p| p.active_voices())).unwrap_or((0, 0.0)));
    // SAFETY: the host's out value, when given.
    if let Some(cost) = unsafe { cost.as_mut() } {
        *cost = c;
    }
    n
}

unsafe extern "C" fn budget_notes<P: Plugin>(p: *const clap_plugin, out: *mut sys::oscairn_voice_budget_note, capacity: u32) -> u32 {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    if out.is_null() || capacity == 0 {
        return 0;
    }
    // SAFETY: the host's array of `capacity` notes, ours to write during this call.
    let out = unsafe { std::slice::from_raw_parts_mut(out, capacity as usize) };
    s.guarded(0, || s.try_lock().and_then(|g| g.plugin.as_ref().map(|p| p.voice_notes(out))).unwrap_or(0)).min(capacity as usize) as u32
}

unsafe extern "C" fn budget_importance<P: Plugin>(p: *const clap_plugin, out: *mut sys::oscairn_voice_budget_importance, capacity: u32) -> u32 {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    if out.is_null() || capacity == 0 {
        return 0;
    }
    // SAFETY: the host's array of `capacity` contexts, ours to write during this call.
    let out = unsafe { std::slice::from_raw_parts_mut(out, capacity as usize) };
    s.guarded(0, || s.try_lock().and_then(|g| g.plugin.as_ref().map(|p| p.voice_importance(out))).unwrap_or(0)).min(capacity as usize) as u32
}
