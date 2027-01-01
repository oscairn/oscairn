// SPDX-License-Identifier: AGPL-3.0-or-later
//! The DAW plugin as CLAP (RFC 0047 step 2, #294): Oscairn.clap, a thin shell over one plugin-core Instance (in C++
//! hosts/plugin-clap/clap_plugin.cpp, which it replaces at RFC 0049's flip).
//!
//! Choices where CLAP leaves them open:
//!  - latency 0; tail infinite (the core cannot say how long a Performance's plugins ring on, so the host keeps calling
//!    process()).
//!  - The main thread does not wait for a load: load_state and activate (while a load runs) return at once. State save
//!    waits for the control thread, except while a load runs: it then writes the state that load came from. init waits for
//!    the engine to start; destroy for a load in progress to end.
//!  - Outputs: the main stereo port, then 16 a part can be routed to, declared up front (VST3 and AU mostly cannot change them);
//!    a host may give buffers for the first ones alone.
//!  - Notes are played as MIDI by channel, as on the device; note expressions are not used yet.
//!  - Parameters: the core's fixed list (the universal controls, then the slots learned), automatable, IDs stable. Rescanned:
//!    their values after a state load, and the names and values when the learned slots change (a learn, a switch). A value from process() or flush() is played by the core's control thread at its next tick (5 ms),
//!    not at its frame.
//!  - Offline (clap.render, which clap-wrapper sets from VST3's process mode and AU's OfflineRender): no voice is shed, and
//!    a block waits for loads, parameters and plugins (#301). A mode change cuts what sounds.
//!  - Every event of a block plays, however many come: past what a core block takes, the block is cut in more of them, and
//!    those left at its last frame, or in a block of no frames, play in frames of their own that no one hears.
//!  - reset cuts every voice and tail at once, and tells the host of no note's end.
//!  - The transport is followed (#305): the block's, and each transport event at its frame, where the block is cut in two.
//!    The loop's range and the tempo's change per sample are not passed on: the position and tempo of each block are.
//!  - The editor (gui.rs) is Oscairn's UI, on the instance's Session through its control thread. What is changed there marks
//!    the state dirty; a state save, and an activate, wait for a load begun there.
//!  - For the test hosts: OSCAIRN_CLAP_PERFORMANCE (a library ID) names the Performance picked at init, and a state loaded
//!    after that replaces it. OSCAIRN_BUNDLED_PLUGINS is the plugin folder (Config::bundled_plugins).
#![cfg(any(unix, windows))]

mod gui;

use clap_sys::{
    entry::clap_plugin_entry,
    events::*,
    ext::{audio_ports::*, gui::CLAP_EXT_GUI, latency::*, note_ports::*, params::*, render::*, state::*, tail::*},
    fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR},
    factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID},
    host::clap_host,
    id::{clap_id, CLAP_INVALID_ID},
    plugin::{clap_plugin, clap_plugin_descriptor},
    plugin_features::*,
    process::*,
    stream::{clap_istream, clap_ostream},
    version::CLAP_VERSION,
};
use oscairn_plugin_core::{Config, HostTransport, Instance, Load, MidiEvent, Parameter, MAX_EVENTS, OUTPUTS};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::iter::Peekable;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, OnceLock};

/// The most frames one core block takes: a longer host block is played in slices of it. No longer than a delayed lane's delay
/// (the engine core's LANE_DELAY), or a Performance with a follower on its own part would not open here.
const SLICE: u32 = 512;
/// The most transport events a block follows; past them, the last one is.
const MAX_TRANSPORTS: usize = 32;
/// The most a state is read to: a Performance's files with samples by reference are far smaller.
const MAX_STATE: usize = 1 << 30;
const ID: &CStr = c"org.oscairn.oscairn";

/// A table of the format's pointers to what lives as long as the module.
#[repr(transparent)]
struct Fixed<T>(T);
// SAFETY: read only, and pointing to statics alone.
unsafe impl<T> Sync for Fixed<T> {}

static FEATURES: Fixed<[*const c_char; 5]> = Fixed([
    CLAP_PLUGIN_FEATURE_INSTRUMENT.as_ptr(),
    CLAP_PLUGIN_FEATURE_SAMPLER.as_ptr(),
    CLAP_PLUGIN_FEATURE_SYNTHESIZER.as_ptr(),
    CLAP_PLUGIN_FEATURE_STEREO.as_ptr(),
    null(),
]);
static DESCRIPTOR: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: ID.as_ptr(),
    name: c"Oscairn".as_ptr(),
    vendor: c"Oscairn".as_ptr(),
    url: c"https://oscairn.org".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"0.1.0".as_ptr(),
    description: c"One Oscairn Performance as an instrument".as_ptr(),
    features: FEATURES.0.as_ptr(),
};

