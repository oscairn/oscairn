// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Rust CLAP host (the rust_clap_* functions) against what its C++ reference did, recorded (kick::clap::Host, deleted
//! since; core/clap-host/tests/vectors, one file per target, as failure messages and the fixtures' builds differ between
//! systems; skipped where none is committed): every plugin of each fixture library loaded, described and played the same
//! way, in a process of its own (a binary is opened once per process), writing down everything the engine could see: the
//! description, flags, parameter texts, each block's audio, its output events, parameter values and outputs, sleep and
//! reset, the counters, limits and failures as kind and message. The transcript must match the recording item by item, the
//! first differences named, and the host's blocks must allocate nothing (the Rust allocator counts while they run).
//! Paths are written as $SCRATCH and $PLUGINS (the plugins' folder), so a recording replays from another checkout.
//!
//! The fixtures are built by CMake (OSCAIRN_TEST_RECORDING, OSCAIRN_TEST_MEMORY, OSCAIRN_TEST_VOICES, which ctest sets); the
//! voice fixture's draft is chosen by its environment (OSCAIRN_FIXTURE_VOICE_BUDGET, and OSCAIRN_FIXTURE_NULL_IMPORTANCE for
//! the other recording), set here for the child process.
#![cfg(unix)]

use oscairn_clap_host::bindings::{
    oscairn_clap_asset, oscairn_clap_assets, oscairn_clap_descriptor, oscairn_clap_description, oscairn_clap_parameter, oscairn_clap_port, oscairn_clap_preset,
    oscairn_clap_statistics,
};
use oscairn_clap_host::event::{Event, BEAT_SPACE, HARMONY_SPACE, PARAM_TARGET_SPACE};
use oscairn_clap_host::{discovery, services, Host, *};
use oscairn_clap_sys::clap_sys::events::{clap_event_header, clap_event_transport, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_TRANSPORT, CLAP_CORE_EVENT_SPACE_ID};
use oscairn_clap_sys::clap_sys::events::{CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_SECONDS_TIMELINE, CLAP_TRANSPORT_HAS_TEMPO};
use oscairn_clap_sys::clap_sys::events::{CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_PLAYING};
use oscairn_clap_sys::clap_sys::ext::params::CLAP_PARAM_IS_READONLY;
use oscairn_clap_sys::clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use oscairn_clap_sys::{
    oscairn_asset_ref_t, oscairn_effect_resources_t, oscairn_event_beat_t, oscairn_event_harmony_t, oscairn_event_param_target_t, oscairn_memory_t,
    oscairn_sample_location_t, oscairn_sound_context_info_t, oscairn_sound_parameter_t, oscairn_voice_budget_context_t, oscairn_voice_budget_importance_t,
    oscairn_voice_budget_note_t, OSCAIRN_EVENT_BEAT, OSCAIRN_EVENT_HARMONY, OSCAIRN_EVENT_PARAM_TARGET, OSCAIRN_VOICE_BUDGET_SELECTED,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

// The host's blocks allocate nothing: this thread's allocations, counted while `COUNTING` (C++ counted malloc; here the allocator
// the Rust host uses, which is the only one a Rust test can wrap, so a plugin's own C allocations are not counted).
struct Counting;
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
thread_local! { static COUNTING: Cell<bool> = const { Cell::new(false) }; }
fn counted() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
    }
}
// SAFETY: every call goes to the System allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        counted();
        // SAFETY: the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        counted();
        // SAFETY: the caller's layout.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's pointer and layout, from this allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        counted();
        // SAFETY: the caller's pointer and layout, from this allocator.
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const RATE: f64 = 48000.0;
const FRAMES: u32 = 256;
const BLOCKS: u32 = 400;
/// Host::maxEvents and Host::maxProcessEvents (core/clap-host/rust/src/host.rs).
const MAX_EVENTS: u32 = 2048;
const MAX_PROCESS_EVENTS: u32 = 2 * 512 + 1 + 32;

/// A transcript: labeled items, each its bytes.
#[derive(Default)]
struct Transcript(Vec<u8>);
impl Transcript {
    fn item(&mut self, label: &str, data: &[u8]) {
        self.0.extend_from_slice(&(label.len() as u32).to_le_bytes());
        self.0.extend_from_slice(label.as_bytes());
        self.0.extend_from_slice(&(data.len() as u32).to_le_bytes());
        self.0.extend_from_slice(data);
    }
    /// A value's bytes, as the recording took them (a struct's padding too).
    fn put<T: Copy>(&mut self, label: &str, v: T) {
        // SAFETY: plain old data of the size of T, read as bytes.
        self.item(label, unsafe { std::slice::from_raw_parts(std::ptr::from_ref(&v).cast::<u8>(), size_of::<T>()) });
    }
    /// A C string (null: empty).
    fn text(&mut self, label: &str, s: *const c_char) {
        // SAFETY: null or a C string, as the host gave it.
        let bytes = if s.is_null() { &[][..] } else { unsafe { CStr::from_ptr(s) }.to_bytes() };
        self.item(label, bytes);
    }
    /// `count` things of `size` bytes at `p`, which may be null with a count of zero.
    ///
    /// # Safety
    /// `p` points at that many readable bytes, or the count is zero.
    unsafe fn block<T>(&mut self, label: &str, p: *const T, count: usize) {
        // SAFETY: the caller's.
        self.item(label, if count == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p.cast::<u8>(), count * size_of::<T>()) } });
    }
    fn floats(&mut self, label: &str, v: &[f32]) {
        // SAFETY: the floats' own bytes.
        unsafe { self.block(label, v.as_ptr(), v.len()) }
    }
}

fn failure(t: &mut Transcript, label: &str) {
    let mut kind: c_int = 0;
    // SAFETY: the host's error text for this thread, which lives until its next failure.
    let message = unsafe { rust_clap_error(&mut kind) };
    t.put(&format!("{label} kind"), kind);
    t.text(&format!("{label} message"), message);
}
/// A call's result, and its failure when it failed.
fn result(t: &mut Transcript, label: &str, r: i32) {
    t.put(label, r);
    if r <= 0 {
        failure(t, label);
    }
}
fn cstr(s: &str) -> CString {
    CString::new(s).expect("no NUL")
}
fn file(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}
fn cut(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == 0).next().unwrap_or(&[])
}

