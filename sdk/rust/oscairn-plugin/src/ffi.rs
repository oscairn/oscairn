// SPDX-License-Identifier: MIT
//! The CLAP side: the entry, the factory and an instance's tables, each calling a [`Plugin`]. Every call is guarded
//! against a panic (with `panic = "unwind"`; a plugin built with `panic = "abort"` ends its process instead, and
//! Oscairn restarts a worker), and an instance whose plugin panicked outputs silence from then on.
use crate::contexts::SoundContexts;
use crate::gui::{Editor, Gui, Parent, MAX_SIDE};
use crate::state;
use crate::{copy, Asset, Block, Event, Host, Item, MainThread, Note, Params, Plugin, PresetLocation, RenderMode, Status, CLAP_VERSION};
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::*;
use clap_sys::ext::audio_ports::*;
use clap_sys::ext::audio_ports_activation::*;
use clap_sys::ext::gui::*;
use clap_sys::ext::latency::*;
use clap_sys::ext::note_ports::*;
use clap_sys::ext::params::*;
use clap_sys::ext::preset_load::*;
use clap_sys::ext::render::*;
use clap_sys::ext::state::*;
use clap_sys::ext::tail::*;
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
use std::num::NonZeroU64;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::ptr::{null, null_mut, NonNull};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};

/// [`crate::plugin_path`].
pub(crate) static PLUGIN_PATH: OnceLock<PathBuf> = OnceLock::new();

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
    /// clap_entry.init: keeps the binary's path.
    ///
    /// # Safety
    /// `path` is null or a NUL-terminated string.
    pub unsafe extern "C" fn init(path: *const c_char) -> bool {
        // SAFETY: the caller's.
        if let Some(path) = unsafe { text(path) }.filter(|p| !p.is_empty()) {
            PLUGIN_PATH.get_or_init(|| path.into());
        }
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

/// What the instance offers beside the plugin, reached without `busy`: set once at init.
#[derive(Default)]
struct Beside {
    main: Option<Arc<dyn MainThread>>,
    sounds: Option<Arc<dyn SoundContexts>>,
    /// The host's ids of the event spaces the plugin asked for.
    beat: Option<u16>,
    harmony: Option<u16>,
    target: Option<u16>,
}

#[repr(C)]
struct Instance<P: Plugin> {
    raw: clap_plugin,
    host: Host,
    params: Arc<Params>,
    edits: Arc<crate::gui::Edits>, // the editor's edits for the host
    perf: Arc<crate::gui::PerformanceTap>, // read-only performance input tap for the editor
    busy: AtomicBool,              // Inner is held (Guard)
    failed: AtomicBool,            // the plugin panicked
    reset_pending: AtomicBool,     // a reset came while Inner was held: done at the next block
    beside: OnceLock<Beside>,
    active: [AtomicU64; 2],        // the input and output ports the host activated, a bit each
    routed: AtomicU64,             // the output ports the host has set active and not since inactive
    ring_out: AtomicPtr<*mut f32>, // the next process call's ring-out channels, or null
    context_outputs: AtomicPtr<clap_audio_buffer>, // the next process call's context output buffers, or null
    context_outputs_count: AtomicU32, // count for context_outputs
    gui: Mutex<Option<Shown>>,     // the clap.gui editor; declared before inner, so dropped before the plugin
    inner: UnsafeCell<Inner<P>>,
}

// SAFETY: Inner is reached only through a Guard, which `busy` makes exclusive; the rest is atomics or read-only, but
// for `gui`, whose editor need not be Send: CLAP makes every clap.gui call and the plugin's destroy on the main thread.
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
    fn main_object(&self) -> Option<&dyn MainThread> {
        self.beside.get()?.main.as_deref()
    }
    fn sounds(&self) -> Option<&dyn SoundContexts> {
        self.beside.get()?.sounds.as_deref()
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
    // SAFETY: the caller's.
    unsafe { create_with::<P>(host, desc, None) }
}

/// # Safety
/// `host` is the host's live table; `desc` a 'static descriptor.
unsafe fn create_with<P: Plugin>(host: *const clap_host, desc: *const clap_plugin_descriptor, plugin: Option<P>) -> *const clap_plugin {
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
        params: Arc::new(Params::new(P::PARAMS)),
        edits: Arc::new(crate::gui::Edits::new(P::PARAMS.len())),
        perf: Arc::new(crate::gui::PerformanceTap::new()),
        busy: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        reset_pending: AtomicBool::new(false),
        beside: OnceLock::new(),
        active: [const { AtomicU64::new(!0) }; 2],
        routed: AtomicU64::new(0),
        ring_out: AtomicPtr::new(null_mut()),
        context_outputs: AtomicPtr::new(null_mut()),
        context_outputs_count: AtomicU32::new(0),
        gui: Mutex::new(None),
        inner: UnsafeCell::new(Inner { plugin, rate: 48000.0, max_frames: 0 }),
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
        let mut g = s.lock();
        let plugin = g.plugin.get_or_insert_with(|| P::new(s.host));
        s.beside.get_or_init(|| Beside {
            main: plugin.main_thread(),
            sounds: if P::SOUND_CONTEXTS { plugin.sound_contexts() } else { None },
            beat: P::BEAT_EVENTS.then(|| s.host.event_space(sys::ids::OSCAIRN_EVENT_SPACE_BEAT)).flatten(),
            harmony: P::HARMONY_EVENTS.then(|| s.host.event_space(sys::ids::OSCAIRN_EVENT_SPACE_HARMONY)).flatten(),
            target: (!P::LANES.is_empty()).then(|| s.host.event_space(sys::ids::OSCAIRN_EVENT_SPACE_PARAM_TARGET)).flatten(),
        });
        // A plugin that offers sounds must have them: the host reads a missing object as an instance without any.
        !P::SOUND_CONTEXTS || s.sounds().is_some()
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
        if !P::accepts_rate(rate) {
            return false;
        }
        let mut g = s.lock();
        g.rate = rate;
        g.max_frames = max;
        g.plugin.as_mut().map(|plugin| plugin.activate(rate, max)).is_some()
    })
}