struct Shell {
    plugin: clap_plugin,
    host: *const clap_host,
    editor: UnsafeCell<Option<oscairn_ui::embed::Editor>>, // main thread: the GUI, before the instance whose client it is
    ready: OnceLock<Ready>, // from init on
    edited: Arc<AtomicBool>, // in the GUI: the host is still to be told
    main: UnsafeCell<(u64, Vec<u8>)>, // main thread: the load generation and state a load in progress came from
    audio: UnsafeCell<Audio>,
}
/// The audio thread's: a slice's events, and the block's transports, each at its frame.
struct Audio {
    slice: [MidiEvent; MAX_EVENTS],
    transports: [(u32, HostTransport); MAX_TRANSPORTS],
}
struct Ready {
    instance: Instance,
    host_params: *const clap_host_params, // asked for at init: CLAP allows no host calls in create
    changed: Arc<AtomicBool>, // the learned slots, since the host was last told
}
impl Ready {
    /// Asks the host to read this of the parameters again; on its main thread.
    fn rescan(&self, host: *const clap_host, what: clap_param_rescan_flags) {
        // SAFETY: the host's extension, alive as long as it.
        if let Some(rescan) = unsafe { self.host_params.as_ref() }.and_then(|h| h.rescan) {
            // SAFETY: the host's call on its main thread.
            unsafe { rescan(host, what) };
        }
    }
}
/// The host, for the one call CLAP lets any thread make. It outlives the instance, whose thread makes it.
struct Callback(*const clap_host);
// SAFETY: request_callback is thread-safe by CLAP's word.
unsafe impl Send for Callback {}
impl Callback {
    fn request(&self) {
        // SAFETY: the host outlives the instance.
        if let Some(request) = unsafe { (*self.0).request_callback } {
            // SAFETY: as above.
            unsafe { request(self.0) };
        }
    }
}

/// # Safety
/// `p` is a plugin `create` made, not destroyed yet.
unsafe fn shell<'a>(p: *const clap_plugin) -> &'a Shell {
    // SAFETY: plugin_data is its Shell, only ever shared.
    unsafe { &*(*p).plugin_data.cast::<Shell>() }
}
/// # Safety
/// As `shell`.
unsafe fn instance<'a>(p: *const clap_plugin) -> Option<&'a Instance> {
    // SAFETY: the caller's plugin.
    unsafe { shell(p) }.ready.get().map(|r| &r.instance)
}

/// `f`'s success; what failed, a panic too, goes to stderr and never into the host.
fn done(f: impl FnOnce() -> Result<(), String>) -> bool {
    let result = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("a panic".into()));
    if let Err(e) = &result {
        eprintln!("oscairn: {e}");
    }
    result.is_ok()
}
/// `f`'s result, or `fallback` where it panics: no unwind crosses into the host.
fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

fn data7(v: f64, least: u8) -> u8 {
    ((v * 127.0).round() as u8).clamp(least, 127) // `as`: NaN is 0, the rest to the range
}

/// A host's event as what it is by its type; none for one of another space, or shorter than its type.
enum Played {
    Midi(MidiEvent),
    Parameter(clap_id, f64),
    Transport(u32, HostTransport),
}
/// What the host says of its transport, each value only where its flag says it is there.
fn transport_of(t: &clap_event_transport) -> HostTransport {
    let has = |flag| t.flags & flag != 0;
    let beats = |b: i64| b as f64 / CLAP_BEATTIME_FACTOR as f64;
    let timeline = has(CLAP_TRANSPORT_HAS_BEATS_TIMELINE);
    HostTransport {
        playing: has(CLAP_TRANSPORT_IS_PLAYING),
        tempo: has(CLAP_TRANSPORT_HAS_TEMPO).then_some(t.tempo),
        beats: timeline.then(|| beats(t.song_pos_beats)),
        seconds: has(CLAP_TRANSPORT_HAS_SECONDS_TIMELINE).then(|| t.song_pos_seconds as f64 / CLAP_SECTIME_FACTOR as f64),
        time_signature: has(CLAP_TRANSPORT_HAS_TIME_SIGNATURE).then_some((t.tsig_num, t.tsig_denom)),
        bar_start: if timeline { beats(t.bar_start) } else { 0.0 },
        bar_number: if timeline { t.bar_number } else { 0 },
    }
}
/// # Safety
/// `h` is an event of the host's list: its header, and `size` bytes from it.
unsafe fn read_event(h: *const clap_event_header) -> Option<Played> {
    // SAFETY: the caller's.
    let header = unsafe { h.as_ref() }?;
    if header.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return None;
    }
    let holds = |size: usize| header.size as usize >= size;
    let midi = |size, bytes| Some(Played::Midi(MidiEvent { frame: header.time, size, bytes }));
    match header.type_ {
        kind @ (CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE) if holds(size_of::<clap_event_note>()) => {
            // SAFETY: the event is of the size its type has.
            let n = unsafe { &*h.cast::<clap_event_note>() };
            let channel = if n.channel < 0 { 0 } else { (n.channel & 15) as u8 };
            let key = (n.key & 127) as u8;
            match (n.key < 0, kind == CLAP_EVENT_NOTE_ON) {
                (true, true) => None,
                (true, false) => midi(3, [0xb0 | channel, 123, 0]), // a wildcard note off: all notes off
                (false, true) => midi(3, [0x90 | channel, key, data7(n.velocity, 1)]),
                (false, false) => midi(3, [0x80 | channel, key, data7(n.velocity, 0)]),
            }
        }
        CLAP_EVENT_MIDI if holds(size_of::<clap_event_midi>()) => {
            // SAFETY: as above.
            let data = unsafe { &*h.cast::<clap_event_midi>() }.data;
            match data[0] {
                0x80..=0xbf | 0xe0..=0xef => midi(3, data),
                0xc0..=0xdf => midi(2, data),
                _ => None, // no running status, no system messages
            }
        }
        CLAP_EVENT_PARAM_VALUE if holds(size_of::<clap_event_param_value>()) => {
            // SAFETY: as above.
            let e = unsafe { &*h.cast::<clap_event_param_value>() };
            Some(Played::Parameter(e.param_id, e.value))
        }
        CLAP_EVENT_TRANSPORT if holds(size_of::<clap_event_transport>()) => {
            // SAFETY: as above.
            Some(Played::Transport(header.time, transport_of(unsafe { &*h.cast::<clap_event_transport>() })))
        }
        _ => None,
    }
}
/// # Safety
/// `events` is null or the host's list, whose events live as long as they are read.
unsafe fn each_event(events: *const clap_input_events) -> impl Iterator<Item = Played> {
    // SAFETY: the caller's.
    let list = unsafe { events.as_ref() }.and_then(|l| l.size.zip(l.get));
    // SAFETY: the list's own call.
    let count = list.map_or(0, |(size, _)| unsafe { size(events) });
    // SAFETY: as above, an index below its size.
    (0..count).filter_map(move |i| list.and_then(|(_, get)| unsafe { read_event(get(events, i)) }))
}