// A sound asset store for the hosts, given as the engine gives its own: libraries under /assets, made files refused, samples in one pack.
fn report(message: *mut c_char, capacity: u32, text: &str) -> bool {
    if !message.is_null() && capacity > 0 {
        let n = text.len().min(capacity as usize - 1);
        // SAFETY: `capacity` bytes are writable at `message`.
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), message.cast::<u8>(), n);
            *message.add(n) = 0;
        }
    }
    false
}
fn field(from: &[c_char]) -> String {
    let bytes: Vec<u8> = from.iter().flat_map(|c| c.to_ne_bytes()).take_while(|&c| c != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}
unsafe extern "C" fn resolve(_: *mut c_void, r: *mut oscairn_asset_ref_t, path: *mut c_char, capacity: u32, message: *mut c_char, size: u32) -> bool {
    // SAFETY: the host's reference, and a path buffer of `capacity` bytes.
    let r = unsafe { &mut *r };
    let (library, relative, mut hash) = (field(&r.library), field(&r.path), field(&r.sha256));
    if hash.is_empty() {
        hash = "4".repeat(64);
    }
    let file = format!("/assets/{library}/{relative}");
    if file.len() + 1 > capacity as usize || hash.len() >= r.sha256.len() {
        return report(message, size, "asset path too long");
    }
    // SAFETY: both fit, checked above.
    unsafe {
        std::ptr::copy_nonoverlapping(file.as_ptr(), path.cast::<u8>(), file.len());
        *path.add(file.len()) = 0;
        std::ptr::copy_nonoverlapping(hash.as_ptr().cast::<c_char>(), r.sha256.as_mut_ptr(), hash.len());
        r.sha256[hash.len()] = 0;
    }
    true
}
unsafe extern "C" fn library_root(_: *mut c_void, library: *const c_char, _: *const c_char, path: *mut c_char, capacity: u32) -> bool {
    // SAFETY: the host's C string.
    let root = format!("/roots/{}", unsafe { CStr::from_ptr(library) }.to_string_lossy());
    if root.len() + 1 > capacity as usize {
        return false;
    }
    // SAFETY: it fits.
    unsafe {
        std::ptr::copy_nonoverlapping(root.as_ptr(), path.cast::<u8>(), root.len());
        *path.add(root.len()) = 0;
    }
    true
}
unsafe extern "C" fn create(_: *mut c_void, _: *const c_char, _: *mut oscairn_asset_ref_t, message: *mut c_char, size: u32) -> bool {
    report(message, size, "this host has no sound asset store")
}
unsafe extern "C" fn resolve_sample(
    _: *mut c_void,
    r: *const oscairn_asset_ref_t,
    path: *mut c_char,
    capacity: u32,
    location: *mut oscairn_sample_location_t,
    message: *mut c_char,
    size: u32,
) -> bool {
    // SAFETY: the host's reference.
    let r = unsafe { &*r };
    let (name, digest) = (field(&r.path), field(&r.sha256));
    if !name.starts_with("sample:") || (!digest.is_empty() && digest != name[7..]) {
        return report(message, size, &format!("not a sample reference: {name}"));
    }
    let pack = format!("/packs/{}.pack", &name[7..11.min(name.len())]);
    if pack.len() + 1 > capacity as usize {
        return report(message, size, "sample path too long");
    }
    // SAFETY: it fits, and the host's location is writable.
    unsafe {
        std::ptr::copy_nonoverlapping(pack.as_ptr(), path.cast::<u8>(), pack.len());
        *path.add(pack.len()) = 0;
        *location = oscairn_sample_location_t { offset: 4096, length: 512, preload: 64 };
    }
    true
}
fn store() -> oscairn_clap_assets {
    oscairn_clap_assets {
        context: std::ptr::null_mut(),
        resolve: Some(resolve),
        library_root: Some(library_root),
        create: Some(create),
        resolve_sample: Some(resolve_sample),
        items_context: std::ptr::null_mut(),
        items: None,
    }
}
/// Refuses an activation declaring more than 256 KiB shared (as a worker's engine with no room), while set.
unsafe extern "C" fn refuse_large(_: *mut c_void, declared: *const oscairn_memory_t) -> *const c_char {
    // SAFETY: null or the host's declaration.
    if unsafe { declared.as_ref() }.is_some_and(|d| d.shared_bytes > (1 << 18)) {
        c"no room for it here".as_ptr()
    } else {
        std::ptr::null()
    }
}

/// oscairn::Transport (core/engine) on its internal clock, playing, at a steady tempo: what a block's transport is.
struct Transport {
    position: i64,
}
impl Transport {
    fn current(&self) -> clap_event_transport {
        let bpm = 120.0f64;
        let beats = self.position as f64 / RATE * bpm / 60.0;
        let seconds = self.position as f64 / RATE;
        let bar = (beats / 4.0).floor() as i32;
        // SAFETY: plain old data, all zeros valid.
        let mut t: clap_event_transport = unsafe { std::mem::zeroed() };
        t.header = clap_event_header { size: size_of::<clap_event_transport>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_TRANSPORT, flags: 0 };
        t.flags = CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE | CLAP_TRANSPORT_IS_PLAYING;
        t.song_pos_beats = (beats * CLAP_BEATTIME_FACTOR as f64).round() as i64;
        t.song_pos_seconds = (seconds * CLAP_SECTIME_FACTOR as f64).round() as i64;
        t.tempo = bpm;
        t.tempo_inc = 0.0;
        t.bar_number = bar;
        t.bar_start = i64::from(bar) * 4 * CLAP_BEATTIME_FACTOR;
        t.tsig_num = 4;
        t.tsig_denom = 4;
        t
    }
    fn advance(&mut self, frames: u32) {
        self.position += i64::from(frames);
    }
}

/// An event made of plain old data T (as Event::from, for types that are not Copy), its padding cleared.
fn event_of<T>(v: &T) -> Event {
    const { assert!(size_of::<T>() <= 64) };
    let mut e = Event::default();
    // SAFETY: T fits in the event's 64 bytes; its bytes are read as they are, as the C++ copied the struct.
    unsafe { std::ptr::copy_nonoverlapping(std::ptr::from_ref(v).cast::<u8>(), e.bytes.as_mut_ptr(), size_of::<T>()) };
    e.clear_padding();
    e
}

unsafe extern "C" fn ignore_descriptor(_: *mut c_void, _: *const oscairn_clap_descriptor) {}
unsafe extern "C" fn ignore_feature(_: *mut c_void, _: *const c_char) {}
unsafe extern "C" fn ignore_preset(_: *mut c_void, _: *const oscairn_clap_preset) {}
unsafe extern "C" fn ignore_lane(_: *mut c_void, _: u32, _: *const c_char) {}
unsafe extern "C" fn ignore_parameter(_: *mut c_void, _: *const oscairn_clap_parameter) {}
unsafe extern "C" fn ignore_tab(_: *mut c_void, _: u32, _: u32, _: *const c_char) {}
unsafe extern "C" fn ignore_editor(_: *mut c_void, _: u32, _: u32, _: *const u8, _: u32) {}

/// The audio channels of its input and output ports.
fn channels(h: *mut Host) -> (u32, u32) {
    let mut c = (0u32, 0u32);
    unsafe extern "C" fn port(c: *mut c_void, input: bool, p: *const oscairn_clap_port) {
        // SAFETY: our counters, and the host's port.
        let c = unsafe { &mut *c.cast::<(u32, u32)>() };
        // SAFETY: the host's port.
        *(if input { &mut c.0 } else { &mut c.1 }) += unsafe { (*p).channels };
    }
    let ports = oscairn_clap_description {
        context: std::ptr::from_mut(&mut c).cast(),
        descriptor: Some(ignore_descriptor),
        feature: Some(ignore_feature),
        preset: Some(ignore_preset),
        lane: Some(ignore_lane),
        port: Some(port),
        parameter: Some(ignore_parameter),
        tab: Some(ignore_tab),
        editor: Some(ignore_editor),
    };
    // SAFETY: a live host on this thread; callbacks that tolerate absent members are the host's to skip.
    unsafe { rust_clap_describe(h, &ports) };
    c
}

/// The control side: state, effect contexts, native sounds and snapshots, assets, presets, and their failures.
#[allow(clippy::too_many_arguments)]
fn control(t: &mut Transcript, scratch: &str, h: *mut Host, n: &str, ids: &[u32], minimum: &[f64], flags: &[u32], ni: u32, no: u32, allocated: &mut bool) {
    let dir = format!("{scratch}/{}", &n[..n.len() - 2]);
    let state = cstr(&format!("{dir}-state"));
    // SAFETY: every call below: a live host on this thread, and the strings and buffers this function made for the call.
    unsafe {
        result(t, &format!("{n}save state"), i32::from(rust_clap_save_state(h, state.as_ptr())));
        t.text(&format!("{n}saved id"), CString::new(cut(&file(&format!("{dir}-state/plugin.id")))).expect("no NUL").as_ptr());
        t.item(&format!("{n}saved state"), &file(&format!("{dir}-state/state.clap")));
        result(t, &format!("{n}save again"), i32::from(rust_clap_save_state(h, state.as_ptr())));
        result(t, &format!("{n}save nowhere"), i32::from(rust_clap_save_state(h, c"".as_ptr())));
        if let Some(i) = (0..ids.len()).find(|&i| flags[i] & CLAP_PARAM_IS_READONLY == 0) {
            t.put(&format!("{n}set before load"), rust_clap_set_parameter(h, ids[i], minimum[i])); // queued, then dropped by the load
        }
        result(t, &format!("{n}load state"), i32::from(rust_clap_load_state(h, state.as_ptr())));
        result(t, &format!("{n}load missing"), i32::from(rust_clap_load_state(h, cstr(&format!("{dir}-missing")).as_ptr())));
        // a state not its own: the same plugin ID, other bytes
        std::fs::create_dir_all(format!("{dir}-foreign")).expect("a scratch folder");
        let _ = std::fs::copy(format!("{dir}-state/plugin.id"), format!("{dir}-foreign/plugin.id"));
        let _ = std::fs::write(format!("{dir}-foreign/state.clap"), "not a state");
        result(t, &format!("{n}load foreign"), i32::from(rust_clap_load_state(h, cstr(&format!("{dir}-foreign")).as_ptr())));
        std::fs::create_dir_all(format!("{dir}-other")).expect("a scratch folder");
        let _ = std::fs::write(format!("{dir}-other/plugin.id"), "other.plugin");
        result(t, &format!("{n}load other plugin's"), i32::from(rust_clap_load_state(h, cstr(&format!("{dir}-other")).as_ptr())));
        let fx = rust_clap_effect_context(h);
        t.put(&format!("{n}effect context"), !fx.is_null());
        services::observe_activations(Some(refuse_large), std::ptr::null_mut());
        let refused = rust_clap_effect_context(h);
        services::observe_activations(None, std::ptr::null_mut());
        t.put(&format!("{n}refused effect context"), !refused.is_null());
        if refused.is_null() {
            failure(t, &format!("{n}refused effect context"));
        } else {
            rust_clap_free(refused);
        }
        let second = rust_clap_effect_context(h);
        t.put(&format!("{n}second effect context"), !second.is_null());
        if second.is_null() {
            failure(t, &format!("{n}second effect context"));
        } else {
            rust_clap_free(second);
        }
        if !fx.is_null() {
            t.put(&format!("{n}effect revision"), rust_clap_revision(fx));
            let mut r: oscairn_effect_resources_t = std::mem::zeroed();
            t.put(&format!("{n}effect resources"), rust_clap_effect_resources(fx, &mut r));
            for x in [r.shared_bytes, r.context_bytes, u64::from(r.capacity), u64::from(r.prepared), u64::from(r.tail_active)] {
                t.put(&format!("{n}resources"), x); // fields: its padding is the plugin's
            }
            let e = Event::note(true, 64, 0.5, 0, 0, 0, 1);
            let mut o = vec![0f32; 4 * FRAMES as usize];
            let f = FRAMES as usize;
            let op = [o.as_mut_ptr(), o[f..].as_mut_ptr(), o[2 * f..].as_mut_ptr(), o[3 * f..].as_mut_ptr()];
            t.put(&format!("{n}effect block"), rust_clap_process(fx, std::ptr::null(), 0, op.as_ptr(), 2, FRAMES, &e, 1, std::ptr::null()));
            t.floats(&format!("{n}effect audio"), &o[..2 * f]);
            rust_clap_free(fx);
        } else {
            failure(t, &format!("{n}effect context"));
        }
    }
    let list = |t: &mut Transcript, label: &str| {
        let mut all: Vec<oscairn_sound_context_info_t> = Vec::new();
        unsafe extern "C" fn each(c: *mut c_void, i: *const oscairn_sound_context_info_t) {
            // SAFETY: our vector, and the host's record.
            unsafe { (*c.cast::<Vec<oscairn_sound_context_info_t>>()).push(*i) }
        }
        // SAFETY: a live host on this thread; the callback fills our vector.
        unsafe { rust_clap_sound_contexts(h, Some(each), std::ptr::from_mut(&mut all).cast()) };
        for c in &all {
            t.put(&format!("{label} id"), c.id);
            t.text(&format!("{label} name"), c.name.as_ptr());
        }
    };
    list(t, &format!("{n}sounds"));
    // SAFETY: plain old data, zeroed where it lies and its fields set there: the recorder hashes the struct's padding too, which a
    // struct moved into place need not keep (on Linux it did not).
    let mut values: Box<[oscairn_sound_parameter_t; 2]> = unsafe { Box::new_zeroed().assume_init() };
    let mut given = 0;
    for i in (0..ids.len()).filter(|&i| flags[i] & CLAP_PARAM_IS_READONLY == 0).take(values.len()) {
        values[given].id = ids[i];
        values[given].value = minimum[i];
        given += 1;
    }
    let assets = store();
    let (mut sound, mut patched, mut named) = (0u32, 0u32, 0u32);
    let longest = cstr(&"n".repeat(63));
    let over = cstr(&"o".repeat(64));
    let first = oscairn_clap_preset { name: c"".as_ptr(), kind: 1, location: c"".as_ptr(), load_key: c"first".as_ptr() };
    let bogus = oscairn_clap_preset { name: c"".as_ptr(), kind: 0, location: c"/nonexistent/preset".as_ptr(), load_key: c"key".as_ptr() };
    let none = std::ptr::null();
    let (in_len, out_len) = (2 * FRAMES as usize, no.max(2) as usize * FRAMES as usize + 4 * FRAMES as usize);
    let (input, mut out) = (vec![0f32; in_len], vec![0f32; out_len]);
    let ip: Vec<*const f32> = (0..ni).map(|c| input[(c % 2) as usize * FRAMES as usize..].as_ptr()).collect();
    let op: Vec<*mut f32> = (0..no + 4).map(|c| out[c as usize * FRAMES as usize..].as_mut_ptr()).collect();
    // SAFETY: every call below: a live host on this thread, and the strings and buffers this function made for the call.
    unsafe {
        rust_clap_set_assets(h, &assets);
        result(t, &format!("{n}prepare patch"), i32::from(rust_clap_prepare_sound(h, c"Patched".as_ptr(), none, 0, c"region.sfz".as_ptr(), c"lib.one".as_ptr(), c"kit".as_ptr(), &mut patched)));
        result(t, &format!("{n}prepare"), i32::from(rust_clap_prepare_sound(h, c"Second".as_ptr(), values.as_ptr(), given as u32, c"".as_ptr(), c"".as_ptr(), c"".as_ptr(), &mut sound)));
        t.put(&format!("{n}prepared"), sound);
        let long = c"A name far longer than the sixty-three bytes a sound's name may hold, surely";
        result(t, &format!("{n}prepare bad"), i32::from(rust_clap_prepare_sound(h, long.as_ptr(), none, 0, c"".as_ptr(), c"".as_ptr(), c"".as_ptr(), &mut sound)));
        result(t, &format!("{n}prepare 63"), i32::from(rust_clap_prepare_sound(h, longest.as_ptr(), none, 0, c"".as_ptr(), c"".as_ptr(), c"".as_ptr(), &mut named)));
        t.put(&format!("{n}named"), named);
        result(t, &format!("{n}prepare 64"), i32::from(rust_clap_prepare_sound(h, over.as_ptr(), none, 0, c"".as_ptr(), c"".as_ptr(), c"".as_ptr(), &mut named)));
        result(t, &format!("{n}prepare refused"), i32::from(rust_clap_prepare_sound(h, c"Reject".as_ptr(), none, 0, c"".as_ptr(), c"".as_ptr(), c"".as_ptr(), &mut named)));
        result(t, &format!("{n}prepare first"), i32::from(rust_clap_prepare_preset(h, c"First".as_ptr(), &first, &mut named)));
        t.put(&format!("{n}named first"), named);
        result(t, &format!("{n}prepare first 64"), i32::from(rust_clap_prepare_preset(h, over.as_ptr(), &first, &mut named)));
        result(t, &format!("{n}prepare preset"), i32::from(rust_clap_prepare_preset(h, c"From a preset".as_ptr(), &bogus, &mut sound)));
    }
    list(t, &format!("{n}sounds after"));
    // SAFETY: as above.
    unsafe {
        result(t, &format!("{n}select"), rust_clap_select_sound(h, sound, 0));
        result(t, &format!("{n}select bad channel"), rust_clap_select_sound(h, sound, 16));
    }
    // SAFETY: a live host on this thread.
    let ring = if unsafe { rust_clap_rings_out(h) } { 4 } else { 0 };
    for b in 0..12 {
        // SAFETY: as above.
        unsafe {
            if b == 9 {
                result(t, &format!("{n}select again"), rust_clap_select_sound(h, sound, 1)); // wakes it, asleep after silent blocks
            }
            if b == 10 {
                result(t, &format!("{n}choke early"), rust_clap_choke_retiring(h));
            }
        }
        let e = Event::note(b % 4 == 0, 60, 0.7, 2, 0, 0, b);
        let count = u32::from(b < 6);
        let before = ALLOCATIONS.load(Ordering::SeqCst);
        COUNTING.with(|c| c.set(true));
        // SAFETY: as above: ni input and no (plus ring) output channels of FRAMES floats each.
        let ok = unsafe {
            let inputs = if ip.is_empty() { std::ptr::null() } else { ip.as_ptr() };
            rust_clap_process(h, inputs, ni, op.as_ptr(), no + if b % 2 == 1 { ring } else { 0 }, FRAMES, &e, count, std::ptr::null())
        };
        COUNTING.with(|c| c.set(false));
        *allocated |= ALLOCATIONS.load(Ordering::SeqCst) != before;
        t.put(&format!("{n}sound block"), ok);
        // SAFETY: as above.
        t.put(&format!("{n}sound asleep"), unsafe { rust_clap_asleep(h) });
        t.floats(&format!("{n}sound audio"), &out[..(no + ring) as usize * FRAMES as usize]);
    }
    // SAFETY: every call below: as above, with callbacks that fill vectors of ours.
    unsafe {
        let mut got: Vec<oscairn_sound_parameter_t> = Vec::new();
        unsafe extern "C" fn value(c: *mut c_void, v: *const oscairn_sound_parameter_t) {
            // SAFETY: our vector, and the host's record.
            unsafe { (*c.cast::<Vec<oscairn_sound_parameter_t>>()).push(std::ptr::read(v)) }
        }
        result(t, &format!("{n}sound values"), i32::from(rust_clap_sound_values(h, sound, Some(value), std::ptr::from_mut(&mut got).cast())));
        for v in &got {
            t.put(&format!("{n}sound value id"), v.id);
            t.put(&format!("{n}sound value"), v.value);
        }
        let sounds = cstr(&format!("{dir}-sound"));
        result(t, &format!("{n}save sound"), i32::from(rust_clap_save_sound(h, sound, sounds.as_ptr())));
        t.text(&format!("{n}sound snapshot"), CString::new(cut(&file(&format!("{dir}-sound/snapshot")))).expect("no NUL").as_ptr());
        t.item(&format!("{n}sound state"), &file(&format!("{dir}-sound/state/state.clap")));
        let mut chosen = [0u32; 16];
        result(t, &format!("{n}prepare snapshot"), i32::from(rust_clap_prepare_snapshot(h, sounds.as_ptr(), chosen.as_mut_ptr())));
        t.block(&format!("{n}snapshot sounds"), chosen.as_ptr(), 16);
        result(t, &format!("{n}prepare snapshot of state"), i32::from(rust_clap_prepare_snapshot(h, state.as_ptr(), chosen.as_mut_ptr())));
        result(t, &format!("{n}choke"), rust_clap_choke_retiring(h));
        result(t, &format!("{n}discard"), rust_clap_discard_sound(h, sound));
        result(t, &format!("{n}discard again"), rust_clap_discard_sound(h, sound));
    }
    list(t, &format!("{n}sounds at last"));
    // SAFETY: as above.
    unsafe {
        let mut assets: Vec<String> = Vec::new();
        unsafe extern "C" fn asset(c: *mut c_void, x: *const oscairn_clap_asset) {
            // SAFETY: our vector, and the host's record with its C strings.
            let (v, x) = unsafe { (&mut *c.cast::<Vec<String>>(), &*x) };
            // SAFETY: the host's C strings.
            let s = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
            v.push(format!("{}/{}#{}{}", s(x.library), s(x.path), s(x.sha256), if x.optional { "?" } else { "" }));
        }
        result(t, &format!("{n}assets"), i32::from(rust_clap_asset_dependencies(h, Some(asset), std::ptr::from_mut(&mut assets).cast())));
        for x in &assets {
            t.text(&format!("{n}asset"), cstr(x).as_ptr());
        }
        let mut listed: Vec<String> = Vec::new();
        unsafe extern "C" fn preset(c: *mut c_void, p: *const oscairn_clap_preset) {
            // SAFETY: our vector, and the host's record with its C strings.
            let (v, p) = unsafe { (&mut *c.cast::<Vec<String>>(), &*p) };
            // SAFETY: the host's C strings.
            let s = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
            v.push(format!("{}|{}|{}|{}", s(p.name), p.kind, s(p.location), s(p.load_key)));
        }
        result(t, &format!("{n}presets"), i32::from(rust_clap_presets(h, Some(preset), std::ptr::from_mut(&mut listed).cast())));
        for x in &listed {
            t.text(&format!("{n}preset"), cstr(x).as_ptr());
        }
        result(t, &format!("{n}load preset"), i32::from(rust_clap_load_preset(h, &bogus)));
        result(t, &format!("{n}load preset inside"), i32::from(rust_clap_load_preset(h, &first)));
        t.put(&format!("{n}value rescans"), rust_clap_value_rescans(h)); // a preset loaded reads the values again
    }
}

unsafe extern "C" fn collect_text(c: *mut c_void, p: *const c_char, size: usize) {
    // SAFETY: our string, and the host's `size` bytes.
    unsafe { *c.cast::<Vec<u8>>() = std::slice::from_raw_parts(p.cast::<u8>(), size).to_vec() }
}

/// The limits and refusals: offline rendering, the command queue filled past its capacity, a block bringing more events than a
/// process call takes, values and parameters it refuses, a rate change, its outputs activated, a window where there is none, and a
/// load with no memory room.
fn limits(t: &mut Transcript, path: &str, id: &str) {
    let n = format!("{id} limits: ");
    let (path, id) = (cstr(path), cstr(id));
    // SAFETY: every call in this function: a live host on this thread, and buffers this function made for the call.
    unsafe {
        let h = rust_clap_new(path.as_ptr(), id.as_ptr(), RATE, FRAMES, true, 0);
        t.put(&format!("{n}loaded offline"), !h.is_null());
        if h.is_null() {
            failure(t, &format!("{n}load"));
            return;
        }
        let (ni, no) = channels(h);
        let mut channel: Vec<Vec<f32>> = (0..ni + no).map(|_| vec![0.25f32; FRAMES as usize + 3]).collect();
        let mut input: Vec<*const f32> = Vec::new();
        let mut output: Vec<*mut f32> = Vec::new();
        for (c, v) in channel.iter_mut().enumerate() {
            if (c as u32) < ni {
                input.push(v.as_ptr());
            } else {
                output.push(v.as_mut_ptr());
            }
        }
        let block = |t: &mut Transcript, label: &str, count: u32, events: *const Event, length: u32| {
            let inputs = if input.is_empty() { std::ptr::null() } else { input.as_ptr() };
            t.put(&format!("{n}{label}"), rust_clap_process(h, inputs, ni, output.as_ptr(), no, length, events, count, std::ptr::null()));
            for &c in &output {
                t.block(&format!("{n}{label} audio"), c, length as usize);
            }
            let mut emitted = 0u32;
            let e = rust_clap_output_events(h, &mut emitted);
            t.block(&format!("{n}{label} events"), e, emitted as usize);
            t.put(&format!("{n}{label} reset"), rust_clap_was_reset(h));
        };
        let mut queued = 0u32;
        for i in 0..MAX_EVENTS + 8 {
            let e = Event::note(i % 2 == 0, 40 + (i % 40) as i32, 0.5, 0, 0, 0, i as i32);
            queued += u32::from(rust_clap_send_event(h, &e));
        }
        t.put(&format!("{n}queued"), queued);
        for _ in 0..6 {
            block(t, "queued block", 0, std::ptr::null(), FRAMES);
        }
        let bad = Event::note(true, 200, 0.5, 0, 0, 0, -1);
        t.put(&format!("{n}queued bad note"), rust_clap_send_event(h, &bad));
        let many = vec![Event::note(true, 60, 0.5, 1, 0, 0, -1); MAX_PROCESS_EVENTS as usize + 1];
        block(t, "too many events", many.len() as u32, many.as_ptr(), FRAMES);
        block(t, "most events", MAX_PROCESS_EVENTS, many.as_ptr(), FRAMES);
        block(t, "longer block", 1, many.as_ptr(), FRAMES + 3); // split in two, events rebased
        for (param, value) in [(0u32, f64::NAN), (0, f64::INFINITY), (0xfffffff0, 0.5), (3, 1.0)] {
            t.put(&format!("{n}set refused"), rust_clap_set_parameter(h, param, value));
        }
        t.put(&format!("{n}gesture unknown"), rust_clap_parameter_gesture(h, 0xfffffff0, true));
        {
            let mut s: Vec<u8> = b"untouched".to_vec();
            t.put(&format!("{n}text unknown"), rust_clap_parameter_text(h, 0xfffffff0, 0.5, Some(collect_text), std::ptr::from_mut(&mut s).cast()));
            t.item(&format!("{n}text unknown is"), cut(&s));
        }
        result(t, &format!("{n}reconfigure"), i32::from(rust_clap_reconfigure(h, 44100.0, FRAMES / 2)));
        block(t, "block at 44.1 kHz", 0, std::ptr::null(), FRAMES / 2);
        rust_clap_set_active_outputs(h, 1);
        t.put(&format!("{n}service with outputs"), rust_clap_service(h));
        block(t, "block with outputs", 0, std::ptr::null(), FRAMES / 2);
        if !rust_clap_has_window(h) {
            result(t, &format!("{n}window"), i32::from(rust_clap_show_window(h, true, c"None".as_ptr())));
        }
        let mut s: oscairn_clap_statistics = std::mem::zeroed();
        rust_clap_statistics(h, &mut s);
        for c in [s.blocks, s.droppedEvents, s.processErrors, s.controlSilences] {
            t.put(&format!("{n}counter"), c);
        }
        rust_clap_free(h);
        let tight = rust_clap_new(path.as_ptr(), id.as_ptr(), RATE, FRAMES, false, 1);
        t.put(&format!("{n}loaded in a byte"), !tight.is_null());
        if tight.is_null() {
            failure(t, &format!("{n}loaded in a byte"));
        } else {
            rust_clap_free(tight);
        }
    }
}

/// Describes the plugin, its parameters and flags: what `play` collects of it.
struct Described<'a> {
    t: &'a mut Transcript,
    prefix: String,
    ids: Vec<u32>,
    minimum: Vec<f64>,
    maximum: Vec<f64>,
    defaults: Vec<f64>,
    flags: Vec<u32>,
}
unsafe extern "C" fn describe_descriptor(c: *mut c_void, d: *const oscairn_clap_descriptor) {
    // SAFETY: our description, and the host's record with its C strings.
    let (x, d) = unsafe { (&mut *c.cast::<Described>(), &*d) };
    let label = format!("{}descriptor", x.prefix);
    for s in [d.path, d.id, d.name, d.vendor, d.version, d.description] {
        x.t.text(&label, s);
    }
    x.t.put(&format!("{}preset discovery", x.prefix), d.preset_discovery);
}
unsafe extern "C" fn describe_feature(c: *mut c_void, f: *const c_char) {
    // SAFETY: our description.
    let x = unsafe { &mut *c.cast::<Described>() };
    x.t.text(&format!("{}feature", x.prefix), f);
}
unsafe extern "C" fn describe_preset(c: *mut c_void, p: *const oscairn_clap_preset) {
    // SAFETY: our description, and the host's record.
    let (x, p) = unsafe { (&mut *c.cast::<Described>(), &*p) };
    let q = x.prefix.clone();
    x.t.text(&format!("{q}preset"), p.name);
    x.t.put(&format!("{q}preset kind"), p.kind);
    x.t.text(&format!("{q}preset location"), p.location);
    x.t.text(&format!("{q}preset key"), p.load_key);
}
unsafe extern "C" fn describe_lane(c: *mut c_void, number: u32, name: *const c_char) {
    // SAFETY: our description.
    let x = unsafe { &mut *c.cast::<Described>() };
    x.t.put(&format!("{}lane", x.prefix), number);
    x.t.text(&format!("{}lane name", x.prefix), name);
}
unsafe extern "C" fn describe_port(c: *mut c_void, input: bool, p: *const oscairn_clap_port) {
    // SAFETY: our description, and the host's record.
    let (x, p) = unsafe { (&mut *c.cast::<Described>(), &*p) };
    let q = x.prefix.clone();
    x.t.put(&format!("{q}port"), input);
    x.t.put(&format!("{q}port id"), p.id);
    x.t.text(&format!("{q}port name"), p.name);
    x.t.put(&format!("{q}port channels"), p.channels);
    x.t.put(&format!("{q}port flags"), p.flags);
}
unsafe extern "C" fn describe_tab(c: *mut c_void, id: u32, parent: u32, name: *const c_char) {
    // SAFETY: our description.
    let x = unsafe { &mut *c.cast::<Described>() };
    x.t.put(&format!("{}tab", x.prefix), id);
    x.t.put(&format!("{}tab parent", x.prefix), parent);
    x.t.text(&format!("{}tab name", x.prefix), name);
}
unsafe extern "C" fn describe_editor(c: *mut c_void, id: u32, tab: u32, icons: *const u8, count: u32) {
    // SAFETY: our description.
    let x = unsafe { &mut *c.cast::<Described>() };
    let q = format!("{}parameter {id}", x.prefix);
    x.t.put(&format!("{q} tab"), tab);
    // SAFETY: the host's icons, of the count it gave.
    unsafe { x.t.block(&format!("{q} icons"), icons, count as usize) };
}
unsafe extern "C" fn describe_parameter(c: *mut c_void, p: *const oscairn_clap_parameter) {
    // SAFETY: our description, and the host's record with its C strings and arrays.
    let (k, p) = unsafe { (&mut *c.cast::<Described>(), &*p) };
    let q = format!("{}parameter {}", k.prefix, p.id);
    k.t.text(&format!("{q} name"), p.name);
    k.t.text(&format!("{q} module"), p.module);
    for d in [p.minimum, p.maximum, p.default_value] {
        k.t.put(&format!("{q} range"), d);
    }
    for u in [p.flags, p.widget, p.priority, p.range_high, p.group, p.role, p.view, p.field, p.index] {
        k.t.put(&format!("{q} hint"), u);
    }
    // SAFETY: the host's arrays of the counts it gave.
    unsafe {
        k.t.block(&format!("{q} algorithms"), p.algorithms.cast::<u8>(), p.algorithm_count as usize * 11);
        k.t.block(&format!("{q} seconds"), p.seconds, p.second_count as usize);
    }
    k.ids.push(p.id);
    k.minimum.push(p.minimum);
    k.maximum.push(p.maximum);
    k.defaults.push(p.default_value);
    k.flags.push(p.flags);
}