unsafe extern "C" fn deactivate<P: Plugin>(p: *const clap_plugin) {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.perf.clear_held();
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
    s.perf.clear_held();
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
    if s.edits.closed() {
        s.host.gui_closed(false);
    }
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

/// A host string, or None for null and for one that is not UTF-8.
///
/// # Safety
/// `p` is null or a NUL-terminated string that lives for `'a`.
unsafe fn text<'a>(p: *const c_char) -> Option<&'a str> {
    // SAFETY: the caller's.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_str().ok()).flatten()
}

/// Writes `message` into the host's buffer, when it gave one.
///
/// # Safety
/// `to` is null or points at `capacity` chars.
unsafe fn tell(message: &str, to: *mut c_char, capacity: u32) {
    if !to.is_null() && capacity > 0 {
        // SAFETY: the caller's.
        copy(message, unsafe { std::slice::from_raw_parts_mut(to, capacity as usize) });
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

// Test-only scan work units: one per four-sample chunk, or one for a final remainder.
#[cfg(test)]
static PREFILL_SCAN_CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(test)]
static PREFILL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Before the first run: whether every input sample is zero; then each input port copied into the output port of the
/// same index, and every output channel without an input zeroed.
///
/// # Safety
/// The buffers are the host's for this block, each channel `frames` long.
unsafe fn prefill(inputs: &[clap_audio_buffer], outputs: &[clap_audio_buffer], frames: usize) -> bool {
    if frames == 0 {
        return true;
    }
    let mut silent = true;
    for b in inputs {
        for c in 0..b.channel_count as usize {
            // SAFETY: the caller's.
            if let Some(p) = unsafe { channel(b, c) } {
                if silent {
                    // SAFETY: the caller's channel; f32 and u32 have the same size and alignment.
                    let bits = unsafe { std::slice::from_raw_parts(p.cast::<u32>(), frames) };
                    let mut raw_any = 0u32;
                    let mut chunks = bits.chunks_exact(4);
                    for chunk in &mut chunks {
                        #[cfg(test)]
                        PREFILL_SCAN_CALLS.fetch_add(1, Relaxed);
                        raw_any |= chunk.iter().fold(0u32, |any, &x| any | x);
                    }
                    let remainder = chunks.remainder();
                    if !remainder.is_empty() {
                        #[cfg(test)]
                        PREFILL_SCAN_CALLS.fetch_add(1, Relaxed);
                        raw_any |= remainder.iter().fold(0u32, |any, &x| any | x);
                    }
                    // IEEE 754 binary32: masking the sign bit makes exactly +0 and -0 silent, including NaNs as sound.
                    silent = raw_any & 0x7fff_ffff == 0;
                }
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

/// A copy of the whole event T that `h` heads, or None when its size says it is not one.
///
/// # Safety
/// `h` heads `size` bytes of an event of T's type, if they are enough for a T; T is plain C data (no Drop).
unsafe fn whole<T>(h: &clap_event_header) -> Option<T> {
    // SAFETY: the caller's; the size is checked. A host's event list need not align its events for T.
    (h.size as usize >= std::mem::size_of::<T>()).then(|| unsafe { std::ptr::from_ref(h).cast::<T>().read_unaligned() })
}

/// Hands the plugin one event of a block or a flush. A space the plugin did not ask for is ignored, as is an event the
/// crate does not know.
///
/// # Safety
/// `h` heads a whole host event of its `size`, living as long as the block.
unsafe fn deliver<'a, P: Plugin>(s: &Instance<P>, plugin: &mut P, h: &'a clap_event_header, block: &mut Block<'a>) {
    // SAFETY (each `whole` below): the caller's, with the type each space and type of event has.
    let event = if h.space_id == CLAP_CORE_EVENT_SPACE_ID {
        match h.type_ {
            CLAP_EVENT_TRANSPORT => {
                // SAFETY: as above.
                block.transport = unsafe { whole(h) }.or(block.transport);
                if let Some(t) = block.transport.as_ref() {
                    s.perf.record_transport(t);
                }
                None
            }
            CLAP_EVENT_MIDI_SYSEX => {
                // SAFETY: as above; the message's bytes live through the call.
                if let Some(e) = unsafe { whole::<clap_event_midi_sysex>(h) } {
                    // SAFETY: as above.
                    let data = unsafe { slice(e.buffer, e.size) };
                    plugin.sysex(e.port_index, data, block);
                }
                None
            }
            // SAFETY: the caller's.
            _ => unsafe { decode(h, &s.params, P::CLAMP_BEFORE_ROUND) },
        }
    } else {
        let beside = s.beside.get();
        if beside.is_some_and(|b| b.beat == Some(h.space_id)) && h.type_ == sys::OSCAIRN_EVENT_BEAT as u16 {
            // SAFETY: as above.
            unsafe { whole::<sys::oscairn_event_beat>(h) }
                .filter(|e| e.tempo.is_finite() && e.tempo > 0.0)
                .map(|e| Event::Beat { beats: e.beats, tempo: e.tempo.clamp(1.0, 1000.0) })
        } else if beside.is_some_and(|b| b.harmony == Some(h.space_id)) && h.type_ == sys::OSCAIRN_EVENT_HARMONY as u16 {
            // SAFETY: as above.
            unsafe { whole::<sys::oscairn_event_harmony>(h) }.map(|e| Event::Harmony(e.harmony.into()))
        } else {
            None
        }
    };
    if let Some(e) = event {
        s.perf.record_event(&e);
        plugin.event(&e, block);
    }
}

/// An event as [`Event`], or None for one the crate does not pass on. A parameter value for every note is stored in
/// `params` here, so it holds even when the plugin is not called.
///
/// # Safety
/// `h` heads a whole event of its `size`.
pub(crate) unsafe fn decode(h: &clap_event_header, params: &Params, clamp_first: bool) -> Option<Event> {
    // SAFETY: the caller's, and the T each type of event is (CLAP).
    fn get<T>(h: &clap_event_header) -> Option<T> {
        // SAFETY: as above.
        unsafe { whole(h) }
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
                CLAP_EVENT_NOTE_ON if !e.velocity.is_finite() => return None,
                CLAP_EVENT_NOTE_ON => Event::NoteOn { note: n, velocity: e.velocity.clamp(0.0, 1.0) },
                CLAP_EVENT_NOTE_OFF => Event::NoteOff { note: n, velocity: if e.velocity.is_finite() { e.velocity.clamp(0.0, 1.0) } else { 0.0 }, midi: false },
                _ => Event::Choke(n),
            }
        }
        CLAP_EVENT_NOTE_EXPRESSION => {
            let e = get::<clap_event_note_expression>(h)?;
            if !e.value.is_finite() { return None; }
            Event::Expression { note: note(e.note_id, e.port_index, e.channel, e.key), kind: e.expression_id, value: e.value }
        }
        CLAP_EVENT_PARAM_VALUE => {
            let e = get::<clap_event_param_value>(h).filter(|e| e.value.is_finite())?;
            let n = note(e.note_id, e.port_index, e.channel, e.key);
            let mut value = e.value;
            if n == Note::ANY && (if clamp_first { params.set_clamped(e.param_id, value) } else { params.set(e.param_id, value) }) {
                value = params.get(e.param_id);
            }
            Event::Param { id: e.param_id, value, note: n }
        }
        CLAP_EVENT_PARAM_MOD => {
            let e = get::<clap_event_param_mod>(h).filter(|e| e.amount.is_finite())?;
            Event::Modulation { id: e.param_id, amount: e.amount, note: note(e.note_id, e.port_index, e.channel, e.key) }
        }
        CLAP_EVENT_MIDI => {
            let e = get::<clap_event_midi>(h)?;
            let [status, key, velocity] = e.data;
            let n = note(-1, e.port_index as i16, i16::from(status & 0x0f), i16::from(key & 0x7f));
            match status & 0xf0 {
                0x90 if velocity > 0 => Event::NoteOn { note: n, velocity: f64::from(velocity) / 127.0 },
                0x80 | 0x90 => Event::NoteOff { note: n, velocity: f64::from(velocity) / 127.0, midi: true },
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
    // This call's alone: taken even when the block is not rendered.
    let ring_out = s.ring_out.swap(null_mut(), Acquire);
    // SAFETY: ring_out_set checked four channels, which live until this call returns.
    let ring_out = (!ring_out.is_null()).then(|| unsafe { std::slice::from_raw_parts(ring_out.cast_const(), 4) });
    let context_outputs_ptr = s.context_outputs.swap(null_mut(), Acquire);
    let context_outputs_count = s.context_outputs_count.swap(0, Relaxed) as usize;
    let context_outputs = if !context_outputs_ptr.is_null() && context_outputs_count != 0 {
        // SAFETY: context_outputs_set stored a host buffer array of `context_outputs_count` entries living until this call returns.
        unsafe { std::slice::from_raw_parts(context_outputs_ptr.cast_const(), context_outputs_count) }
    } else {
        &[]
    };
    let failed = s.failed.load(Relaxed);
    let guard = if failed { None } else { s.try_lock() };
    let Some(mut g) = guard else {
        // SAFETY: as above.
        unsafe { silence(outputs, frames as usize) };
        return if failed { CLAP_PROCESS_ERROR } else { CLAP_PROCESS_CONTINUE };
    };
    let status = s.guarded(Err(Outcome::Failed), || {
        let rate = g.rate;
        let Some(plugin) = g.plugin.as_mut() else { return Err(Outcome::Failed) };
        if s.reset_pending.swap(false, Relaxed) {
            s.perf.clear_held();
            plugin.reset();
        }
        // SAFETY: the host's lists for this call.
        let (events, out) = unsafe { (Events::new(pr.in_events), pr.out_events.as_ref()) };
        // SAFETY: the host's transport for this block, or null.
        let transport = (!pr.transport.is_null()).then(|| unsafe { pr.transport.read_unaligned() });
        if let Some(t) = transport.as_ref() {
            s.perf.record_transport(t);
        }
        let mut block = Block {
            inputs,
            outputs,
            out,
            transport,
            params: &s.params,
            start: 0,
            end: 0,
            rate,
            steady_time: pr.steady_time,
            frames,
            target_space: s.beside.get().and_then(|b| b.target),
            ring_out,
            context_outputs,
            active: [s.active[0].load(Relaxed), s.active[1].load(Relaxed)],
            routed: s.routed.load(Relaxed),
        };
        plugin.begin_block(&mut block);
        s.edits.tell(&mut block);
        if P::EVENTS_BEFORE_RENDER {
            for i in 0..events.1 {
                if let Some(h) = events.get(i) {
                    // SAFETY: a host event, whole, living through the call.
                    unsafe { deliver(s, plugin, h, &mut block) };
                }
            }
            if !plugin.buffers_ok(&block) {
                return Err(Outcome::Buffers);
            }
            // SAFETY: as above.
            let silent = unsafe { prefill(inputs, outputs, frames as usize) };
            block.start = 0;
            block.end = frames;
            plugin.render(&mut block);
            return Ok(plugin.status(silent));
        }
        if !plugin.buffers_ok(&block) {
            return Err(Outcome::Buffers);
        }
        // SAFETY: as above.
        let silent = unsafe { prefill(inputs, outputs, frames as usize) };
        let mut next = 0u32;
        let mut done = 0u32;
        while next < events.1 {
            let Some(h) = events.get(next) else {
                next += 1;
                continue;
            };
            next += 1;
            // Events in a space it did not ask for are not this plugin's: ignore them without splitting the render.
            let asked = |b: &Beside| [b.beat, b.harmony].contains(&Some(h.space_id));
            if h.space_id != CLAP_CORE_EVENT_SPACE_ID && !s.beside.get().is_some_and(asked) {
                continue;
            }
            let at = h.time.min(frames);
            if at > done {
                block.start = done;
                block.end = at;
                plugin.render(&mut block);
                done = at;
            }
            // The event keeps its own time, even when it comes after an event with a later time.
            block.start = at;
            block.end = at;
            // SAFETY: a host event, whole, living through the call.
            unsafe { deliver(s, plugin, h, &mut block) };
        }
        block.start = done;
        block.end = frames;
        plugin.render(&mut block);
        Ok(plugin.status(silent))
    });
    drop(g);
    match status {
        Ok(Status::Continue) => CLAP_PROCESS_CONTINUE,
        Ok(Status::ContinueIfNotQuiet) => CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
        Ok(Status::Tail) => CLAP_PROCESS_TAIL,
        Ok(Status::Sleep) => CLAP_PROCESS_SLEEP,
        Err(Outcome::Buffers) => CLAP_PROCESS_ERROR,
        Err(Outcome::Failed) => {
            // SAFETY: as above.
            unsafe { silence(outputs, frames as usize) };
            CLAP_PROCESS_ERROR
        }
    }
}

enum Outcome {
    Failed,
    Buffers,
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
    const LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency_get::<P>) };
    const TAIL: clap_plugin_tail = clap_plugin_tail { get: Some(tail_get::<P>) };
    const RENDER: clap_plugin_render =
        clap_plugin_render { has_hard_realtime_requirement: Some(render_has_hard_realtime_requirement::<P>), set: Some(render_set::<P>) };
    const EFFECT_CONTEXTS: sys::oscairn_plugin_effect_contexts =
        sys::oscairn_plugin_effect_contexts { create: Some(effect_contexts_create::<P>), resources: Some(effect_contexts_resources::<P>) };
    const UI: sys::oscairn_plugin_ui = sys::oscairn_plugin_ui {
        param_hint: Some(ui_param_hint::<P>),
        algorithm: Some(ui_algorithm::<P>),
        seconds: Some(ui_seconds::<P>),
        tab_count: Some(ui_tab_count::<P>),
        tab: Some(ui_tab::<P>),
        param_tab: Some(ui_param_tab::<P>),
        value_icon: Some(ui_value_icon::<P>),
    };
    const ITEM_CHOICE: sys::oscairn_plugin_item_choice =
        sys::oscairn_plugin_item_choice { set_item: Some(item_choice_set::<P>), get_item: Some(item_choice_get::<P>) };
    const WIDGET_DATA: sys::oscairn_plugin_widget_data =
        sys::oscairn_plugin_widget_data { feed_count: Some(feed_count::<P>), feed: Some(feed_info::<P>), feed_read: Some(feed_read::<P>) };
    const PRESET_LOAD: clap_plugin_preset_load = clap_plugin_preset_load { from_location: Some(preset_load::<P>) };
    const PORT_ACTIVATION: clap_plugin_audio_ports_activation =
        clap_plugin_audio_ports_activation { can_activate_while_processing: Some(ports_while_processing), set_active: Some(ports_set_active::<P>) };
    const LANES: sys::oscairn_plugin_param_target_lanes = sys::oscairn_plugin_param_target_lanes { count: Some(lanes_count::<P>), get: Some(lanes_get::<P>) };
    const UI_CHANNEL: sys::oscairn_plugin_ui_channel = sys::oscairn_plugin_ui_channel {
        count: Some(ui_channel_count::<P>),
        get: Some(ui_channel_get::<P>),
        receive: if any_to_plugin(P::UI_CHANNELS) { Some(ui_channel_receive::<P>) } else { None },
    };
    const GUI: clap_plugin_gui = clap_plugin_gui {
        is_api_supported: Some(gui_is_api_supported::<P>),
        get_preferred_api: Some(gui_get_preferred_api::<P>),
        create: Some(gui_create::<P>),
        destroy: Some(gui_destroy::<P>),
        set_scale: Some(gui_set_scale::<P>),
        get_size: Some(gui_get_size::<P>),
        can_resize: Some(gui_can_resize::<P>),
        get_resize_hints: Some(gui_get_resize_hints::<P>),
        adjust_size: Some(gui_adjust_size::<P>),
        set_size: Some(gui_set_size::<P>),
        set_parent: Some(gui_set_parent::<P>),
        set_transient: Some(gui_set_transient),
        suggest_title: Some(gui_suggest_title::<P>),
        show: Some(gui_show::<P>),
        hide: Some(gui_hide::<P>),
    };
    const SOUND_CONTEXTS: sys::oscairn_plugin_sound_contexts = sys::oscairn_plugin_sound_contexts {
        capacity: Some(sounds_capacity::<P>),
        get: Some(sounds_get::<P>),
        prepare: Some(sounds_prepare::<P>),
        select: Some(sounds_select::<P>),
        discard: Some(sounds_discard::<P>),
        state: &raw const *Self::STATE_REF,
        prepare_preset: if P::PRESET_CONTEXTS { Some(sounds_prepare_preset::<P>) } else { None },
    };
    const STATE_REF: &'static clap_plugin_state = &Self::STATE;
    const SOUND_SNAPSHOTS: sys::oscairn_plugin_sound_snapshots = sys::oscairn_plugin_sound_snapshots {
        prepare: Some(snapshots_prepare::<P>),
        ring_out: if P::RING_OUT { Some(ring_out_set::<P>) } else { None },
        choke_retiring: if P::RING_OUT { Some(snapshots_choke::<P>) } else { None },
        save_sound: if P::SAVES_SOUNDS { Some(snapshots_save_sound::<P>) } else { None },
        sound_values: if P::SAVES_SOUNDS { Some(snapshots_values::<P>) } else { None },
        context_bus_count: if P::CONTEXT_BUSES > 0 { Some(snapshots_context_bus_count::<P>) } else { None },
        context_outputs: if P::CONTEXT_BUSES > 0 { Some(snapshots_context_outputs::<P>) } else { None },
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
    let any_hint = !P::TABS.is_empty() || P::PARAMS.iter().any(|p| p.hint != crate::Hint::NONE || !p.icons.is_empty());
    match id {
        _ if is(CLAP_EXT_PARAMS) && !P::PARAMS.is_empty() => ptr(&Tables::<P>::PARAMS),
        _ if is(CLAP_EXT_STATE) => ptr(&Tables::<P>::STATE),
        _ if is(CLAP_EXT_AUDIO_PORTS) => ptr(&Tables::<P>::AUDIO_PORTS),
        _ if is(CLAP_EXT_NOTE_PORTS) && !(P::NOTE_INPUTS.is_empty() && P::NOTE_OUTPUTS.is_empty()) => ptr(&Tables::<P>::NOTE_PORTS),
        _ if is(CLAP_EXT_LATENCY) => ptr(&Tables::<P>::LATENCY),
        _ if is(CLAP_EXT_TAIL) => ptr(&Tables::<P>::TAIL),
        _ if P::RENDER_MODE && is(CLAP_EXT_RENDER) => ptr(&Tables::<P>::RENDER),
        x if P::EFFECT_CONTEXTS && x == sys::OSCAIRN_EXT_EFFECT_CONTEXTS => ptr(&Tables::<P>::EFFECT_CONTEXTS),
        // Draft 3's hint struct is 12 bytes shorter than draft 4/5/6 (ui.h): only serve draft 4+.
        x if any_hint
            && [sys::OSCAIRN_EXT_UI.as_slice(), sys::OSCAIRN_EXT_UI_DRAFT_5, sys::OSCAIRN_EXT_UI_DRAFT_4].contains(&x) =>
        {
            ptr(&Tables::<P>::UI)
        }
        _ if P::PRESET_LOAD && (is(CLAP_EXT_PRESET_LOAD) || is(CLAP_EXT_PRESET_LOAD_COMPAT)) => ptr(&Tables::<P>::PRESET_LOAD),
        _ if P::PORT_ACTIVATION && (is(CLAP_EXT_AUDIO_PORTS_ACTIVATION) || is(CLAP_EXT_AUDIO_PORTS_ACTIVATION_COMPAT)) => ptr(&Tables::<P>::PORT_ACTIVATION),
        x if P::ITEM_CHOICE && x == sys::OSCAIRN_EXT_ITEM_CHOICE => ptr(&Tables::<P>::ITEM_CHOICE),
        x if !P::FEEDS.is_empty() && x == sys::OSCAIRN_EXT_WIDGET_DATA => ptr(&Tables::<P>::WIDGET_DATA),
        x if !P::LANES.is_empty() && x == sys::OSCAIRN_EXT_PARAM_TARGET_LANES => ptr(&Tables::<P>::LANES),
        x if !P::UI_CHANNELS.is_empty() && x == sys::OSCAIRN_EXT_UI_CHANNEL => ptr(&Tables::<P>::UI_CHANNEL),
        _ if P::GUI != Gui::NONE && is(CLAP_EXT_GUI) => ptr(&Tables::<P>::GUI),
        x if P::SOUND_CONTEXTS && x == sys::OSCAIRN_EXT_SOUND_CONTEXTS => ptr(&Tables::<P>::SOUND_CONTEXTS),
        x if P::SOUND_CONTEXTS
            && P::SOUND_SNAPSHOTS
            && (x == sys::OSCAIRN_EXT_SOUND_SNAPSHOTS || x == sys::OSCAIRN_EXT_SOUND_SNAPSHOTS_DRAFT_4) =>
        {
            ptr(&Tables::<P>::SOUND_SNAPSHOTS)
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
    let (Some(p), false) = (P::PARAMS.get(index as usize), info.is_null() || plugin.is_null()) else { return false };
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(plugin) };
    // A loaded model's default and runtime hidden flag, else the table's (main thread: waits for a block in progress).
    let (default, flags) = if !P::DYNAMIC_PARAM_INFO {
        (p.default, p.flags)
    } else {
        s.guarded((p.default, p.flags), || {
            let g = s.lock();
            let Some(plugin) = g.plugin.as_ref() else { return (p.default, p.flags) };
            let default = plugin.param_default(p.id).map_or(p.default, |d| p.clamp(d));
            let flags = match plugin.param_hidden(p.id) {
                Some(true) => p.flags | CLAP_PARAM_IS_HIDDEN,
                Some(false) => p.flags & !CLAP_PARAM_IS_HIDDEN,
                None => p.flags,
            };
            (default, flags)
        })
    };
    // SAFETY: the host's structure to fill.
    let info = unsafe { &mut *info };
    info.id = p.id;
    info.flags = flags;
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

/// A value's text as the host reads it: the main-thread object's, else the plugin's.
fn text_of<P: Plugin>(main: Option<&dyn MainThread>, id: u32, value: f64) -> Option<String> {
    main.and_then(|m| m.value_to_text(id, value)).map_or_else(|| P::value_to_text(id, value).ok(), Some)
}

unsafe extern "C" fn params_to_text<P: Plugin>(p: *const clap_plugin, id: clap_id, value: f64, out: *mut c_char, capacity: u32) -> bool {
    if !P::PARAMS.iter().any(|p| p.id == id) || out.is_null() || capacity == 0 {
        return false;
    }
    // SAFETY: as init.
    let main = unsafe { p.as_ref() }.and_then(|p| unsafe { Instance::<P>::of(p) }.main_object());
    let text = catch_unwind(AssertUnwindSafe(|| main.and_then(|m| m.value_to_text(id, value)).map_or_else(|| P::value_to_text(id, value), Ok)));
    let Ok(Ok(text)) = text else { return false };
    // SAFETY: the host's buffer of `capacity` chars.
    copy(&text, unsafe { std::slice::from_raw_parts_mut(out, capacity as usize) });
    true
}

unsafe extern "C" fn params_from_text<P: Plugin>(p: *const clap_plugin, id: clap_id, text: *const c_char, value: *mut f64) -> bool {
    if !P::PARAMS.iter().any(|p| p.id == id) || text.is_null() || value.is_null() {
        return false;
    }
    // SAFETY: the host's NUL-terminated UTF-8 text.
    let Ok(text) = (unsafe { CStr::from_ptr(text) }).to_str() else { return false };
    // SAFETY: as init.
    let main = unsafe { p.as_ref() }.and_then(|p| unsafe { Instance::<P>::of(p) }.main_object());
    let parsed = catch_unwind(AssertUnwindSafe(|| main.and_then(|m| m.text_to_value(id, text)).map_or_else(|| P::text_to_value(id, text), Ok)));
    let Ok(Ok(v)) = parsed else { return false };
    if !v.is_finite() {
        return false;
    }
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
        let mut block = Block {
            inputs: &[],
            outputs: &[],
            out,
            transport: None,
            params: &s.params,
            start: 0,
            end: 0,
            rate,
            steady_time: -1,
            frames: 0,
            target_space: s.beside.get().and_then(|b| b.target),
            ring_out: None,
            context_outputs: &[],
            active: [!0; 2],
            routed: 0,
        };
        // A flush is a boundary between blocks too: the selections queued since the last block take effect first.
        if let (true, Some(plugin)) = (P::SOUND_CONTEXTS, g.as_mut().and_then(|g| g.plugin.as_mut())) {
            plugin.begin_block(&mut block);
        }
        for i in 0..events.1 {
            let Some(h) = events.get(i) else { continue };
            match g.as_mut().and_then(|g| g.plugin.as_mut()) {
                // SAFETY: a host event, whole, living through the call.
                Some(plugin) => unsafe { deliver(s, plugin, h, &mut block) },
                // SAFETY: as above.
                None => drop(unsafe { decode(h, &s.params, P::CLAMP_BEFORE_ROUND) }),
            }
        }
        s.edits.tell(&mut block);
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

/// The most a state may hold; a longer stream is refused, not read into memory.
const MAX_STATE_BYTES: usize = 16 << 20;

/// Reads the whole stream; None when the host's stream fails or holds more than `MAX_STATE_BYTES`.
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
            n if bytes.len() + (n as usize).min(chunk.len()) > MAX_STATE_BYTES => return None,
            n => bytes.extend_from_slice(&chunk[..(n as usize).min(chunk.len())]),
        }
    }
}

unsafe extern "C" fn state_save<P: Plugin>(p: *const clap_plugin, stream: *const clap_ostream) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let Some(bytes) = s.guarded(None, || {
        let g = s.lock();
        let plugin = g.plugin.as_ref()?;
        let mut whole = Vec::new();
        if plugin.save_state(&s.params, &mut whole) {
            return Some(whole);
        }
        let mut body = Vec::new();
        plugin.save(&mut body);
        let values = P::PARAMS.iter().enumerate().map(|(i, p)| (p.id, s.params.at(i)));
        Some(state::write(P::STATE_VERSION, values, &body))
    }) else {
        return false;
    };
    // SAFETY: the host's stream.
    unsafe { write_all(stream, &bytes) }
}

unsafe extern "C" fn state_load<P: Plugin>(p: *const clap_plugin, stream: *const clap_istream) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    // SAFETY: the host's stream.
    let bytes = s.guarded(None, || unsafe { read_all(stream) });
    let Some(bytes) = bytes else { return false };
    let read = |plugin: &mut P| match state::read(&bytes) {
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
    replace(s, read).is_ok()
}

/// Loads a whole sound with `load`, from every parameter at its default; on Err the parameters are as they were. On Ok
/// the host is told to read the values again: a host that keeps its own copy (clap-wrapper's VST3 and AU) shows and
/// saves the loaded ones, not the ones before.
fn replace<P: Plugin>(s: &Instance<P>, load: impl FnOnce(&mut P) -> Result<(), String>) -> Result<(), String> {
    let loaded = s.guarded(Err("the plugin failed".into()), || {
        let mut g = s.lock();
        let plugin = g.plugin.as_mut().ok_or("not initialized")?;
        let before: Vec<f64> = (0..P::PARAMS.len()).map(|i| s.params.at(i)).collect();
        s.params.reset();
        load(plugin).inspect_err(|_| {
            for (p, v) in P::PARAMS.iter().zip(before) {
                s.params.set_exact(p.id, v);
            }
        })
    });
    if loaded.is_ok() {
        // Outside the lock: the host may ask for the values at once. State and preset loads are on the main thread.
        s.host.rescan_params(CLAP_PARAM_RESCAN_VALUES);
    }
    loaded
}

unsafe extern "C" fn preset_load<P: Plugin>(p: *const clap_plugin, kind: u32, location: *const c_char, key: *const c_char) -> bool {
    // SAFETY: as init; the host's NUL-terminated strings.
    let (s, at, k) = unsafe { (Instance::<P>::of(p), PresetLocation::read(kind, location), text(key)) };
    let loaded = match at {
        Some(at) if key.is_null() || k.is_some() => replace(s, |plugin| plugin.load_preset(at, k, &s.params)),
        _ => Err("invalid preset location".into()),
    };
    let host = s.host.extension::<clap_host_preset_load>(CLAP_EXT_PRESET_LOAD.to_bytes_with_nul());
    match (&loaded, host.and_then(|h| h.loaded), host.and_then(|h| h.on_error)) {
        // SAFETY: the host's table, on the main thread, and the strings it gave.
        (Ok(()), Some(f), _) => unsafe { f(s.host.as_ptr(), kind, location, key) },
        (Err(e), _, Some(f)) => {
            let e = std::ffi::CString::new(e.replace('\0', " ")).unwrap_or_default();
            // SAFETY: as above, and our own string.
            unsafe { f(s.host.as_ptr(), kind, location, key, 0, e.as_ptr()) }
        }
        _ => {}
    }
    loaded.is_ok()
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

unsafe extern "C" fn ui_param_hint<P: Plugin>(plugin: *const clap_plugin, id: clap_id, hint: *mut sys::oscairn_param_hint) -> bool {
    let Some(p) = P::PARAMS.iter().find(|p| p.id == id && p.hint != crate::Hint::NONE) else { return false };
    if hint.is_null() || plugin.is_null() {
        return false;
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(plugin) };
    // One the plugin hides now has no place in the editor; asked with the parameters' info, as param_hidden is.
    if P::DYNAMIC_PARAM_INFO && s.guarded(false, || s.lock().plugin.as_ref().is_some_and(|plugin| plugin.param_hidden(id) == Some(true))) {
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

unsafe extern "C" fn ui_algorithm<P: Plugin>(_: *const clap_plugin, id: clap_id, value: u32, out: *mut sys::oscairn_fm_algorithm) -> bool {
    // SAFETY: the host's out structure, when given.
    unsafe { put(out, catch_unwind(|| P::algorithm(id, value)).ok().flatten()) }
}

unsafe extern "C" fn ui_seconds<P: Plugin>(_: *const clap_plugin, id: clap_id, value: f64, out: *mut f64) -> bool {
    // SAFETY: as ui_algorithm.
    unsafe { put(out, catch_unwind(|| P::seconds(id, value)).ok().flatten().filter(|s| s.is_finite())) }
}

unsafe extern "C" fn ui_tab_count<P: Plugin>(_: *const clap_plugin) -> u32 {
    P::TABS.len() as u32
}

unsafe extern "C" fn ui_tab<P: Plugin>(_: *const clap_plugin, index: u32, out: *mut sys::oscairn_ui_tab) -> bool {
    let tab = P::TABS.get(index as usize).map(|t| {
        let mut raw = sys::oscairn_ui_tab { id: t.id, parent: t.parent, name: [0; 64] };
        copy(t.name, &mut raw.name);
        raw
    });
    // SAFETY: as ui_algorithm.
    unsafe { put(out, tab) }
}

unsafe extern "C" fn ui_param_tab<P: Plugin>(_: *const clap_plugin, id: clap_id, out: *mut u32) -> bool {
    // SAFETY: as ui_algorithm.
    unsafe { put(out, P::PARAMS.iter().find(|p| p.id == id && p.tab != 0).map(|p| p.tab)) }
}

unsafe extern "C" fn ui_value_icon<P: Plugin>(_: *const clap_plugin, id: clap_id, value: f64, out: *mut u32) -> bool {
    let icon = P::PARAMS.iter().find(|p| p.id == id && value >= p.min).and_then(|p| p.icons.get((value - p.min).round() as usize));
    // SAFETY: as ui_algorithm.
    unsafe { put(out, icon.copied().filter(|&i| i != 0)) }
}

/// Fills the host's out value; false for None or a null `out`.
///
/// # Safety
/// `out` is null or the host's to write.
unsafe fn put<T>(out: *mut T, value: Option<T>) -> bool {
    match value {
        Some(value) if !out.is_null() => {
            // SAFETY: the caller's.
            unsafe { out.write(value) };
            true
        }
        _ => false,
    }
}

unsafe extern "C" fn item_choice_set<P: Plugin>(
    p: *const clap_plugin,
    picker: *const c_char,
    type_: *const c_char,
    item: *const sys::oscairn_item,
    message: *mut c_char,
    capacity: u32,
) -> bool {
    // SAFETY: as init; the host's NUL-terminated strings and its item, for this call.
    let (s, picker, type_, item) = unsafe { (Instance::<P>::of(p), text(picker), text(type_), item.as_ref()) };
    let set = s.guarded(Err("the plugin failed".into()), || {
        let (Some(picker), Some(type_)) = (picker, type_) else { return Err("invalid picker or type".into()) };
        let main = s.main_object().ok_or("no item pickers")?;
        main.set_item(picker, type_, item.map(Item::from_raw).as_ref(), &s.params)
    });
    match &set {
        Ok(()) => s.host.mark_dirty(),
        // SAFETY: the host's buffer of `capacity` chars.
        Err(e) => unsafe { tell(e, message, capacity) },
    }
    set.is_ok()
}

unsafe extern "C" fn item_choice_get<P: Plugin>(p: *const clap_plugin, picker: *const c_char, id: *mut c_char, sha256: *mut c_char) -> bool {
    // SAFETY: as init; the host's NUL-terminated string.
    let (s, picker) = unsafe { (Instance::<P>::of(p), text(picker)) };
    let Some((item, hash)) = s.guarded(None, || s.main_object()?.item(picker?)) else { return false };
    if id.is_null() || sha256.is_null() {
        return false;
    }
    // SAFETY: the host's two buffers of 65 chars (assets.h).
    let (id, sha256) = unsafe { (std::slice::from_raw_parts_mut(id, 65), std::slice::from_raw_parts_mut(sha256, 65)) };
    copy(&item, id) && copy(&hash, sha256)
}

unsafe extern "C" fn feed_count<P: Plugin>(_: *const clap_plugin) -> u32 {
    (P::FEEDS.len() as u32).min(sys::OSCAIRN_WIDGET_DATA_MAX_FEEDS)
}

unsafe extern "C" fn feed_info<P: Plugin>(_: *const clap_plugin, index: u32, out: *mut sys::oscairn_feed_info) -> bool {
    let feeds = &P::FEEDS[..P::FEEDS.len().min(sys::OSCAIRN_WIDGET_DATA_MAX_FEEDS as usize)];
    let info = feeds.get(index as usize).and_then(|f| {
        let follows =
            if f.follows_state { sys::oscairn_feed_follows::OSCAIRN_FEED_FOLLOWS_STATE } else { sys::oscairn_feed_follows::OSCAIRN_FEED_FOLLOWS_PARAMETERS };
        let mut raw = sys::oscairn_feed_info { id: f.id, name: [0; 64], max_length: f.max_length, follows };
        copy(f.name, &mut raw.name).then_some(raw) // a name cut short would name another feed
    });
    // SAFETY: the host's out structure, when given.
    unsafe { put(out, info) }
}

unsafe extern "C" fn feed_read<P: Plugin>(p: *const clap_plugin, id: u32, out: *mut f32, capacity: u32) -> u32 {
    let Some(feed) = P::FEEDS.iter().take(sys::OSCAIRN_WIDGET_DATA_MAX_FEEDS as usize).find(|f| f.id == id) else { return 0 };
    if out.is_null() || p.is_null() {
        return 0;
    }
    let n = capacity.min(feed.max_length).min(sys::OSCAIRN_WIDGET_DATA_MAX_LENGTH) as usize;
    if n == 0 {
        return 0;
    }
    // SAFETY: as init; the host's out buffer holds at least `n` floats (possibly uninitialized in C),
    // so zero-initialize before forming `&mut [f32]`.
    let (s, out) = unsafe {
        out.write_bytes(0, n);
        (Instance::<P>::of(p), std::slice::from_raw_parts_mut(out, n))
    };
    s.guarded(0, || s.main_object().map_or(0, |m| m.feed_read(id, out).min(n))) as u32
}

// Told on the main thread while inactive, or on the audio thread between blocks.
unsafe extern "C" fn ports_while_processing(_: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn ports_set_active<P: Plugin>(p: *const clap_plugin, input: bool, index: u32, active: bool, _sample_size: u32) -> bool {
    let ports = if input { P::AUDIO_INPUTS } else { P::AUDIO_OUTPUTS };
    if index as usize >= ports.len().min(64) {
        return false;
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    for mask in std::iter::once(&s.active[usize::from(!input)]).chain((!input).then_some(&s.routed)) {
        if active {
            mask.fetch_or(1 << index, Relaxed);
        } else {
            mask.fetch_and(!(1 << index), Relaxed);
        }
    }
    true
}

unsafe extern "C" fn lanes_count<P: Plugin>(_: *const clap_plugin) -> u32 {
    P::LANES.len() as u32
}

unsafe extern "C" fn lanes_get<P: Plugin>(_: *const clap_plugin, index: u32, out: *mut sys::oscairn_param_target_lane_info) -> bool {
    let info = P::LANES.get(index as usize).map(|l| {
        let mut raw = sys::oscairn_param_target_lane_info { lane: l.lane, name: [0; 256] };
        copy(l.name, &mut raw.name);
        raw
    });
    // SAFETY: the host's out structure, when given.
    unsafe { put(out, info) }
}

const fn any_to_plugin(channels: &[crate::UiChannel]) -> bool {
    let mut i = 0;
    while i < channels.len() {
        if channels[i].to_plugin {
            return true;
        }
        i += 1;
    }
    false
}
unsafe extern "C" fn ui_channel_count<P: Plugin>(_: *const clap_plugin) -> u32 {
    P::UI_CHANNELS.len() as u32
}
unsafe extern "C" fn ui_channel_get<P: Plugin>(_: *const clap_plugin, index: u32, out: *mut sys::oscairn_ui_channel_info) -> bool {
    use sys::{oscairn_ui_channel_direction::*, oscairn_ui_channel_kind::*, oscairn_ui_channel_type::*};
    let info = P::UI_CHANNELS.get(index as usize).and_then(|c| {
        let mut raw = sys::oscairn_ui_channel_info {
            id: c.id,
            name: [0; 64],
            direction: if c.to_plugin { OSCAIRN_UI_CHANNEL_TO_PLUGIN } else { OSCAIRN_UI_CHANNEL_TO_UI },
            kind: if c.queue || c.to_plugin { OSCAIRN_UI_CHANNEL_QUEUE } else { OSCAIRN_UI_CHANNEL_LATEST },
            type_: if c.floats { OSCAIRN_UI_CHANNEL_FLOATS } else { OSCAIRN_UI_CHANNEL_BYTES },
            max_size: c.max_size,
            max_rate: c.max_rate,
        };
        copy(c.name, &mut raw.name).then_some(raw)
    });
    // SAFETY: the host's out structure, when given.
    unsafe { put(out, info) }
}
unsafe extern "C" fn ui_channel_receive<P: Plugin>(p: *const clap_plugin, id: u32, data: *const c_void, size: u32) {
    if p.is_null() || (data.is_null() && size != 0) || size > sys::OSCAIRN_UI_CHANNEL_MAX_SIZE {
        return;
    }
    // SAFETY: as init; the host's message, readable for size, for this call.
    let (s, data) = unsafe { (Instance::<P>::of(p), if size == 0 { &[][..] } else { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) }) };
    s.guarded((), || {
        if let Some(main) = s.main_object() {
            main.ui_receive(id, data);
        }
    });
}

/// The clap.gui editor and what the host made of it.
struct Shown {
    editor: Box<dyn Editor>,
    floating: bool,
    attached: bool,
}

/// An optional C string of the host's, read for this call.
///
/// # Safety
/// `s` is null or NUL-terminated.
unsafe fn c_str<'a>(s: *const c_char) -> Option<&'a CStr> {
    // SAFETY: the caller's.
    (!s.is_null()).then(|| unsafe { CStr::from_ptr(s) })
}

/// Runs `f` on the editor, or answers `fallback`: before a create, after a destroy, for a call made while another is
/// running (a host answering a request from inside one), or when `f` panics, which also drops the editor.
///
/// # Safety
/// `p` is null or the host's plugin, as init.
unsafe fn shown<P: Plugin, R>(p: *const clap_plugin, fallback: R, f: impl FnOnce(&mut Shown) -> R) -> R {
    if p.is_null() {
        return fallback;
    }
    // SAFETY: the caller's.
    let s = unsafe { Instance::<P>::of(p) };
    let Ok(mut slot) = s.gui.try_lock() else { return fallback };
    let Some(gui) = slot.as_mut() else { return fallback };
    catch_unwind(AssertUnwindSafe(|| f(gui))).unwrap_or_else(|_| {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(slot.take())));
        if s.edits.end_gestures() {
            s.host.request_flush();
        }
        fallback
    })
}

unsafe extern "C" fn gui_is_api_supported<P: Plugin>(_: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    // SAFETY: the host's name, when given.
    crate::gui::supported(P::GUI, unsafe { c_str(api) }.filter(|a| !a.is_empty()), floating)
}
unsafe extern "C" fn gui_get_preferred_api<P: Plugin>(_: *const clap_plugin, api: *mut *const c_char, floating: *mut bool) -> bool {
    match crate::gui::preferred(P::GUI) {
        Some((name, f)) if !api.is_null() && !floating.is_null() => {
            // SAFETY: the host's two values to fill.
            unsafe {
                api.write(name.as_ptr());
                floating.write(f);
            }
            true
        }
        _ => false,
    }
}
unsafe extern "C" fn gui_create<P: Plugin>(p: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    // SAFETY: the host's name, when given.
    if p.is_null() || !unsafe { gui_is_api_supported::<P>(p, api, floating) } {
        return false;
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let Ok(mut slot) = s.gui.try_lock() else { return false };
    if slot.is_some() {
        return false; // one editor at a time: a second create without a destroy is refused
    }
    let main = s.beside.get().and_then(|b| b.main.clone());
    let controls = crate::gui::Controls { params: s.params.clone(), edits: s.edits.clone(), perf: s.perf.clone(), host: s.host, main: main.clone(), text: text_of::<P> };
    let editor = main.and_then(|m| catch_unwind(AssertUnwindSafe(|| m.editor(floating, controls))).ok().flatten());
    *slot = editor.map(|editor| Shown { editor, floating, attached: false });
    slot.is_some()
}
unsafe extern "C" fn gui_destroy<P: Plugin>(p: *const clap_plugin) {
    if p.is_null() {
        return;
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let editor = s.gui.try_lock().ok().and_then(|mut slot| slot.take());
    let _ = catch_unwind(AssertUnwindSafe(|| drop(editor))); // its windows and processes close here
    if s.edits.end_gestures() {
        s.host.request_flush();
    }
}
unsafe extern "C" fn gui_set_scale<P: Plugin>(p: *const clap_plugin, scale: f64) -> bool {
    let fine = scale.is_finite() && (0.25..=8.0).contains(&scale);
    // SAFETY: as shown.
    fine && unsafe { shown::<P, _>(p, false, |g| g.editor.set_scale(scale)) }
}
/// The editor's size, kept within 1 to MAX_SIDE.
fn size_of(g: &Shown) -> (u32, u32) {
    let (w, h) = g.editor.size();
    (w.clamp(1, MAX_SIDE), h.clamp(1, MAX_SIDE))
}
/// The editor's resize hints, bounded; None for a fixed size or a floating window (CLAP: resizing is the embedded's).
fn hints_of(g: &Shown) -> Option<crate::gui::Hints> {
    g.editor.hints().filter(|h| !g.floating && (h.horizontal || h.vertical)).map(crate::gui::bounded)
}
unsafe extern "C" fn gui_get_size<P: Plugin>(p: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
    if width.is_null() || height.is_null() {
        return false;
    }
    // SAFETY: as shown.
    let Some((w, h)) = (unsafe { shown::<P, _>(p, None, |g| Some(size_of(g))) }) else { return false };
    // SAFETY: the host's two numbers to fill.
    unsafe {
        width.write(w);
        height.write(h);
    }
    true
}
unsafe extern "C" fn gui_can_resize<P: Plugin>(p: *const clap_plugin) -> bool {
    // SAFETY: as shown.
    unsafe { shown::<P, _>(p, false, |g| hints_of(g).is_some()) }
}
unsafe extern "C" fn gui_get_resize_hints<P: Plugin>(p: *const clap_plugin, hints: *mut clap_gui_resize_hints) -> bool {
    if hints.is_null() {
        return false;
    }
    // SAFETY: as shown.
    let Some(h) = (unsafe { shown::<P, _>(p, None, |g| hints_of(g)) }) else { return false };
    let (aw, ah) = h.aspect.unwrap_or((1, 1));
    let raw = clap_gui_resize_hints {
        can_resize_horizontally: h.horizontal,
        can_resize_vertically: h.vertical,
        preserve_aspect_ratio: h.aspect.is_some(),
        aspect_ratio_width: aw,
        aspect_ratio_height: ah,
    };
    // SAFETY: the host's struct to fill.
    unsafe { hints.write(raw) };
    true
}
unsafe extern "C" fn gui_adjust_size<P: Plugin>(p: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
    if width.is_null() || height.is_null() {
        return false;
    }
    // SAFETY: the host's two numbers, read and filled.
    let want = unsafe { (width.read(), height.read()) };
    // SAFETY: as shown.
    let Some((w, h)) = (unsafe { shown::<P, _>(p, None, |g| Some(crate::gui::fit(hints_of(g)?, size_of(g), want))) }) else { return false };
    // SAFETY: as above.
    unsafe {
        width.write(w);
        height.write(h);
    }
    true
}
unsafe extern "C" fn gui_set_size<P: Plugin>(p: *const clap_plugin, width: u32, height: u32) -> bool {
    let want = (width, height);
    // SAFETY: as shown.
    unsafe {
        shown::<P, _>(p, false, |g| match hints_of(g) {
            _ if g.floating => false,
            None => size_of(g) == want, // a fixed size: only its own
            // A size adjust_size would change is refused rather than set to something the host did not ask.
            Some(h) => crate::gui::fit(h, size_of(g), want) == want && g.editor.set_size(width, height),
        })
    }
}
unsafe extern "C" fn gui_set_parent<P: Plugin>(p: *const clap_plugin, window: *const clap_window) -> bool {
    // SAFETY: the host's window, when given, and its API's name.
    let Some(window) = (unsafe { window.as_ref() }) else { return false };
    // SAFETY: as above.
    if unsafe { c_str(window.api) } != Some(crate::gui::NATIVE) {
        return false;
    }
    // SAFETY: the union member of the API it names (NATIVE is this system's).
    let parent = unsafe {
        if cfg!(target_os = "macos") {
            NonNull::new(window.specific.cocoa).map(Parent::Cocoa)
        } else if cfg!(target_os = "windows") {
            NonNull::new(window.specific.win32).map(Parent::Win32)
        } else {
            #[allow(clippy::useless_conversion)] // c_ulong is 32 bits on Windows and 32-bit systems
            NonZeroU64::new(u64::from(window.specific.x11)).map(Parent::X11)
        }
    };
    let Some(parent) = parent else { return false };
    // SAFETY: as shown.
    let attached = unsafe {
        shown::<P, _>(p, None, |g| {
            if g.floating || g.attached {
                return Some(Err("not an embedded editor waiting for its window".to_string()));
            }
            let r = g.editor.attach(parent);
            g.attached = r.is_ok();
            Some(r)
        })
    };
    match attached {
        Some(Ok(())) => true,
        Some(Err(why)) => {
            // SAFETY: as init (shown answered, so p is live).
            unsafe { Instance::<P>::of(p) }.host.log(clap_sys::ext::log::CLAP_LOG_WARNING, &format!("clap.gui set_parent: {why}"));
            false
        }
        None => false,
    }
}
/// Not offered: a floating editor stays a window of its own.
unsafe extern "C" fn gui_set_transient(_: *const clap_plugin, _: *const clap_window) -> bool {
    false
}
unsafe extern "C" fn gui_suggest_title<P: Plugin>(p: *const clap_plugin, title: *const c_char) {
    // SAFETY: the host's name, when given.
    let Some(title) = (unsafe { c_str(title) }) else { return };
    let title = String::from_utf8_lossy(title.to_bytes());
    let title: String = title.chars().take(256).collect();
    // SAFETY: as shown.
    unsafe {
        shown::<P, _>(p, (), |g| {
            if g.floating {
                g.editor.set_title(&title)
            }
        })
    }
}
unsafe extern "C" fn gui_show<P: Plugin>(p: *const clap_plugin) -> bool {
    // SAFETY: as shown.
    unsafe { shown::<P, _>(p, false, |g| (g.floating || g.attached) && g.editor.show(true)) }
}
unsafe extern "C" fn gui_hide<P: Plugin>(p: *const clap_plugin) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: as shown.
    let hid = unsafe { shown::<P, _>(p, false, |g| g.editor.show(false)) };
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    if s.edits.end_gestures() {
        s.host.request_flush();
    }
    hid
}

unsafe extern "C" fn sounds_capacity<P: Plugin>(p: *const clap_plugin) -> u32 {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(0, || s.sounds().map_or(0, |x| x.capacity() as u32))
}

unsafe extern "C" fn sounds_get<P: Plugin>(p: *const clap_plugin, slot: u32, out: *mut sys::oscairn_sound_context_info) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let info = s.guarded(None, || s.sounds()?.info(slot as usize)).map(|i| {
        let mut raw = sys::oscairn_sound_context_info { id: i.id, name: [0; 64], selected_channels: i.selected, active_voices: i.voices, idle: i.idle };
        copy(&i.name, &mut raw.name);
        raw
    });
    // SAFETY: the host's out structure, when given.
    unsafe { put(out, info) }
}

/// Runs a preparation, giving the host its reason when it is refused.
///
/// # Safety
/// `message` is null or points at `capacity` chars.
unsafe fn prepared<P: Plugin, R>(s: &Instance<P>, message: *mut c_char, capacity: u32, f: impl FnOnce(&dyn SoundContexts) -> Result<R, String>) -> Option<R> {
    let result = s.guarded(Err("the plugin failed".into()), || f(s.sounds().ok_or("no sound contexts")?));
    // SAFETY: the caller's.
    result.map_err(|e| unsafe { tell(&e, message, capacity) }).ok()
}

unsafe extern "C" fn sounds_prepare<P: Plugin>(
    p: *const clap_plugin,
    name: *const c_char,
    values: *const sys::oscairn_sound_parameter,
    count: u32,
    patch: *const c_char,
    base: *const sys::oscairn_asset_ref,
    message: *mut c_char,
    capacity: u32,
) -> u32 {
    // SAFETY: as init; the host's strings, its `count` values, its base and its message buffer, for this call.
    unsafe {
        let base = base.as_ref().map(|b| Asset { library: crate::text(&b.library), path: crate::text(&b.path), ..Asset::default() });
        let id = prepared(Instance::<P>::of(p), message, capacity, |x| {
            let name = text(name).ok_or("invalid sound name")?;
            let body = text(patch);
            if body.is_none() && !patch.is_null() {
                return Err("the patch is not UTF-8".into());
            }
            x.prepare(name, slice(values, count), body, base.as_ref())
        });
        id.unwrap_or(CLAP_INVALID_ID)
    }
}

unsafe extern "C" fn sounds_prepare_preset<P: Plugin>(
    p: *const clap_plugin,
    name: *const c_char,
    kind: u32,
    location: *const c_char,
    key: *const c_char,
    message: *mut c_char,
    capacity: u32,
) -> u32 {
    // SAFETY: as sounds_prepare.
    unsafe {
        let id = prepared(Instance::<P>::of(p), message, capacity, |x| {
            let name = text(name).ok_or("invalid sound name")?;
            let k = text(key);
            let at = PresetLocation::read(kind, location).filter(|_| key.is_null() || k.is_some()).ok_or("invalid preset location")?;
            x.prepare_preset(name, at, k)
        });
        id.unwrap_or(CLAP_INVALID_ID)
    }
}

unsafe extern "C" fn sounds_select<P: Plugin>(p: *const clap_plugin, id: u32, channel: i16) -> bool {
    let channel = match channel {
        -1 => None,
        0..=15 => Some(channel as u8),
        _ => return false,
    };
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(false, || s.sounds().is_some_and(|x| x.select(id, channel)))
}

unsafe extern "C" fn sounds_discard<P: Plugin>(p: *const clap_plugin, id: u32) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(false, || s.sounds().is_some_and(|x| x.discard(id)))
}

unsafe extern "C" fn snapshots_prepare<P: Plugin>(
    p: *const clap_plugin,
    snapshot: *const clap_istream,
    selected: *mut u32,
    message: *mut c_char,
    capacity: u32,
) -> bool {
    // SAFETY: as init; the host's stream and message buffer.
    let ids = unsafe {
        prepared(Instance::<P>::of(p), message, capacity, |x| {
            let bytes = read_all(snapshot).filter(|_| !selected.is_null()).ok_or("the snapshot could not be read")?;
            x.prepare_snapshot(&bytes)
        })
    };
    // SAFETY: the host's array of 16 ids (sound-contexts.h), checked non-null above.
    unsafe { put(selected.cast::<[u32; 16]>(), ids) }
}

/// The four channels for the next process call alone, or none.
unsafe extern "C" fn ring_out_set<P: Plugin>(p: *const clap_plugin, buffer: *const clap_audio_buffer) {
    // SAFETY: the host's buffer, its channels living until the next process call returns.
    let channels = unsafe { buffer.as_ref() }.filter(|b| (0..4).all(|c| unsafe { channel(b, c) }.is_some())).map_or(null_mut(), |b| b.data32);
    // SAFETY: as init.
    unsafe { Instance::<P>::of(p) }.ring_out.store(channels.cast(), Release);
}

unsafe extern "C" fn snapshots_context_bus_count<P: Plugin>(_p: *const clap_plugin) -> u32 {
    P::CONTEXT_BUSES.min(64)
}

/// The stereo context output buffers for the next process call alone, or none.
unsafe extern "C" fn snapshots_context_outputs<P: Plugin>(p: *const clap_plugin, buffers: *const clap_audio_buffer, count: u32) {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let n = if buffers.is_null() { 0 } else { count.min(P::CONTEXT_BUSES.min(64)) };
    s.context_outputs_count.store(n, Relaxed);
    s.context_outputs.store(if n == 0 { null_mut() } else { buffers.cast_mut() }, Release);
}

unsafe extern "C" fn snapshots_choke<P: Plugin>(p: *const clap_plugin) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(false, || s.sounds().is_some_and(|x| x.choke_retiring()))
}

unsafe extern "C" fn snapshots_save_sound<P: Plugin>(p: *const clap_plugin, id: u32, stream: *const clap_ostream) -> bool {
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let mut bytes = Vec::new();
    // SAFETY: the host's stream.
    s.guarded(false, || s.lock().plugin.as_ref().is_some_and(|p| p.save_sound(id, &mut bytes))) && unsafe { write_all(stream, &bytes) }
}

unsafe extern "C" fn snapshots_values<P: Plugin>(p: *const clap_plugin, id: u32, out: *mut sys::oscairn_sound_parameter, capacity: u32) -> u32 {
    if out.is_null() || capacity == 0 {
        return 0;
    }
    // SAFETY: as init; the host's array of `capacity` values, ours to write during this call.
    let (s, out) = unsafe { (Instance::<P>::of(p), std::slice::from_raw_parts_mut(out, capacity as usize)) };
    s.guarded(0, || s.sounds().map_or(0, |x| x.sound_values(id, out)) as u32)
}

unsafe extern "C" fn latency_get<P: Plugin>(p: *const clap_plugin) -> u32 {
    if p.is_null() {
        return 0;
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(0, || s.lock().plugin.as_ref().map_or(0, Plugin::latency))
}

unsafe extern "C" fn tail_get<P: Plugin>(p: *const clap_plugin) -> u32 {
    if p.is_null() {
        return 0;
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    // May be called on the audio thread (CLAP), so never spin on `busy`.
    s.guarded(0, || s.try_lock().and_then(|g| g.plugin.as_ref().map(Plugin::tail)).unwrap_or(0))
}

unsafe extern "C" fn render_has_hard_realtime_requirement<P: Plugin>(p: *const clap_plugin) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(false, || s.lock().plugin.as_ref().is_some_and(Plugin::has_hard_realtime_requirement))
}

unsafe extern "C" fn render_set<P: Plugin>(p: *const clap_plugin, mode: clap_plugin_render_mode) -> bool {
    if p.is_null() {
        return false;
    }
    let mode = match mode {
        CLAP_RENDER_REALTIME => RenderMode::Realtime,
        CLAP_RENDER_OFFLINE => RenderMode::Offline,
        _ => return false,
    };
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    s.guarded(false, || s.lock().plugin.as_mut().is_some_and(|g| g.set_render_mode(mode)))
}

unsafe extern "C" fn effect_contexts_create<P: Plugin>(p: *const clap_plugin, host: *const clap_host) -> *const clap_plugin {
    if p.is_null() || host.is_null() {
        return null();
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let Some(child) = s.guarded(None, || s.lock().plugin.as_ref()?.create_effect_context(Host(host))) else {
        return null();
    };
    // SAFETY: the host's live table, and the parent's 'static descriptor.
    unsafe { create_with::<P>(host, (*p).desc, Some(child)) }
}

unsafe extern "C" fn effect_contexts_resources<P: Plugin>(p: *const clap_plugin, out: *mut sys::oscairn_effect_resources) -> bool {
    if p.is_null() || out.is_null() {
        return false;
    }
    // SAFETY: as init.
    let s = unsafe { Instance::<P>::of(p) };
    let Some(r) = s.guarded(None, || s.lock().plugin.as_ref()?.effect_resources()) else {
        return false;
    };
    // SAFETY: the host's out structure, checked non-null above.
    unsafe { *out = r };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Param;

    #[test]
    fn prefill_skips_a_zero_frame_block() {
        let _guard = PREFILL_TEST_LOCK.lock().expect("prefill test lock");
        let mut sample = 1.0f32;
        let mut channels = [&mut sample as *mut f32];
        let input = clap_audio_buffer { data32: channels.as_mut_ptr(), data64: null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
        let inputs = std::slice::from_ref(&input);
        PREFILL_SCAN_CALLS.store(0, Relaxed);
        // SAFETY: `sample` is live for the requested frames; there are no output buffers.
        assert!(unsafe { prefill(inputs, &[], 0) });
        assert_eq!(PREFILL_SCAN_CALLS.load(Relaxed), 0, "an empty block must not scan");
        // SAFETY: `sample` is live for one frame; there are no output buffers.
        assert!(!unsafe { prefill(inputs, &[], 1) });
        assert_eq!(PREFILL_SCAN_CALLS.load(Relaxed), 1, "a real sample is scanned");
    }
    #[test]
    fn prefill_scans_128_frame_silence_in_chunks() {
        let _guard = PREFILL_TEST_LOCK.lock().expect("prefill test lock");
        let mut samples = [0.0f32; 128];
        let mut channels = [samples.as_mut_ptr()];
        let input = clap_audio_buffer { data32: channels.as_mut_ptr(), data64: null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
        let inputs = std::slice::from_ref(&input);
        PREFILL_SCAN_CALLS.store(0, Relaxed);
        // SAFETY: `samples` is live for 128 frames; there are no output buffers.
        assert!(unsafe { prefill(inputs, &[], 128) });
        assert_eq!(PREFILL_SCAN_CALLS.load(Relaxed), 32, "a silent 128-frame block must use 32 chunk work units");
    }
    #[test]
    fn prefill_preserves_bits_and_counts_partial_chunks() {
        let _guard = PREFILL_TEST_LOCK.lock().expect("prefill test lock");
        let mut input = [0.0f32, -0.0, f32::NAN, f32::INFINITY, 1.0];
        let mut output = [1.0f32; 5];
        let mut in_channels = [input.as_mut_ptr()];
        let mut out_channels = [output.as_mut_ptr()];
        let input_buffer = clap_audio_buffer { data32: in_channels.as_mut_ptr(), data64: null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
        let output_buffer = clap_audio_buffer { data32: out_channels.as_mut_ptr(), data64: null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
        let inputs = std::slice::from_ref(&input_buffer);
        let outputs = std::slice::from_ref(&output_buffer);
        // SAFETY: both arrays are live for five frames and have one channel each.
        let run = || unsafe { prefill(inputs, outputs, 5) };
        let expected = input.map(f32::to_bits);
        PREFILL_SCAN_CALLS.store(0, Relaxed);
        assert!(!run());
        assert_eq!(PREFILL_SCAN_CALLS.load(Relaxed), 2, "five frames need two work units");
        assert_eq!(output.map(f32::to_bits), expected);

        input.fill(0.0);
        input[0] = -0.0;
        let expected = input.map(f32::to_bits);
        output.fill(1.0);
        PREFILL_SCAN_CALLS.store(0, Relaxed);
        assert!(run());
        assert_eq!(PREFILL_SCAN_CALLS.load(Relaxed), 2);
        assert_eq!(output.map(f32::to_bits), expected);

        input.fill(0.0);
        output.fill(1.0);
        PREFILL_SCAN_CALLS.store(0, Relaxed);
        assert!(run());
        assert_eq!(PREFILL_SCAN_CALLS.load(Relaxed), 2);
        assert!(output.iter().all(|x| x.to_bits() == 0));
    }

    #[test]
    fn default_accepts_rate_rejects_non_finite_and_non_positive() {
        use crate::{Descriptor, Plugin};
        struct Bare;
        impl Plugin for Bare {
            const DESCRIPTOR: Descriptor = Descriptor { id: c"test", name: c"T", ..Descriptor::DEFAULT };
            fn new(_: Host) -> Self { Bare }
            fn render(&mut self, _: &mut Block) {}
        }
        assert!(Bare::accepts_rate(48000.0));
        assert!(Bare::accepts_rate(44100.0));
        assert!(Bare::accepts_rate(1.0));
        assert!(!Bare::accepts_rate(f64::NAN));
        assert!(!Bare::accepts_rate(f64::INFINITY));
        assert!(!Bare::accepts_rate(f64::NEG_INFINITY));
        assert!(!Bare::accepts_rate(0.0));
        assert!(!Bare::accepts_rate(-48000.0));
        assert!(!Bare::accepts_rate(-0.0));
        assert!(Bare::accepts_rate(768_000.0));
        assert!(!Bare::accepts_rate(0.5));
        assert!(!Bare::accepts_rate(768_001.0));
        assert!(!Bare::accepts_rate(1e300));
    }

    fn note_header(type_: u16) -> clap_event_note {
        clap_event_note {
            header: clap_event_header {
                size: std::mem::size_of::<clap_event_note>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_,
                flags: 0,
            },
            note_id: -1,
            port_index: 0,
            channel: 0,
            key: 60,
            velocity: 0.0,
        }
    }

    fn expression_header(value: f64) -> clap_event_note_expression {
        clap_event_note_expression {
            header: clap_event_header {
                size: std::mem::size_of::<clap_event_note_expression>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_NOTE_EXPRESSION,
                flags: 0,
            },
            expression_id: CLAP_NOTE_EXPRESSION_VOLUME,
            note_id: -1,
            port_index: 0,
            channel: 0,
            key: 60,
            value,
        }
    }

    #[test]
    fn non_finite_note_on_velocity_is_dropped() {
        let params = Params::new(&[]);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut e = note_header(CLAP_EVENT_NOTE_ON);
            e.velocity = bad;
            // SAFETY: the header is a stack-local event of the right size and type.
            let result = unsafe { decode(&e.header, &params, false) };
            assert!(result.is_none(), "NoteOn with {bad} velocity must be dropped");
        }
        let mut e = note_header(CLAP_EVENT_NOTE_ON);
        e.velocity = 0.8;
        // SAFETY: as above.
        let result = unsafe { decode(&e.header, &params, false) };
        assert!(matches!(result, Some(Event::NoteOn { velocity, .. }) if velocity == 0.8));
    }

    #[test]
    fn non_finite_note_off_velocity_is_clamped_to_zero() {
        let params = Params::new(&[]);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut e = note_header(CLAP_EVENT_NOTE_OFF);
            e.velocity = bad;
            // SAFETY: the header is a stack-local event of the right size and type.
            let result = unsafe { decode(&e.header, &params, false) };
            assert!(matches!(result, Some(Event::NoteOff { velocity, .. }) if velocity == 0.0),
                "NoteOff with {bad} velocity must pass through with velocity 0.0");
        }
    }

    #[test]
    fn non_finite_note_expression_is_dropped() {
        let params = Params::new(&[]);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let e = expression_header(bad);
            // SAFETY: the header is a stack-local event of the right size and type.
            let result = unsafe { decode(&e.header, &params, false) };
            assert!(result.is_none(), "Expression with {bad} must be dropped");
        }
        let e = expression_header(1.0);
        // SAFETY: as above.
        let result = unsafe { decode(&e.header, &params, false) };
        assert!(matches!(result, Some(Event::Expression { value, .. }) if value == 1.0));
    }

    #[test]
    fn note_velocity_is_clamped_to_the_unit_range() {
        let params = Params::new(&[]);
        for (type_, given, want) in
            [(CLAP_EVENT_NOTE_ON, 2.0, 1.0), (CLAP_EVENT_NOTE_ON, -0.5, 0.0), (CLAP_EVENT_NOTE_OFF, 7.0, 1.0), (CLAP_EVENT_NOTE_OFF, -1.0, 0.0)]
        {
            let mut e = note_header(type_);
            e.velocity = given;
            // SAFETY: a stack-local event of the right size and type.
            let velocity = match unsafe { decode(&e.header, &params, false) } {
                Some(Event::NoteOn { velocity, .. } | Event::NoteOff { velocity, .. }) => velocity,
                other => panic!("{other:?}"),
            };
            assert_eq!(velocity, want, "velocity {given}");
        }
    }

    #[test]
    fn non_finite_param_values_and_modulations_are_dropped() {
        static TABLE: [Param; 1] = [Param::new(3, "P", 0.0, 1.0, 0.25)];
        let params = Params::new(&TABLE);
        let header = |type_, size| clap_event_header { size: size as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 };
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for key in [-1, 60] {
                let e = clap_event_param_value {
                    header: header(CLAP_EVENT_PARAM_VALUE, std::mem::size_of::<clap_event_param_value>()),
                    param_id: 3,
                    cookie: null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key,
                    value: bad,
                };
                // SAFETY: a stack-local event of the right size and type.
                assert!(unsafe { decode(&e.header, &params, false) }.is_none(), "value {bad} for key {key}");
                let m = clap_event_param_mod {
                    header: header(CLAP_EVENT_PARAM_MOD, std::mem::size_of::<clap_event_param_mod>()),
                    param_id: 3,
                    cookie: null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key,
                    amount: bad,
                };
                // SAFETY: as above.
                assert!(unsafe { decode(&m.header, &params, false) }.is_none(), "modulation {bad} for key {key}");
            }
        }
        assert_eq!(params.get(3), 0.25, "the stored value is untouched");
    }

    #[test]
    fn an_unaligned_event_is_read() {
        let mut e = note_header(CLAP_EVENT_NOTE_ON);
        e.velocity = 0.5;
        let size = std::mem::size_of::<clap_event_note>();
        let mut buffer = vec![0u8; size + 16];
        // Aligned for the header (u32), not for the event's f64 velocity.
        let at = (1..16).map(|i| (i, buffer.as_ptr() as usize + i)).find(|(_, a)| a.is_multiple_of(4) && !a.is_multiple_of(8)).unwrap().0;
        // SAFETY: the buffer holds size bytes from at.
        unsafe { std::ptr::copy_nonoverlapping(std::ptr::from_ref(&e).cast::<u8>(), buffer.as_mut_ptr().add(at), size) };
        // SAFETY: the copied event, its header aligned for itself.
        let header = unsafe { &*buffer.as_ptr().add(at).cast::<clap_event_header>() };
        // SAFETY: as above.
        let result = unsafe { decode(header, &Params::new(&[]), false) };
        assert!(matches!(result, Some(Event::NoteOn { velocity, .. }) if velocity == 0.5));
    }

    #[test]
    fn a_state_longer_than_the_cap_is_refused() {
        /// A stream of `ctx`'s count of bytes.
        unsafe extern "C" fn bytes(s: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
            // SAFETY: the test's stream, its ctx a live Cell.
            let left = unsafe { &*(*s).ctx.cast::<std::cell::Cell<usize>>() };
            let n = left.get().min(size as usize);
            left.set(left.get() - n);
            // SAFETY: the reader's buffer of `size` bytes.
            unsafe { std::ptr::write_bytes(buffer.cast::<u8>(), 7, n) };
            n as i64
        }
        for (given, kept) in [(MAX_STATE_BYTES, true), (MAX_STATE_BYTES + 1, false)] {
            let left = std::cell::Cell::new(given);
            let stream = clap_istream { ctx: std::ptr::from_ref(&left).cast_mut().cast(), read: Some(bytes) };
            // SAFETY: a live stream.
            assert_eq!(unsafe { read_all(&stream) }.map(|b| b.len()), kept.then_some(given), "{given} bytes");
        }
    }

    #[test]
    fn static_param_info_does_not_wait_for_a_block() {
        use crate::{Descriptor, Plugin};
        use clap_sys::entry::clap_plugin_entry;
        struct Static;
        impl Plugin for Static {
            const DESCRIPTOR: Descriptor = Descriptor { id: c"test.static", name: c"S", ..Descriptor::DEFAULT };
            const PARAMS: &'static [Param] = &[Param::new(1, "P", 0.0, 1.0, 0.5).widget(1)];
            const DYNAMIC_PARAM_INFO: bool = false;
            fn new(_: Host) -> Self {
                Static
            }
            fn render(&mut self, _: &mut Block) {}
        }
        static FACTORY: Factory = Factory::new(&[Class::of::<Static>()]);
        unsafe extern "C" fn get(id: *const c_char) -> *const c_void {
            // SAFETY: the host's id.
            unsafe { FACTORY.get(id) }
        }
        static ENTRY: clap_plugin_entry =
            clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(Factory::init), deinit: Some(Factory::deinit), get_factory: Some(get) };
        let h = crate::testing::Harness::new(&ENTRY, c"test.static", 48000.0, 64).unwrap();
        let plugin = std::ptr::from_ref(h.plugin()) as usize;
        // SAFETY: the live instance; the guard is the audio thread's, held as a long block would.
        let _block = unsafe { Instance::<Static>::of(plugin as *const clap_plugin) }.try_lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let p = plugin as *const clap_plugin;
            // SAFETY: the live instance and stack-local out structures, all zeros valid.
            let (info, hint) = unsafe {
                let mut info: clap_param_info = std::mem::zeroed();
                let mut hint: sys::oscairn_param_hint = std::mem::zeroed();
                (params_info::<Static>(p, 0, &mut info) && info.default_value == 0.5, ui_param_hint::<Static>(p, 1, &mut hint))
            };
            let _ = tx.send((info, hint));
        });
        let answer = rx.recv_timeout(std::time::Duration::from_secs(5));
        if answer.is_err() {
            std::mem::forget(h); // the thread still waits on it
        }
        assert_eq!(answer, Ok((true, true)), "answered from the table while a block holds the instance");
    }

    #[test]
    fn ui_extension_refuses_draft_3_and_serves_draft_4_5_6() {
        use crate::{Descriptor, Plugin};
        struct Hinted;
        impl Plugin for Hinted {
            const DESCRIPTOR: Descriptor = Descriptor { id: c"test.hinted", name: c"H", ..Descriptor::DEFAULT };
            const PARAMS: &'static [Param] = &[Param::new(1, "P", 0.0, 1.0, 0.5).widget(1)];
            fn new(_: Host) -> Self {
                Hinted
            }
            fn render(&mut self, _: &mut Block) {}
        }
        let get = |id: &[u8]| {
            // SAFETY: each constant is NUL-terminated; get_extension ignores the plugin pointer.
            unsafe { get_extension::<Hinted>(null(), id.as_ptr().cast()) }
        };
        assert!(get(sys::OSCAIRN_EXT_UI_DRAFT_3).is_null(), "draft-3 hint struct is 12 bytes shorter and must not be served");
        let ui = get(sys::OSCAIRN_EXT_UI);
        assert!(!ui.is_null(), "draft-6 (current) is served");
        assert_eq!(get(sys::OSCAIRN_EXT_UI_DRAFT_5), ui, "draft-5 is served");
        assert_eq!(get(sys::OSCAIRN_EXT_UI_DRAFT_4), ui, "draft-4 is served");
    }
}