/// Ends each note let go or choked for the host, which keeps every note until its end (clap-wrapper in a list that grows on
/// the audio thread). At its release, though it may ring on: the core plays MIDI by channel and knows no voice, and an end
/// lets go only what the host sends one note, which the shell does not take.
/// # Safety
/// As `each_event`, for both lists.
unsafe fn end_notes(events: *const clap_input_events, out: *const clap_output_events) {
    // SAFETY: the caller's.
    let (Some(list), Some(push)) = (unsafe { events.as_ref() }, unsafe { out.as_ref() }.and_then(|o| o.try_push)) else { return };
    let (Some(size), Some(get)) = (list.size, list.get) else { return };
    // SAFETY: the list's own calls, an index below its size.
    for i in 0..unsafe { size(events) } {
        // SAFETY: as above; an event is `size` bytes from its header.
        let Some(h) = (unsafe { get(events, i).as_ref() }) else { continue };
        if h.space_id != CLAP_CORE_EVENT_SPACE_ID || !matches!(h.type_, CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE) || (h.size as usize) < size_of::<clap_event_note>() {
            continue;
        }
        // SAFETY: the event is of the size its type has.
        let mut note = unsafe { *std::ptr::from_ref(h).cast::<clap_event_note>() };
        if note.key >= 0 {
            (note.header.type_, note.header.size, note.header.flags) = (CLAP_EVENT_NOTE_END, size_of::<clap_event_note>() as u32, 0);
            // SAFETY: the host's call, which copies the event. A full list keeps the note: nothing is lost to the sound.
            unsafe { push(out, &raw const note.header) };
        }
    }
}

/// The worker program that ships beside this module's own binary, in its bundle or folder (#303); empty: none there, so
/// plugins run in the DAW's process.
#[cfg(unix)]
fn module_dir() -> Option<std::path::PathBuf> {
    #[repr(C)]
    struct Found {
        file: *const c_char,
        base: *const c_void,
        name: *const c_char,
        at: *const c_void,
    }
    unsafe extern "C" {
        fn dladdr(at: *const c_void, found: *mut Found) -> std::ffi::c_int;
    }
    let mut found = Found { file: null(), base: null(), name: null(), at: null() };
    // SAFETY: an address in this module, and the struct dladdr fills.
    if unsafe { dladdr(std::ptr::from_ref(&DESCRIPTOR).cast(), &mut found) } == 0 || found.file.is_null() {
        return None;
    }
    // SAFETY: the loader's own string, as long as the module is loaded.
    let file = std::path::PathBuf::from(unsafe { CStr::from_ptr(found.file) }.to_string_lossy().into_owned());
    std::fs::canonicalize(file).ok().and_then(|f| f.parent().map(std::path::Path::to_path_buf))
}
#[cfg(windows)]
fn module_dir() -> Option<std::path::PathBuf> {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    unsafe extern "system" {
        fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut Handle) -> i32;
        fn GetModuleFileNameW(module: Handle, buffer: *mut u16, size: u32) -> u32;
    }
    let mut module: Handle = null_mut();
    // GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT
    // SAFETY: an address in this module; the handle is not kept.
    if unsafe { GetModuleHandleExW(0x4 | 0x2, std::ptr::from_ref(&DESCRIPTOR).cast(), &mut module) } == 0 {
        return None;
    }
    let mut buf = [0u16; 1024];
    // SAFETY: our module handle, our buffer.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    let path = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
    path.parent().map(std::path::Path::to_path_buf)
}
fn worker_beside() -> String {
    let name = if cfg!(windows) { "oscairn-plugin-worker.exe" } else { "oscairn-plugin-worker" };
    module_dir().map(|d| d.join(name)).filter(|w| w.is_file()).and_then(|w| w.to_str().map(str::to_owned)).unwrap_or_default()
}
fn resolve_bundled_plugins(env: Option<std::ffi::OsString>, module: Option<std::path::PathBuf>, app_plugins: Option<std::path::PathBuf>) -> std::path::PathBuf {
    if let Some(dir) = env {
        return dir.into();
    }
    if let Some(dir) = module.map(|d| d.join("plugins")).filter(|d| d.is_dir()) {
        return dir;
    }
    app_plugins.filter(|d| d.is_dir()).unwrap_or_default()
}
fn bundled_plugins_beside() -> std::path::PathBuf {
    let app = if cfg!(target_os = "macos") {
        Some(std::path::PathBuf::from("/Applications/Oscairn.app/Contents/MacOS/plugins"))
    } else if cfg!(target_os = "linux") {
        std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/opt/oscairn/bin/plugins"))
    } else {
        None
    };
    resolve_bundled_plugins(std::env::var_os("OSCAIRN_BUNDLED_PLUGINS"), module_dir(), app)
}