fn play(t: &mut Transcript, scratch: &str, path: &str, id: &str, allocated: &mut bool) {
    let n = format!("{id}: ");
    let (cpath, cid) = (cstr(path), cstr(id));
    // SAFETY: every call in this function: a live host on this thread, and buffers this function made for the call.
    unsafe {
        let h = rust_clap_new(cpath.as_ptr(), cid.as_ptr(), RATE, FRAMES, false, 0);
        t.put(&format!("{n}loaded"), !h.is_null());
        if h.is_null() {
            failure(t, &format!("{n}load"));
            return;
        }
        // The description, item by item.
        let mut d = Described { t, prefix: n.clone(), ids: vec![], minimum: vec![], maximum: vec![], defaults: vec![], flags: vec![] };
        let to = oscairn_clap_description {
            context: std::ptr::from_mut(&mut d).cast(),
            descriptor: Some(describe_descriptor),
            feature: Some(describe_feature),
            preset: Some(describe_preset),
            lane: Some(describe_lane),
            port: Some(describe_port),
            parameter: Some(describe_parameter),
            tab: Some(describe_tab),
            editor: Some(describe_editor),
        };
        rust_clap_describe(h, &to);
        let Described { ids, minimum, maximum, defaults, flags, .. } = d;
        t.put(&format!("{n}revision"), rust_clap_revision(h));
        t.put(&format!("{n}note inputs"), rust_clap_note_input_ports(h));
        t.put(&format!("{n}note outputs"), rust_clap_note_output_ports(h));
        for i in 0..rust_clap_note_input_ports(h) {
            t.put(&format!("{n}clap notes"), rust_clap_uses_clap_notes(h, i));
        }
        for b in [
            rust_clap_takes_sysex(h),
            rust_clap_emits_sysex(h),
            rust_clap_supports_state(h),
            rust_clap_supports_sound_snapshot(h),
            rust_clap_has_window(h),
            rust_clap_voice_budget(h),
            rust_clap_honors_volume(h),
            rust_clap_prepares_snapshots(h),
            rust_clap_saves_sounds(h),
            rust_clap_rings_out(h),
        ] {
            t.put(&format!("{n}flag"), b);
        }
        t.put(&format!("{n}wants"), rust_clap_wants_events(h));
        t.put(&format!("{n}capacity"), rust_clap_sound_context_capacity(h));
        let mut m: oscairn_memory_t = std::mem::zeroed();
        t.put(&format!("{n}declared"), rust_clap_declared_memory(h, &mut m));
        t.put(&format!("{n}memory"), m);
        let mut r: oscairn_effect_resources_t = std::mem::zeroed();
        t.put(&format!("{n}effect resources"), rust_clap_effect_resources(h, &mut r));
        for i in 0..ids.len() {
            for x in [minimum[i], defaults[i], maximum[i], 1e308] {
                let mut s: Vec<u8> = Vec::new();
                rust_clap_parameter_text(h, ids[i], x, Some(collect_text), std::ptr::from_mut(&mut s).cast());
                t.item(&format!("{n}text"), cut(&s));
            }
        }

        // The same blocks: input, notes, a playing transport, a parameter change halfway, a gesture, events sent straight.
        let (ni, no) = channels(h);
        let f = FRAMES as usize;
        let mut input: Vec<Vec<f32>> = (0..ni).map(|_| vec![0f32; f]).collect();
        let mut output: Vec<Vec<f32>> = (0..no).map(|_| vec![0f32; f]).collect();
        let in_ptrs: Vec<*const f32> = input.iter().map(|c| c.as_ptr()).collect();
        let out_ptrs: Vec<*mut f32> = output.iter_mut().map(|c| c.as_mut_ptr()).collect();
        let inputs = if in_ptrs.is_empty() { std::ptr::null() } else { in_ptrs.as_ptr() };
        let mut transport = Transport { position: 0 };
        let writable = flags.iter().position(|&x| x & CLAP_PARAM_IS_READONLY == 0).unwrap_or(ids.len());
        // The wake word a worker's engine reads: set by every wake, cleared by the block that takes it.
        let wake = AtomicU32::new(7);
        rust_clap_mirror_wake(h, &wake as *const AtomicU32 as *mut AtomicU32);
        t.put(&format!("{n}wake mirrored"), wake.load(Ordering::SeqCst));
        for block in 0..BLOCKS {
            // A sawtooth of exact values (no libm, whose last bits differ between systems), silent 40 blocks of 100.
            for (c, ch) in input.iter_mut().enumerate() {
                for (fr, x) in ch.iter_mut().enumerate() {
                    let v = ((block as usize * f + fr + 37 * c) % 199) as i32 - 99;
                    *x = v as f32 / 128.0 * f32::from(u8::from(block % 100 < 60));
                }
            }
            let mut sent: Vec<Event> = Vec::new();
            let b = block as i32;
            if block % 20 == 1 {
                sent.push(Event::note(true, 48 + (block % 24) as i32, 0.8, 7, 0, 0, b));
            }
            if block % 20 == 9 {
                sent.push(Event::note(false, 48 + ((block - 8) % 24) as i32, 0.0, 3, 0, 0, b - 8));
            }
            if block % 37 == 5 {
                sent.push(Event::midi(0x90, 60, 100, 11, 0));
            }
            if block % 37 == 6 {
                sent.push(Event::midi(0x80, 60, 0, 2, 0));
            }
            // The other note port: MIDI to a CLAP-only port and CLAP notes to a MIDI-only one, translated; offs fanned out.
            if block % 23 == 2 {
                sent.push(Event::midi(0x91, 62, 90, 5, 0));
                sent.push(Event::note(true, 65, 0.8, 9, 3, 1, 77)); // 0.8: velocity 101 in MIDI, 100 at a scale of 126
            }
            if block % 23 == 4 {
                sent.push(Event::note(false, 65, 0.3, 1, 3, -1, -1));
                sent.push(Event::midi(0x81, 62, 0, 0, 0));
            }
            if block % 23 == 6 {
                let mut choke = Event::note(false, -1, 0.0, 4, -1, -1, -1);
                choke.header_mut().type_ = CLAP_EVENT_NOTE_CHOKE;
                sent.push(choke);
            }
            // The graph's beat every block, a part's harmony (the same again, then gone a while).
            {
                let mut beat: oscairn_event_beat_t = std::mem::zeroed();
                beat.header = clap_event_header { size: size_of::<oscairn_event_beat_t>() as u32, time: 0, space_id: BEAT_SPACE, type_: OSCAIRN_EVENT_BEAT as u16, flags: 0 };
                beat.beats = i64::from(block) << 20;
                beat.tempo = 120.0;
                sent.push(event_of(&beat));
            }
            if block % 50 < 30 {
                let mut x: oscairn_event_harmony_t = std::mem::zeroed();
                x.header = clap_event_header { size: size_of::<oscairn_event_harmony_t>() as u32, time: 3, space_id: HARMONY_SPACE, type_: OSCAIRN_EVENT_HARMONY as u16, flags: 0 };
                x.harmony.key_root = (block / 50 % 12) as u8;
                x.harmony.chord_root = 2;
                x.harmony.chord_bass = 2;
                x.harmony.scale = 0xAB5;
                x.harmony.held[0] = u64::from(block / 10);
                sent.push(event_of(&x));
            }
            // What the host must drop: bad notes, a bad MIDI byte, a late event, an unknown type, a lane's event.
            if block % 45 == 7 {
                for (velocity, channel, key) in [(1.5, 0, 60), (0.5, 16, 60), (0.5, 0, 128)] {
                    sent.push(Event::note(true, key, velocity, 1, channel, 0, 5));
                }
                sent.push(Event::midi(0x90, 200, 1, 2, 0));
                sent.push(Event::note(true, 61, 0.5, FRAMES, 0, 0, 6));
                let mut odd = Event::note(true, 61, 0.5, 1, 0, 0, 6);
                odd.header_mut().type_ = 99;
                sent.push(odd);
                let mut lane: oscairn_event_param_target_t = std::mem::zeroed();
                lane.header = clap_event_header {
                    size: size_of::<oscairn_event_param_target_t>() as u32,
                    time: 0,
                    space_id: PARAM_TARGET_SPACE,
                    type_: OSCAIRN_EVENT_PARAM_TARGET as u16,
                    flags: 0,
                };
                lane.value = 0.5;
                sent.push(event_of(&lane));
            }
            if block == BLOCKS / 2 && writable < ids.len() {
                t.put(&format!("{n}gesture"), rust_clap_parameter_gesture(h, ids[writable], true));
                t.put(&format!("{n}set"), rust_clap_set_parameter(h, ids[writable], minimum[writable] + (maximum[writable] - minimum[writable]) / 3.0));
                t.put(&format!("{n}gesture end"), rust_clap_parameter_gesture(h, ids[writable], false));
                rust_clap_service(h);
            }
            if block == BLOCKS / 4 {
                let e = Event::note(true, 64, 0.5, 0, 0, 0, 999);
                t.put(&format!("{n}send"), rust_clap_send_event(h, &e));
            }
            // A parameter queued, then a panic: the block's parameter events survive the reset, delivered after it (notes and controllers do not).
            if block == 3 * BLOCKS / 4 && writable < ids.len() {
                t.put(&format!("{n}set before panic"), rust_clap_set_parameter(h, ids[writable], maximum[writable]));
            }
            if block == 3 * BLOCKS / 4 {
                rust_clap_panic(h);
            }
            if block > 300 && block < 340 && rust_clap_restful(h) {
                rust_clap_rested(h, FRAMES, 1);
                t.put(&format!("{n}rested"), block);
                transport.advance(FRAMES);
                continue;
            }
            let now = transport.current();
            t.put(&format!("{n}wake before"), wake.load(Ordering::SeqCst));
            let ctx = |context, limit, reserve, priority, flags| oscairn_voice_budget_context_t { context, limit, reserve, priority, flags };
            let contexts = [ctx(OSCAIRN_VOICE_BUDGET_SELECTED, block % 7, 1, (block % 11) as u8, (block % 3) as u8), ctx(5, 2, 0, 3, 0)];
            let before = ALLOCATIONS.load(Ordering::SeqCst);
            COUNTING.with(|c| c.set(true));
            if block % 5 == 0 {
                rust_clap_set_voice_limits(h, block % 9, contexts.as_ptr(), block % 3);
            }
            let ok = rust_clap_process(h, inputs, ni, out_ptrs.as_ptr(), no, FRAMES, sent.as_ptr(), sent.len() as u32, &now);
            let mut count = 0u32;
            let events = rust_clap_output_events(h, &mut count);
            let mut cost = 0f64;
            let mut voice_notes: *const oscairn_voice_budget_note_t = std::ptr::null();
            let mut voice_count = 0u32;
            let voices = rust_clap_voice_report(h, &mut cost, &mut voice_notes, &mut voice_count);
            let mut lists: *const oscairn_voice_budget_importance_t = std::ptr::null();
            let listed = rust_clap_importance_report(h, &mut lists);
            let asleep = rust_clap_asleep(h);
            let reset = rust_clap_was_reset(h);
            let restful = rust_clap_restful(h);
            let reports = rust_clap_parameter_reports(h);
            COUNTING.with(|c| c.set(false));
            *allocated |= ALLOCATIONS.load(Ordering::SeqCst) != before;
            transport.advance(FRAMES);
            let b = format!("{n}block {block}");
            t.put(&format!("{b} ok"), ok);
            for c in &output {
                t.floats(&format!("{b} audio"), c);
            }
            t.block(&format!("{b} events"), events, count as usize);
            t.put(&format!("{b} voices"), voices);
            t.put(&format!("{b} voice cost"), cost);
            t.put(&format!("{b} wake after"), wake.load(Ordering::SeqCst));
            for i in 0..voice_count as usize {
                let v = *voice_notes.add(i);
                t.put(&format!("{b} voice note"), v.note_id);
                for x in [i32::from(v.port_index), i32::from(v.channel), i32::from(v.key)] {
                    t.put(&format!("{b} voice address"), x);
                }
                t.put(&format!("{b} voice count"), v.voices);
                t.put(&format!("{b} loudness"), v.loudness);
            }
            for i in 0..listed as usize {
                t.block(&format!("{b} importance"), lists.add(i), 1);
            }
            t.put(&format!("{b} asleep"), asleep);
            t.put(&format!("{b} reset"), reset);
            t.put(&format!("{b} restful"), restful);
            t.put(&format!("{b} reports"), reports);
            for &i in &ids {
                t.put(&format!("{b} value"), rust_clap_parameter_value(h, i));
            }
            if block % 50 == 0 {
                rust_clap_service(h);
                let mut e = Event::default();
                while rust_clap_pop_output(h, &mut e) {
                    t.put(&format!("{b} output"), e);
                }
                t.put(&format!("{b} drops"), rust_clap_output_event_drops(h));
                t.put(&format!("{b} value rescans"), rust_clap_value_rescans(h));
            }
        }
        control(t, scratch, h, &n, &ids, &minimum, &flags, ni, no, allocated);
        let mut s: oscairn_clap_statistics = std::mem::zeroed();
        rust_clap_statistics(h, &mut s);
        for c in [
            s.blocks,
            s.droppedEvents,
            s.processErrors,
            s.controlSilences,
            s.idleBlocks,
            s.restarts,
            s.lateBlocks,
            s.silentBlocks,
            s.busyBlocks,
            s.missPanics,
            s.calledBlocks,
            s.restedBlocks,
        ] {
            t.put(&format!("{n}counter"), c);
        }
        t.put(&format!("{n}reset"), rust_clap_reset(h));
        rust_clap_mirror_wake(h, std::ptr::null_mut());
        rust_clap_free(h);
    }
}

/// Everything the host makes of the libraries, in this process (the child's): the transcript, and whether its blocks allocated.
fn transcript(libraries: &[String], scratch: &str) -> (Vec<u8>, bool) {
    let mut t = Transcript::default();
    let mut any = false;
    for path in libraries {
        t.item("library", Path::new(path).file_name().expect("a file name").as_encoded_bytes());
        for plugin in discovery::inspect(Path::new(path), false, None).plugins {
            t.item("plugin", format!("{} {}", plugin.id, plugin.version).as_bytes());
            play(&mut t, scratch, path, &plugin.id, &mut any);
            limits(&mut t, path, &plugin.id);
        }
        let (p, none_id) = (cstr(path), c"no.such.plugin");
        // SAFETY: C strings; a host that does not load is null.
        let none = unsafe { rust_clap_new(p.as_ptr(), none_id.as_ptr(), RATE, FRAMES, false, 0) };
        t.put("missing loaded", !none.is_null());
        if none.is_null() {
            failure(&mut t, "missing");
        }
    }
    // SAFETY: as above.
    let nowhere = unsafe { rust_clap_new(c"/nonexistent/x.clap".as_ptr(), c"".as_ptr(), RATE, FRAMES, false, 0) };
    t.put("nowhere loaded", !nowhere.is_null());
    if nowhere.is_null() {
        failure(&mut t, "nowhere");
    }
    (t.0, any)
}