unsafe extern "C" fn init(p: *const clap_plugin) -> bool {
    // SAFETY: the host's plugin, its host alive as long.
    let s = unsafe { shell(p) };
    done(|| {
        // SAFETY: as above.
        let host_params = unsafe { (*s.host).get_extension.map_or(null(), |get| get(s.host, CLAP_EXT_PARAMS.as_ptr())) }.cast();
        let bundled_plugins = bundled_plugins_beside();
        // Set, the engine takes it from there; set but empty, plugins run in the DAW's process.
        let worker = if std::env::var_os("OSCAIRN_PLUGIN_WORKER").is_some() { String::new() } else { worker_beside() };
        let changed = Arc::new(AtomicBool::new(false));
        let tell = |news: &Arc<AtomicBool>| -> Option<Box<dyn Fn() + Send>> {
            let (host, news) = (Callback(s.host), news.clone());
            Some(Box::new(move || {
                news.store(true, Release);
                host.request();
            }))
        };
        let instance = Instance::new(Config { max_frames: SLICE, bundled_plugins, worker, changed: tell(&changed), edited: tell(&s.edited), ..Config::default() })?;
        if let Some(id) = std::env::var("OSCAIRN_CLAP_PERFORMANCE").ok().filter(|id| !id.is_empty()) {
            instance.pick(&id);
        }
        s.ready.set(Ready { instance, host_params, changed }).map_err(|_| "initialized twice".into())
    })
}
unsafe extern "C" fn destroy(p: *const clap_plugin) {
    done(|| {
        // SAFETY: the Shell `create` boxed, which the host names no more.
        drop(unsafe { Box::from_raw((*p).plugin_data.cast::<Shell>()) });
        Ok(())
    });
}
unsafe extern "C" fn activate(p: *const clap_plugin, sample_rate: f64, _: u32, _: u32) -> bool {
    // SAFETY: the host's plugin.
    done(|| unsafe { instance(p) }.ok_or("not initialized")?.activate(sample_rate))
}
unsafe extern "C" fn deactivate(p: *const clap_plugin) {
    // SAFETY: the host's plugin.
    if let Some(i) = unsafe { instance(p) } {
        guard((), || i.deactivate());
    }
}
unsafe extern "C" fn start_processing(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn nothing(_: *const clap_plugin) {}
/// The callback the core's `changed` or `edited` asked for.
unsafe extern "C" fn on_main_thread(p: *const clap_plugin) {
    // SAFETY: the host's plugin, its host alive as long.
    let s = unsafe { shell(p) };
    guard((), || on_main_thread_of(s));
}
fn on_main_thread_of(s: &Shell) {
    if s.edited.swap(false, AcqRel) {
        // SAFETY: the host's extension, on its main thread.
        unsafe {
            let state: *const clap_host_state = (*s.host).get_extension.map_or(null(), |get| get(s.host, CLAP_EXT_STATE.as_ptr())).cast();
            if let Some(mark) = state.as_ref().and_then(|h| h.mark_dirty) {
                mark(s.host);
            }
        }
    }
    if let Some(ready) = s.ready.get().filter(|r| r.changed.swap(false, AcqRel)) {
        ready.rescan(s.host, CLAP_PARAM_RESCAN_INFO | CLAP_PARAM_RESCAN_TEXT | CLAP_PARAM_RESCAN_VALUES);
    }
}
unsafe extern "C" fn reset(p: *const clap_plugin) {
    // SAFETY: the host's plugin, on its audio thread between blocks.
    if let Some(i) = unsafe { instance(p) } {
        // SAFETY: as above, the audio thread's one call at a time.
        guard((), || unsafe { i.reset() });
    }
}

unsafe extern "C" fn process(p: *const clap_plugin, block: *const clap_process) -> clap_process_status {
    // SAFETY: the host's plugin and block, on its audio thread.
    let (s, Some(block)) = (unsafe { shell(p) }, unsafe { block.as_ref() }) else { return CLAP_PROCESS_ERROR };
    // SAFETY: as above.
    guard(CLAP_PROCESS_ERROR, || unsafe { process_block(s, block) })
}
/// # Safety
/// `block` is the host's, on its audio thread, for the call.
unsafe fn process_block(s: &Shell, block: &clap_process) -> clap_process_status {
    // Each port's two channels, null where the host has none.
    let mut buses = [[null_mut::<f32>(); 2]; OUTPUTS];
    if !block.audio_outputs.is_null() {
        for (at, bus) in buses.iter_mut().enumerate().take(block.audio_outputs_count as usize) {
            // SAFETY: as many output ports as the block says.
            let port = unsafe { &*block.audio_outputs.add(at) };
            if port.channel_count >= 2 && !port.data32.is_null() {
                // SAFETY: two channels or more (checked).
                *bus = unsafe { [*port.data32, *port.data32.add(1)] };
            }
        }
    }
    let (Some(ready), true) = (s.ready.get(), buses.first().is_some_and(|main| main.iter().all(|c| !c.is_null()))) else { return CLAP_PROCESS_ERROR };
    // SAFETY: the audio thread's alone, one block at a time.
    let Audio { slice, transports } = unsafe { &mut *s.audio.get() };
    // SAFETY: null, or the host's for the call; the audio thread's one call at a time.
    unsafe { ready.instance.set_transport(block.transport.as_ref().map(transport_of)) };
    let frames = block.frames_count;
    let mut moves = 0;
    // SAFETY: the block's list.
    for event in unsafe { each_event(block.in_events) } {
        match event {
            Played::Parameter(id, value) => ready.instance.set_parameter(id, value),
            Played::Transport(frame, t) => {
                if let Some(slot) = transports.get_mut(moves.min(MAX_TRANSPORTS - 1)) {
                    *slot = (frame, t);
                }
                moves += 1;
            }
            Played::Midi(_) => {} // below, slice by slice
        }
    }
    // SAFETY: the block's lists.
    unsafe { end_notes(block.in_events, block.out_events) };
    let midi = |event| match event {
        Played::Midi(m) => Some(MidiEvent { frame: m.frame.min(frames.saturating_sub(1)), ..m }),
        _ => None,
    };
    // Events come sorted by time (CLAP); each slice takes those inside it, and ends where the transport moves next, or at
    // the first event it has no room for.
    // SAFETY: the block's list.
    let mut left = unsafe { each_event(block.in_events) }.filter_map(midi).peekable();
    let mut moves = transports.iter().take(moves).peekable();
    let mut start = 0;
    while start < frames {
        while let Some((_, t)) = moves.next_if(|(at, _)| *at <= start) {
            // SAFETY: the audio thread's one call at a time.
            unsafe { ready.instance.set_transport(Some(*t)) };
        }
        let mut n = SLICE.min(frames - start).min(moves.peek().map_or(SLICE, |(at, _)| at - start));
        let in_slice = take(&mut left, slice, start, n);
        if let Some(m) = left.peek().filter(|m| m.frame < start + n) {
            n = m.frame.saturating_sub(start).max(1); // those taken at its frame play one before it
        }
        let at = buses.map(|bus| bus.map(|c| if c.is_null() { c } else { c.wrapping_add(start as usize) }));
        // False (silence written): not active yet, behind a load that began before activate.
        // SAFETY: the audio thread's one call at a time; the host's channels of `frames` samples.
        unsafe { ready.instance.process(&at, n, slice.get(..in_slice).unwrap_or_default()) };
        start += n;
    }
    while left.peek().is_some() {
        let in_slice = take(&mut left, slice, 0, u32::MAX);
        let mut unheard = [0f32; 2];
        // SAFETY: as above; two channels of one frame.
        unsafe { ready.instance.process(&[unheard.each_mut().map(std::ptr::from_mut)], 1, slice.get(..in_slice).unwrap_or_default()) };
    }
    CLAP_PROCESS_CONTINUE
}
/// Moves the events of the `n` frames from `start` into `slice`, as many as it holds: how many.
fn take(left: &mut Peekable<impl Iterator<Item = MidiEvent>>, slice: &mut [MidiEvent], start: u32, n: u32) -> usize {
    let mut taken = 0;
    for slot in slice {
        let Some(m) = left.next_if(|m| m.frame < start.saturating_add(n)) else { break };
        *slot = MidiEvent { frame: m.frame.saturating_sub(start), ..m };
        taken += 1;
    }
    taken
}

/// `text` and its NUL into `out`, cut to its size at a character's start.
fn put(out: &mut [c_char], text: &str) {
    let Some(room) = out.len().checked_sub(1) else { return };
    out.fill(0);
    let text = &text[..text.floor_char_boundary(room)];
    out.iter_mut().zip(text.bytes()).for_each(|(to, b)| *to = b as c_char);
}

unsafe extern "C" fn audio_port_count(_: *const clap_plugin, input: bool) -> u32 {
    if input { 0 } else { OUTPUTS as u32 }
}
unsafe extern "C" fn audio_port_get(_: *const clap_plugin, index: u32, input: bool, info: *mut clap_audio_port_info) -> bool {
    if input || index >= OUTPUTS as u32 || info.is_null() {
        return false;
    }
    let (flags, name) = if index == 0 { (CLAP_AUDIO_PORT_IS_MAIN, "Main".to_owned()) } else { (0, format!("Out {index}")) };
    let mut port = clap_audio_port_info { id: index, name: [0; 256], flags, channel_count: 2, port_type: CLAP_PORT_STEREO.as_ptr(), in_place_pair: CLAP_INVALID_ID };
    put(&mut port.name, &name);
    // SAFETY: the host's struct to fill.
    unsafe { info.write(port) };
    true
}
static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(audio_port_count), get: Some(audio_port_get) };

unsafe extern "C" fn note_port_count(_: *const clap_plugin, input: bool) -> u32 {
    u32::from(input)
}
unsafe extern "C" fn note_port_get(_: *const clap_plugin, index: u32, input: bool, info: *mut clap_note_port_info) -> bool {
    if !input || index != 0 || info.is_null() {
        return false;
    }
    // The core plays MIDI by channel.
    let mut port = clap_note_port_info { id: 0, supported_dialects: CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI, preferred_dialect: CLAP_NOTE_DIALECT_MIDI, name: [0; 256] };
    put(&mut port.name, "Notes");
    // SAFETY: the host's struct to fill.
    unsafe { info.write(port) };
    true
}
static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_port_count), get: Some(note_port_get) };

fn parameter(id: u32) -> Option<&'static Parameter> {
    Instance::parameters().get(id as usize)
}
unsafe extern "C" fn param_count(_: *const clap_plugin) -> u32 {
    Instance::parameters().len() as u32
}
unsafe extern "C" fn param_info(p: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    if info.is_null() {
        return false;
    }
    // SAFETY: the host's plugin.
    let name = guard(None, || unsafe { instance(p) }.and_then(|i| i.parameter_name(index)));
    let Some(p) = parameter(index) else { return false };
    let mut out = clap_param_info {
        id: p.id,
        flags: CLAP_PARAM_IS_AUTOMATABLE | if p.stepped { CLAP_PARAM_IS_STEPPED } else { 0 },
        cookie: null_mut(),
        name: [0; 256],
        module: [0; 1024],
        min_value: p.min,
        max_value: p.max,
        default_value: p.default,
    };
    put(&mut out.name, name.as_ref().unwrap_or(&p.name));
    put(&mut out.module, p.group);
    // SAFETY: the host's struct to fill.
    unsafe { info.write(out) };
    true
}
unsafe extern "C" fn param_value(p: *const clap_plugin, id: clap_id, value: *mut f64) -> bool {
    if value.is_null() {
        return false;
    }
    // SAFETY: the host's plugin.
    let Some(now) = guard(None, || unsafe { instance(p) }.and_then(|i| i.parameter(id))) else { return false };
    // SAFETY: the host's number to fill.
    unsafe { value.write(now) };
    true
}
/// Stepped (the scene): "Off" or "Scene N"; the rest as percentages.
unsafe extern "C" fn param_to_text(_: *const clap_plugin, id: clap_id, value: f64, out: *mut c_char, size: u32) -> bool {
    let Some(p) = parameter(id).filter(|_| size > 0 && !out.is_null()) else { return false };
    let text = match value.round() {
        _ if !p.stepped => format!("{:.0}%", value * 100.0),
        0.0 => "Off".into(),
        n => format!("Scene {n}"),
    };
    // SAFETY: the host's buffer of `size` bytes.
    put(unsafe { std::slice::from_raw_parts_mut(out, size as usize) }, &text);
    true
}
unsafe extern "C" fn param_from_text(_: *const clap_plugin, id: clap_id, text: *const c_char, value: *mut f64) -> bool {
    let Some(p) = parameter(id).filter(|_| !text.is_null() && !value.is_null()) else { return false };
    // SAFETY: the host's NUL-ended text.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    let read = value_of(p, &text);
    if let Some(v) = read {
        // SAFETY: the host's number to fill.
        unsafe { value.write(v) };
    }
    read.is_some()
}
fn value_of(p: &Parameter, text: &str) -> Option<f64> {
    if p.stepped && text == "Off" {
        return Some(0.0);
    }
    let text = if p.stepped { text.strip_prefix("Scene ").unwrap_or(text) } else { text }.trim_start();
    // The number it begins with (strtod's), the percent sign or not.
    let v = (1..=text.len().min(64)).rev().filter_map(|n| text.get(..n)?.parse::<f64>().ok()).find(|v| !v.is_nan())?;
    Some(if p.stepped { v.round() } else { v / 100.0 }.clamp(p.min, p.max))
}
unsafe extern "C" fn param_flush(p: *const clap_plugin, events: *const clap_input_events, _: *const clap_output_events) {
    // SAFETY: the host's plugin.
    let Some(i) = (unsafe { instance(p) }) else { return };
    guard((), || {
        // SAFETY: the host's list.
        for event in unsafe { each_event(events) } {
            if let Played::Parameter(id, value) = event {
                i.set_parameter(id, value);
            }
        }
    });
}
static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(param_count),
    get_info: Some(param_info),
    get_value: Some(param_value),
    value_to_text: Some(param_to_text),
    text_to_value: Some(param_from_text),
    flush: Some(param_flush),
};