// The child: the libraries in OSCAIRN_VECTORS_LIBRARIES (one per line), its transcript written to OSCAIRN_VECTORS_OUT, then its
// scratch folder OSCAIRN_VECTORS_SCRATCH. It does nothing in a plain test run.
#[test]
fn child_writes_its_transcript() {
    let (Some(list), Some(out), Some(scratch)) =
        (std::env::var_os("OSCAIRN_VECTORS_LIBRARIES"), std::env::var_os("OSCAIRN_VECTORS_OUT"), std::env::var("OSCAIRN_VECTORS_SCRATCH").ok())
    else {
        return;
    };
    let libraries: Vec<String> = list.to_string_lossy().lines().map(str::to_owned).collect();
    let (transcript, allocated) = transcript(&libraries, &scratch);
    let mut bytes = vec![if allocated { b'1' } else { b'0' }];
    bytes.extend(transcript);
    std::fs::write(out, bytes).expect("the transcript is written");
}

/// The transcript with its machine's paths as placeholders: the scratch folder, and each plugin's folder.
fn portable(transcript: &[u8], scratch: &str, libraries: &[String]) -> Vec<(String, Vec<u8>)> {
    fn replace(s: &[u8], from: &str, to: &str) -> Vec<u8> {
        if from.is_empty() {
            return s.to_vec();
        }
        let (from, mut out, mut at) = (from.as_bytes(), Vec::new(), 0);
        while at < s.len() {
            if s[at..].starts_with(from) {
                out.extend_from_slice(to.as_bytes());
                at += from.len();
            } else {
                out.push(s[at]);
                at += 1;
            }
        }
        out
    }
    let fix = |s: &[u8]| {
        let mut s = replace(s, scratch, "$SCRATCH");
        for l in libraries {
            s = replace(&s, &Path::new(l).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(), "$PLUGINS");
        }
        s
    };
    let mut items = Vec::new();
    let mut at = 0;
    let word = |at: &mut usize| {
        let v = u32::from_le_bytes(transcript[*at..*at + 4].try_into().expect("four bytes")) as usize;
        *at += 4;
        v
    };
    while at + 4 <= transcript.len() {
        let l = word(&mut at);
        let label = transcript[at..at + l].to_vec();
        at += l;
        let n = word(&mut at);
        let value = transcript[at..at + n].to_vec();
        at += n;
        items.push((String::from_utf8_lossy(&fix(&label)).into_owned(), fix(&value)));
    }
    items
}