unsafe extern "C" fn latency(_: *const clap_plugin) -> u32 {
    0
}
static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency) };
unsafe extern "C" fn tail(_: *const clap_plugin) -> u32 {
    u32::MAX
}
unsafe extern "C" fn hard_realtime(_: *const clap_plugin) -> bool {
    false
}
unsafe extern "C" fn render_set(p: *const clap_plugin, mode: clap_plugin_render_mode) -> bool {
    // SAFETY: the host's plugin.
    done(|| unsafe { instance(p) }.ok_or("not initialized")?.set_offline(mode == CLAP_RENDER_OFFLINE))
}
static RENDER: clap_plugin_render = clap_plugin_render { has_hard_realtime_requirement: Some(hard_realtime), set: Some(render_set) };
static TAIL: clap_plugin_tail = clap_plugin_tail { get: Some(tail) };

unsafe extern "C" fn state_save(p: *const clap_plugin, stream: *const clap_ostream) -> bool {
    done(|| {
        // SAFETY: the host's plugin; `main` is the main thread's, which this is.
        let (i, loading) = unsafe { (instance(p).ok_or("not initialized")?, &mut *shell(p).main.get()) };
        // While a load runs the control thread is busy with it: the state it came from is what this one would hold,
        // unless a newer pick, restore, or editor open has superseded it.
        let bytes = if i.status().load == Load::Loading && !loading.1.is_empty() && loading.0 == i.load_generation() {
            loading.1.clone()
        } else {
            loading.1.clear(); // that load is over or superseded: its state is the instance's own now
            i.state()?
        };
        // SAFETY: the host's stream.
        let write = unsafe { stream.as_ref() }.and_then(|s| s.write).ok_or("no stream")?;
        let mut left = bytes.as_slice();
        while !left.is_empty() {
            // SAFETY: the stream's own call, given bytes alive for it.
            let wrote = unsafe { write(stream, left.as_ptr().cast(), left.len() as u64) };
            left = usize::try_from(wrote).ok().filter(|&n| n > 0).and_then(|n| left.get(n..)).ok_or("the host did not take the state")?;
        }
        Ok(())
    })
}
unsafe extern "C" fn state_load(p: *const clap_plugin, stream: *const clap_istream) -> bool {
    done(|| {
        // SAFETY: the host's plugin.
        let (s, i) = unsafe { (shell(p), instance(p).ok_or("not initialized")?) };
        // SAFETY: the host's stream.
        let read = unsafe { stream.as_ref() }.and_then(|s| s.read).ok_or("no stream")?;
        let (mut bytes, mut chunk) = (Vec::new(), vec![0u8; 65536]);
        loop {
            // SAFETY: the stream's own call, given a chunk of the size it is told.
            let got = unsafe { read(stream, chunk.as_mut_ptr().cast::<c_void>(), chunk.len() as u64) };
            if got == 0 {
                break;
            }
            bytes.extend_from_slice(usize::try_from(got).ok().and_then(|n| chunk.get(..n)).ok_or("the host's state does not read")?);
            if bytes.len() > MAX_STATE {
                return Err("the state is too large".into());
            }
        }
        i.set_state(&bytes)?; // returns at once; for bytes that are not a state nothing changes
        let generation = i.load_generation();
        // SAFETY: the main thread's, which this is.
        unsafe { *s.main.get() = (generation, bytes) };
        if let Some(ready) = s.ready.get() {
            ready.rescan(s.host, CLAP_PARAM_RESCAN_VALUES); // set_state set them at once
        }
        Ok(())
    })
}
static STATE: clap_plugin_state = clap_plugin_state { save: Some(state_save), load: Some(state_load) };

unsafe extern "C" fn extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: the host's NUL-ended ID.
    let id = unsafe { CStr::from_ptr(id) };
    fn at<T>(table: &'static T) -> *const c_void {
        std::ptr::from_ref(table).cast()
    }
    let all = [
        (CLAP_EXT_AUDIO_PORTS, at(&AUDIO_PORTS)),
        (CLAP_EXT_NOTE_PORTS, at(&NOTE_PORTS)),
        (CLAP_EXT_STATE, at(&STATE)),
        (CLAP_EXT_PARAMS, at(&PARAMS)),
        (CLAP_EXT_LATENCY, at(&LATENCY)),
        (CLAP_EXT_TAIL, at(&TAIL)),
        (CLAP_EXT_RENDER, at(&RENDER)),
        (CLAP_EXT_GUI, at(&gui::GUI)),
    ];
    all.iter().find(|(name, _)| *name == id).map_or(null(), |(_, table)| *table)
}

unsafe extern "C" fn factory_count(_: *const clap_plugin_factory) -> u32 {
    1
}
unsafe extern "C" fn factory_descriptor(_: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    if index == 0 { &raw const DESCRIPTOR } else { null() }
}
unsafe extern "C" fn factory_create(_: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    // SAFETY: the host's NUL-ended ID.
    if host.is_null() || id.is_null() || unsafe { CStr::from_ptr(id) } != ID {
        return null();
    }
    let plugin = clap_plugin {
        desc: &raw const DESCRIPTOR,
        plugin_data: null_mut(),
        init: Some(init),
        destroy: Some(destroy),
        activate: Some(activate),
        deactivate: Some(deactivate),
        start_processing: Some(start_processing),
        stop_processing: Some(nothing),
        reset: Some(reset),
        process: Some(process),
        get_extension: Some(extension),
        on_main_thread: Some(on_main_thread),
    };
    let audio = UnsafeCell::new(Audio {
        slice: [MidiEvent::default(); MAX_EVENTS],
        transports: [(0, HostTransport::default()); MAX_TRANSPORTS],
    });
    let s = Box::into_raw(Box::new(Shell { plugin, host, editor: UnsafeCell::default(), ready: OnceLock::new(), edited: Arc::default(), main: UnsafeCell::default(), audio }));
    // SAFETY: just made, nothing else names it.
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
    // SAFETY: null, or the host's NUL-ended ID.
    if !id.is_null() && unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID { (&raw const FACTORY).cast() } else { null() }
}
#[no_mangle]
pub static clap_entry: clap_plugin_entry =
    clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(entry_init), deinit: Some(entry_deinit), get_factory: Some(entry_factory) };