// Recorded vectors (core/clap-host/tests/vectors): a text header, an empty line, then each item: its label (a count of the bytes it
// shares with the last label, then the rest), a kind and bytes. Up to 64 bytes are kept as they are, more as their FNV-1a digest and
// size; a plugin's audio other than the recorder's (whose audio is its hash of everything it was given) as its size, nonzero samples,
// sum of magnitudes and peak, compared within a tolerance: its DSP calls libm, whose last bits differ between systems.
#[derive(Clone, PartialEq, Debug)]
struct Entry {
    label: String,
    kind: u8,
    bytes: Vec<u8>,
}
const RAW: u8 = b'r';
const DIGEST: u8 = b'd';
const AUDIO: u8 = b'a';
fn entry(label: &str, value: &[u8]) -> Entry {
    let sound = label.len() > 6 && label.ends_with(" audio");
    if value.len() <= 64 && !sound {
        return Entry { label: label.into(), kind: RAW, bytes: value.to_vec() };
    }
    let mut b = (value.len() as u32).to_le_bytes().to_vec();
    if !sound || label.starts_with("org.oscairn.test.recorder") {
        let mut h = 0xcbf29ce484222325u64;
        for &c in value {
            h = (h ^ u64::from(c)).wrapping_mul(0x100000001b3);
        }
        b.extend(h.to_le_bytes());
        return Entry { label: label.into(), kind: DIGEST, bytes: b };
    }
    let (mut nonzero, mut sum, mut peak) = (0u32, 0f64, 0f64);
    for c in value.chunks_exact(4) {
        let x = f64::from(f32::from_le_bytes(c.try_into().expect("four bytes"))).abs();
        nonzero += u32::from(x != 0.0);
        sum += x;
        peak = peak.max(x);
    }
    b.extend(nonzero.to_le_bytes());
    b.extend((sum as f32).to_le_bytes());
    b.extend((peak as f32).to_le_bytes());
    Entry { label: label.into(), kind: AUDIO, bytes: b }
}
fn at_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
}
fn at_f32(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
}
/// The same audio within a tolerance: a thousandth of its samples zero or not, sums and peaks within 1e-4 of each other.
fn near(a: &Entry, b: &Entry) -> bool {
    if a.kind != AUDIO || b.kind != AUDIO || at_u32(&a.bytes, 0) != at_u32(&b.bytes, 0) {
        return false;
    }
    let close = |x: f32, y: f32| (f64::from(x) - f64::from(y)).abs() <= 1e-4 * f64::from(x).abs().max(f64::from(y).abs()) + 1e-6;
    let (na, nb) = (i64::from(at_u32(&a.bytes, 4)), i64::from(at_u32(&b.bytes, 4)));
    (na - nb).abs() <= (na / 1000).max(1) && close(at_f32(&a.bytes, 8), at_f32(&b.bytes, 8)) && close(at_f32(&a.bytes, 12), at_f32(&b.bytes, 12))
}
fn varint(s: &[u8], offset: &mut usize) -> usize {
    let mut v = 0usize;
    let mut shift = 0;
    while *offset < s.len() {
        let c = s[*offset];
        *offset += 1;
        v |= usize::from(c & 0x7f) << shift;
        if c & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    v
}
fn recorded(file: &[u8], mut offset: usize) -> Result<Vec<Entry>, String> {
    let (mut r, mut last): (Vec<Entry>, Vec<u8>) = (Vec::new(), Vec::new());
    while offset < file.len() {
        let shared = varint(file, &mut offset);
        let rest = varint(file, &mut offset);
        if shared > last.len() || offset + rest + 1 > file.len() {
            return Err("the recording is cut short".into());
        }
        let mut label = last[..shared].to_vec();
        label.extend_from_slice(&file[offset..offset + rest]);
        let kind = file[offset + rest];
        offset += rest + 1;
        let size = varint(file, &mut offset);
        if offset + size > file.len() {
            return Err("the recording is cut short".into());
        }
        let bytes = file[offset..offset + size].to_vec();
        offset += size;
        last.clone_from(&label);
        r.push(Entry { label: String::from_utf8_lossy(&label).into_owned(), kind, bytes });
    }
    Ok(r)
}
fn shown(e: Option<&Entry>) -> String {
    let Some(e) = e else { return "nothing".into() };
    match e.kind {
        DIGEST => format!("{} bytes, digest {:016x}", at_u32(&e.bytes, 0), u64::from_le_bytes(e.bytes[4..12].try_into().expect("eight bytes"))),
        AUDIO => format!("{} bytes of audio, {} samples nonzero, sum {}, peak {}", at_u32(&e.bytes, 0), at_u32(&e.bytes, 4), at_f32(&e.bytes, 8), at_f32(&e.bytes, 12)),
        _ => {
            let hex: Vec<String> = e.bytes.iter().take(64).map(|b| format!("{b:02x}")).collect();
            format!("{} bytes: {}", e.bytes.len(), hex.join(" "))
        }
    }
}
/// Both lists item by item: the first ten items that differ, the first with the item before it (the same in both), and where two items'
/// bytes differ, the first byte that does. Returns the problems, and how many audio items matched within the tolerance.
fn compare(expected: &[Entry], got: &[Entry]) -> (Vec<String>, usize) {
    let (mut problems, mut approximate) = (Vec::new(), 0);
    for i in 0..expected.len().max(got.len()) {
        if problems.len() >= 10 {
            break;
        }
        let (a, b) = (expected.get(i), got.get(i));
        if let (Some(a), Some(b)) = (a, b) {
            if a.label == b.label && a.kind == b.kind {
                if a.bytes == b.bytes {
                    continue;
                }
                if near(a, b) {
                    approximate += 1;
                    continue;
                }
            }
        }
        let mut p = format!(
            "item {i} differs: recorded \"{}\" ({}) against Rust \"{}\" ({})",
            a.map_or("(none)", |e| &e.label),
            shown(a),
            b.map_or("(none)", |e| &e.label),
            shown(b)
        );
        if let (Some(a), Some(b)) = (a, b) {
            if a.kind == RAW && b.kind == RAW {
                if let Some(k) = (0..a.bytes.len().min(b.bytes.len())).find(|&k| a.bytes[k] != b.bytes[k]) {
                    p += &format!("; first at byte {k}");
                }
            }
        }
        if problems.is_empty() && i > 0 {
            p += &format!("; after item {} \"{}\", the same in both", i - 1, expected[i - 1].label);
        }
        problems.push(p);
    }
    (problems, approximate)
}

fn target() -> String {
    let system = if cfg!(target_os = "macos") { "Darwin" } else { "Linux" };
    let arch = match std::env::consts::ARCH {
        "aarch64" if cfg!(target_os = "macos") => "arm64",
        a => a,
    };
    format!("{system}-{arch}")
}

/// Runs the child over the fixtures with `null_importance` (the voice fixture's draft 2 table with a null importance, taken as draft 1)
/// and compares its transcript with the recording `file_suffix` names. A target with no recording is skipped, as the C++ driver was.
fn replay(file_suffix: &str, null_importance: bool) {
    if std::env::var_os("OSCAIRN_TEST_RECORDING").is_none() {
        println!("skipped: no fixtures named (ctest clap-host-vectors-rust names them)");
        return;
    }
    let vectors = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../tests/vectors/{}{file_suffix}.vectors", target()));
    let Ok(file) = std::fs::read(&vectors) else {
        println!("skipped: no vectors for {} at {}", target(), vectors.display());
        return;
    };
    let libraries: Vec<String> = ["OSCAIRN_TEST_RECORDING", "OSCAIRN_TEST_MEMORY", "OSCAIRN_TEST_VOICES"]
        .iter()
        .map(|v| std::env::var(v).unwrap_or_else(|_| panic!("{v}, which ctest sets")))
        .collect();
    let magic = "oscairn clap-host vectors 1\n";
    let body = file.windows(2).position(|w| w == b"\n\n").expect("a recording with a header");
    assert!(file.starts_with(magic.as_bytes()), "no recording in {}", vectors.display());
    let header = String::from_utf8_lossy(&file[..body]).into_owned();
    assert!(header.contains(&format!("target: {}\n", target())), "{} was recorded for another target", vectors.display());
    let expected = recorded(&file, body + 2).unwrap_or_else(|p| panic!("{}: {p}", vectors.display()));

    let scratch = std::env::temp_dir().join(format!("oscairn-clap-host-rust-{}-{}", std::process::id(), u8::from(null_importance)));
    std::fs::create_dir_all(&scratch).expect("a scratch folder");
    let out = scratch.join("transcript");
    let mut child = Command::new(std::env::current_exe().expect("this test's binary"));
    child
        .args(["--exact", "child_writes_its_transcript", "--test-threads=1"])
        .env("OSCAIRN_VECTORS_LIBRARIES", libraries.join("\n"))
        .env("OSCAIRN_VECTORS_OUT", &out)
        .env("OSCAIRN_VECTORS_SCRATCH", scratch.join("run"))
        .env("OSCAIRN_FIXTURE_VOICE_BUDGET", "1");
    if null_importance {
        child.env("OSCAIRN_FIXTURE_NULL_IMPORTANCE", "1");
    }
    let status = child.output().expect("runs the child");
    let bytes = std::fs::read(&out).unwrap_or_default();
    let run_scratch = scratch.join("run").to_string_lossy().into_owned();
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(
        status.status.success() && !bytes.is_empty(),
        "a run ended with {}:\n{}{}",
        status.status,
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );
    let allocated = bytes[0] == b'1';
    let got: Vec<Entry> = portable(&bytes[1..], &run_scratch, &libraries).iter().map(|(l, v)| entry(l, v)).collect();
    let (mut problems, approximate) = compare(&expected, &got);
    if allocated {
        problems.push("the Rust host's blocks allocated".into());
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    println!("clap host: Rust the same as the recording over {} items ({approximate} audio within the tolerance), the blocks allocating nothing", expected.len());
}

#[test]
fn the_host_replays_the_recorded_vectors() {
    replay("", false);
}

#[test]
fn the_host_replays_the_recorded_vectors_with_a_null_importance() {
    replay("-null-importance", true);
}