#[cfg(test)]
#[allow(clippy::undocumented_unsafe_blocks, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn put_cuts_at_a_character() {
        let mut out = [1 as c_char; 5];
        put(&mut out, "aé€"); // 1 + 2 + 3 bytes: four fit, the euro sign's first alone is not written
        assert_eq!(out.map(|c| c as u8), [b'a', 0xc3, 0xa9, 0, 0]);
        let mut empty: [c_char; 0] = [];
        put(&mut empty, "x");
    }

    #[test]
    fn null_out_pointers_are_refused() {
        unsafe {
            assert!(!audio_port_get(null(), 0, false, null_mut()));
            assert!(!note_port_get(null(), 0, true, null_mut()));
            assert!(!param_info(null(), 0, null_mut()));
            assert!(!param_value(null(), 0, null_mut()));
            assert!(!param_from_text(null(), 0, c"50".as_ptr(), null_mut()));
            let gui = &gui::GUI;
            assert!(!gui.get_preferred_api.unwrap_or_else(|| panic!())(null(), null_mut(), null_mut()));
            assert!(!gui.get_size.unwrap_or_else(|| panic!())(null(), null_mut(), null_mut()));
            assert!(!gui.get_resize_hints.unwrap_or_else(|| panic!())(null(), null_mut()));
            assert!(!gui.adjust_size.unwrap_or_else(|| panic!())(null(), null_mut(), null_mut()));
        }
    }

    #[test]
    fn a_panic_stays_inside() {
        assert_eq!(guard(7, || panic!("inside")), 7);
        assert!(!done(|| panic!("inside")));
    }

    #[test]
    fn bundled_plugins_resolves_env_then_beside_then_app() {
        let root = std::env::temp_dir().join(format!("oscairn-clap-bundled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let beside_plugins = root.join("bundle/plugins");
        let app_plugins = root.join("app/plugins");
        assert!(std::fs::create_dir_all(&beside_plugins).is_ok());
        assert!(std::fs::create_dir_all(&app_plugins).is_ok());

        // Explicit env var wins (including empty string to disable).
        assert_eq!(
            resolve_bundled_plugins(Some("/custom".into()), Some(root.join("bundle")), Some(app_plugins.clone())),
            std::path::PathBuf::from("/custom")
        );
        assert_eq!(resolve_bundled_plugins(Some("".into()), Some(root.join("bundle")), Some(app_plugins.clone())), std::path::PathBuf::new());
        // Beside module wins over app fallback when env is unset.
        assert_eq!(resolve_bundled_plugins(None, Some(root.join("bundle")), Some(app_plugins.clone())), beside_plugins);
        // Falls back to app plugins when bundle has no plugins/ folder.
        assert_eq!(resolve_bundled_plugins(None, Some(root.join("empty")), Some(app_plugins.clone())), app_plugins);
        // Empty when neither exists.
        assert_eq!(resolve_bundled_plugins(None, Some(root.join("empty")), Some(root.join("missing"))), std::path::PathBuf::new());

        let _ = std::fs::remove_dir_all(&root);
    }
}
