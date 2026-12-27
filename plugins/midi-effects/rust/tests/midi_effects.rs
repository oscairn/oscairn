// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Rust midi-effects plugins through their CLAP callbacks: metadata and parameter texts, transpose and delay
//! behaviour, saved states (including the C++ build's OMFX bytes), hostile inputs and allocation-free processing.
use oscairn_midi_effects::{clap_entry, Processor};
use oscairn_plugin::clap_sys::audio_buffer::clap_audio_buffer;
use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::clap_sys::events::*;
use oscairn_plugin::clap_sys::ext::audio_ports::*;
use oscairn_plugin::clap_sys::ext::note_ports::*;
use oscairn_plugin::clap_sys::ext::params::*;
use oscairn_plugin::clap_sys::ext::state::*;
use oscairn_plugin::clap_sys::factory::plugin_factory::*;
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::plugin::clap_plugin;
use oscairn_plugin::clap_sys::process::*;
use oscairn_plugin::clap_sys::stream::*;
use oscairn_plugin::clap_sys::version::clap_version;
use oscairn_plugin::CLAP_VERSION;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::mem::size_of;
use std::ptr::{self, null, null_mut};

unsafe extern "C" {
    fn snprintf(s: *mut c_char, n: usize, format: *const c_char, ...) -> c_int;
}

fn expected_text(format: &CStr, value: f64, capacity: usize) -> Vec<c_char> {
    let mut buf = vec![0x7f as c_char; capacity];
    unsafe { snprintf(buf.as_mut_ptr(), buf.len(), format.as_ptr(), value) };
    buf
}
struct Counting;
thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u32> = const { Cell::new(0) };
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

unsafe extern "C" fn host_ext(_: *const clap_host, _: *const c_char) -> *const c_void {
    null()
}
unsafe extern "C" fn host_noop(_: *const clap_host) {}

static HOST: clap_host = clap_host {
    clap_version: CLAP_VERSION,
    host_data: null_mut(),
    name: c"test".as_ptr(),
    vendor: c"".as_ptr(),
    url: c"".as_ptr(),
    version: c"1".as_ptr(),
    get_extension: Some(host_ext),
    request_restart: Some(host_noop),
    request_process: Some(host_noop),
    request_callback: Some(host_noop),
};

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct RawEvent {
    bytes: [u8; 64],
}
impl RawEvent {
    fn zero() -> Self {
        RawEvent { bytes: [0; 64] }
    }
    fn from<T>(v: &T) -> Self {
        let mut r = Self::zero();
        unsafe { ptr::copy_nonoverlapping((v as *const T).cast::<u8>(), r.bytes.as_mut_ptr(), size_of::<T>()) };
        r
    }
    fn header(&self) -> clap_event_header {
        unsafe { ptr::read_unaligned(self.bytes.as_ptr().cast::<clap_event_header>()) }
    }
    fn note(&self) -> clap_event_note {
        unsafe { ptr::read_unaligned(self.bytes.as_ptr().cast::<clap_event_note>()) }
    }
    fn expression(&self) -> clap_event_note_expression {
        unsafe { ptr::read_unaligned(self.bytes.as_ptr().cast::<clap_event_note_expression>()) }
    }
}

#[derive(Clone, Copy)]
struct InputEntry {
    raw: RawEvent,
    null: bool,
}
impl InputEntry {
    fn event(raw: RawEvent) -> Self {
        InputEntry { raw, null: false }
    }
    fn null() -> Self {
        InputEntry { raw: RawEvent::zero(), null: true }
    }
}

fn header(time: u32, type_: u16, size: usize, space: u16, flags: u32) -> clap_event_header {
    clap_event_header { size: size as u32, time, space_id: space, type_, flags }
}

fn note_raw(type_: u16, time: u32, id: i32, port: i16, channel: i16, key: i16, velocity: f64) -> RawEvent {
    RawEvent::from(&clap_event_note { header: header(time, type_, size_of::<clap_event_note>(), 0, 0), note_id: id, port_index: port, channel, key, velocity })
}
fn note_on(time: u32, key: i16) -> InputEntry {
    InputEntry::event(note_raw(CLAP_EVENT_NOTE_ON, time, 0, 0, 0, key, 0.8))
}
fn note_off(time: u32, key: i16) -> InputEntry {
    InputEntry::event(note_raw(CLAP_EVENT_NOTE_OFF, time, 0, 0, 0, key, 0.0))
}
fn param_raw(time: u32, id: u32, value: f64) -> RawEvent {
    RawEvent::from(&clap_event_param_value {
        header: header(time, CLAP_EVENT_PARAM_VALUE, size_of::<clap_event_param_value>(), 0, 0),
        param_id: id,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    })
}
fn param(time: u32, value: f64) -> InputEntry {
    InputEntry::event(param_raw(time, 1, value))
}
fn midi_raw(time: u32, data: [u8; 3], port: u16) -> RawEvent {
    RawEvent::from(&clap_event_midi { header: header(time, CLAP_EVENT_MIDI, size_of::<clap_event_midi>(), 0, 0), port_index: port, data })
}
fn midi(time: u32, data: [u8; 3]) -> InputEntry {
    InputEntry::event(midi_raw(time, data, 0))
}
fn expression_raw(time: u32, id: i32, port: i16, channel: i16, key: i16, value: f64) -> RawEvent {
    RawEvent::from(&clap_event_note_expression {
        header: header(time, CLAP_EVENT_NOTE_EXPRESSION, size_of::<clap_event_note_expression>(), 0, 0),
        expression_id: id,
        note_id: -1,
        port_index: port,
        channel,
        key,
        value,
    })
}

struct InputBuf {
    entries: Vec<InputEntry>,
}
unsafe extern "C" fn in_size(l: *const clap_input_events) -> u32 {
    unsafe { (*(*l).ctx.cast::<InputBuf>()).entries.len() as u32 }
}
unsafe extern "C" fn in_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    let b = unsafe { &*(*l).ctx.cast::<InputBuf>() };
    match b.entries.get(i as usize) {
        Some(e) if !e.null => e.raw.bytes.as_ptr().cast::<clap_event_header>(),
        _ => null(),
    }
}

#[derive(Clone, Copy)]
struct OutEvent {
    raw: RawEvent,
}

struct OutputBuf {
    events: Vec<OutEvent>,
    limit: usize,
}
impl OutputBuf {
    fn new() -> Self {
        OutputBuf { events: Vec::with_capacity(4096), limit: usize::MAX }
    }
}
unsafe extern "C" fn out_push(l: *const clap_output_events, event: *const clap_event_header) -> bool {
    let out = unsafe { &mut *(*l).ctx.cast::<OutputBuf>() };
    if event.is_null() {
        return false;
    }
    let h = unsafe { &*event };
    if out.events.len() >= out.limit || out.events.len() == out.events.capacity() {
        return false;
    }
    let mut raw = RawEvent::zero();
    let n = (h.size as usize).min(64);
    if n > 0 {
        unsafe { ptr::copy_nonoverlapping(event.cast::<u8>(), raw.bytes.as_mut_ptr(), n) };
    }
    out.events.push(OutEvent { raw });
    true
}

struct TestPlugin {
    plugin: *const clap_plugin,
}
impl TestPlugin {
    fn new_direct<const D: bool>() -> Self {
        let ptr = Box::into_raw(Box::new(Processor::<D>::new()));
        unsafe {
            (*ptr).api.plugin_data = ptr.cast();
            let p: *const clap_plugin = &(*ptr).api;
            assert!(((*p).init.unwrap())(p));
            TestPlugin { plugin: p }
        }
    }
    fn new_entry() -> Self {
        unsafe {
            assert!((clap_entry.init.unwrap())(null()));
            let factory = (clap_entry.get_factory.unwrap())(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
            let factory = factory.as_ref().expect("factory");
            let id = if cfg!(feature = "delay") { c"org.oscairn.midi-delay" } else { c"org.oscairn.transpose" };
            let p = (factory.create_plugin.unwrap())(factory, &HOST, id.as_ptr());
            assert!(!p.is_null());
            assert!(((*p).init.unwrap())(p));
            TestPlugin { plugin: p }
        }
    }
    fn plugin(&self) -> *const clap_plugin {
        self.plugin
    }
    fn activate(&self, rate: f64) -> bool {
        unsafe { ((*self.plugin).activate.unwrap())(self.plugin, rate, 1, 512) }
    }
    fn process_raw(&self, pr: &clap_process) -> clap_process_status {
        unsafe { ((*self.plugin).process.unwrap())(self.plugin, pr) }
    }
    fn extension<T>(&self, id: &CStr) -> Option<&T> {
        unsafe {
            let p = (*self.plugin).get_extension.unwrap()(self.plugin, id.as_ptr());
            p.cast::<T>().as_ref()
        }
    }
    fn params(&self) -> &clap_plugin_params {
        self.extension::<clap_plugin_params>(CLAP_EXT_PARAMS).expect("params")
    }
    fn state(&self) -> &clap_plugin_state {
        self.extension::<clap_plugin_state>(CLAP_EXT_STATE).expect("state")
    }
    fn value(&self) -> f64 {
        let mut v = f64::NAN;
        unsafe { assert!((self.params().get_value.unwrap())(self.plugin, 1, &mut v)) };
        v
    }
    fn save(&self) -> Option<Vec<u8>> {
        unsafe extern "C" fn write(s: *const clap_ostream, b: *const c_void, n: u64) -> i64 {
            let out = unsafe { &mut *(*s).ctx.cast::<Vec<u8>>() };
            out.extend_from_slice(unsafe { std::slice::from_raw_parts(b.cast::<u8>(), n as usize) });
            n as i64
        }
        let mut bytes = Vec::new();
        let stream = clap_ostream { ctx: (&mut bytes as *mut Vec<u8>).cast(), write: Some(write) };
        let ok = unsafe { (self.state().save.unwrap())(self.plugin, &stream) };
        ok.then_some(bytes)
    }
    fn load(&self, bytes: &[u8]) -> bool {
        unsafe extern "C" fn read(s: *const clap_istream, b: *mut c_void, n: u64) -> i64 {
            let rest = unsafe { &mut *(*s).ctx.cast::<&[u8]>() };
            let k = rest.len().min(n as usize);
            unsafe { ptr::copy_nonoverlapping(rest.as_ptr(), b.cast::<u8>(), k) };
            *rest = &rest[k..];
            k as i64
        }
        let mut rest = bytes;
        let stream = clap_istream { ctx: (&mut rest as *mut &[u8]).cast(), read: Some(read) };
        unsafe { (self.state().load.unwrap())(self.plugin, &stream) }
    }
    fn flush(&self, events: &[InputEntry]) {
        let mut input = InputBuf { entries: events.to_vec() };
        let list = clap_input_events { ctx: (&mut input as *mut InputBuf).cast(), size: Some(in_size), get: Some(in_get) };
        unsafe { (self.params().flush.unwrap())(self.plugin, &list, null()) };
    }
}
impl Drop for TestPlugin {
    fn drop(&mut self) {
        unsafe {
            if let Some(f) = (*self.plugin).stop_processing {
                f(self.plugin);
            }
            if let Some(f) = (*self.plugin).deactivate {
                f(self.plugin);
            }
            ((*self.plugin).destroy.unwrap())(self.plugin);
        }
    }
}

struct RunResult {
    status: clap_process_status,
    events: Vec<OutEvent>,
}

fn run_with(
    plugin: &TestPlugin,
    frames: u32,
    entries: &[InputEntry],
    transport: Option<&clap_event_transport>,
    out_limit: usize,
    audio: Option<(&mut [Vec<f32>], &mut [Vec<f32>])>,
) -> RunResult {
    let mut input = InputBuf { entries: entries.to_vec() };
    let mut output = OutputBuf::new();
    output.limit = out_limit;
    let in_list = clap_input_events { ctx: (&mut input as *mut InputBuf).cast(), size: Some(in_size), get: Some(in_get) };
    let out_list = clap_output_events { ctx: (&mut output as *mut OutputBuf).cast(), try_push: Some(out_push) };
    let mut in_ptrs = [null_mut::<f32>(); 16];
    let mut out_ptrs = [null_mut::<f32>(); 16];
    let mut in_bufs = [clap_audio_buffer { data32: null_mut(), data64: null_mut(), channel_count: 0, latency: 0, constant_mask: 0 }];
    let mut out_bufs = [clap_audio_buffer { data32: null_mut(), data64: null_mut(), channel_count: 0, latency: 0, constant_mask: 0 }];
    let mut in_count = 0u32;
    let mut out_count = 0u32;
    if let Some((inputs, outputs)) = audio {
        for (p, c) in in_ptrs.iter_mut().zip(inputs.iter_mut()) {
            *p = c.as_mut_ptr();
        }
        for (p, c) in out_ptrs.iter_mut().zip(outputs.iter_mut()) {
            *p = c.as_mut_ptr();
        }
        in_bufs[0].data32 = in_ptrs.as_mut_ptr();
        in_bufs[0].channel_count = inputs.len() as u32;
        out_bufs[0].data32 = out_ptrs.as_mut_ptr();
        out_bufs[0].channel_count = outputs.len() as u32;
        in_count = 1;
        out_count = 1;
    }
    let pr = clap_process {
        steady_time: 0,
        frames_count: frames,
        transport: transport.map_or(null(), |t| t as *const clap_event_transport),
        audio_inputs: if in_count == 0 { null() } else { in_bufs.as_ptr() },
        audio_outputs: if out_count == 0 { null_mut() } else { out_bufs.as_mut_ptr() },
        audio_inputs_count: in_count,
        audio_outputs_count: out_count,
        in_events: &in_list,
        out_events: &out_list,
    };
    let status = plugin.process_raw(&pr);
    RunResult { status, events: output.events }
}

fn run(plugin: &TestPlugin, frames: u32, entries: &[InputEntry]) -> RunResult {
    run_with(plugin, frames, entries, None, usize::MAX, None)
}

fn transport(playing: bool, tempo: f64) -> clap_event_transport {
    let mut t: clap_event_transport = unsafe { std::mem::zeroed() };
    t.flags = if playing { CLAP_TRANSPORT_IS_PLAYING } else { 0 };
    t.tempo = tempo;
    t.header = header(0, CLAP_EVENT_TRANSPORT, size_of::<clap_event_transport>(), 0, 0);
    t
}

fn check_transpose_metadata<const D: bool>(p: &TestPlugin) {
    let desc = unsafe { &*(*p.plugin()).desc };
    assert_eq!(unsafe { CStr::from_ptr(desc.id) }, c"org.oscairn.transpose");
    assert_eq!(unsafe { CStr::from_ptr(desc.name) }, c"Oscairn Transpose");
    assert_eq!(unsafe { CStr::from_ptr(desc.vendor) }, c"Oscairn");
    assert_eq!(unsafe { CStr::from_ptr(desc.version) }, c"0.1.1");
    assert_eq!(unsafe { CStr::from_ptr(desc.description) }, c"Sample-timed note processor");
    unsafe {
        let audio = p.extension::<clap_plugin_audio_ports>(CLAP_EXT_AUDIO_PORTS).unwrap();
        assert_eq!((audio.count.unwrap())(p.plugin(), true), 0);
        assert_eq!((audio.count.unwrap())(p.plugin(), false), 0);
        let notes = p.extension::<clap_plugin_note_ports>(CLAP_EXT_NOTE_PORTS).unwrap();
        assert_eq!((notes.count.unwrap())(p.plugin(), true), 1);
        assert_eq!((notes.count.unwrap())(p.plugin(), false), 1);
        let mut info: clap_note_port_info = std::mem::zeroed();
        assert!((notes.get.unwrap())(p.plugin(), 0, true, &mut info));
        assert_eq!(info.id, 0);
        assert_eq!(info.supported_dialects, CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI);
        assert_eq!(info.preferred_dialect, CLAP_NOTE_DIALECT_CLAP);
        assert_eq!(CStr::from_ptr(info.name.as_ptr()), c"Input");
    }
    let params = p.params();
    unsafe {
        assert_eq!((params.count.unwrap())(p.plugin()), 1);
    }
    let mut pi: clap_param_info = unsafe { std::mem::zeroed() };
    unsafe {
        assert!((params.get_info.unwrap())(p.plugin(), 0, &mut pi));
    }
    assert_eq!(pi.id, 1);
    assert_eq!(pi.flags, CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED);
    assert_eq!(pi.min_value, -48.0);
    assert_eq!(pi.max_value, 48.0);
    assert_eq!(pi.default_value, 0.0);
    assert_eq!(unsafe { CStr::from_ptr(pi.name.as_ptr()) }, c"Transpose");
    assert!(params.text_to_value.is_none());
    let mut buf = [0x7f as c_char; 32];
    unsafe {
        assert!((params.value_to_text.unwrap())(p.plugin(), 1, 5.0, buf.as_mut_ptr(), buf.len() as u32));
        assert_eq!(CStr::from_ptr(buf.as_ptr()), c"+5 st");
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -48.0, 48.0] {
            buf.fill(0x7f as c_char);
            assert!((params.value_to_text.unwrap())(p.plugin(), 1, v, buf.as_mut_ptr(), buf.len() as u32));
            assert_eq!(&buf[..], expected_text(c"%+.0f st", v, buf.len()).as_slice());
        }
    }
    let _ = D;
}

fn check_delay_metadata<const D: bool>(p: &TestPlugin) {
    let desc = unsafe { &*(*p.plugin()).desc };
    assert_eq!(unsafe { CStr::from_ptr(desc.id) }, c"org.oscairn.midi-delay");
    assert_eq!(unsafe { CStr::from_ptr(desc.name) }, c"Oscairn MIDI Delay");
    let params = p.params();
    let mut pi: clap_param_info = unsafe { std::mem::zeroed() };
    unsafe {
        assert!((params.get_info.unwrap())(p.plugin(), 0, &mut pi));
    }
    assert_eq!(pi.id, 1);
    assert_eq!(pi.flags, CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED);
    assert_eq!(pi.min_value, 0.0);
    assert_eq!(pi.max_value, 2000.0);
    assert_eq!(pi.default_value, 250.0);
    assert_eq!(unsafe { CStr::from_ptr(pi.name.as_ptr()) }, c"Delay (ms)");
    let mut buf = [0x7f as c_char; 32];
    unsafe {
        assert!((params.value_to_text.unwrap())(p.plugin(), 1, 250.0, buf.as_mut_ptr(), buf.len() as u32));
        assert_eq!(CStr::from_ptr(buf.as_ptr()), c"250 ms");
        for v in [0.0, 2000.0, 12.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            buf.fill(0x7f as c_char);
            assert!((params.value_to_text.unwrap())(p.plugin(), 1, v, buf.as_mut_ptr(), buf.len() as u32));
            assert_eq!(&buf[..], expected_text(c"%.0f ms", v, buf.len()).as_slice());
        }
    }
    let _ = D;
}

#[test]
fn metadata_parameters_and_value_texts_match_the_cpp_plugin() {
    let t: TestPlugin = TestPlugin::new_direct::<false>();
    check_transpose_metadata::<false>(&t);
    let d: TestPlugin = TestPlugin::new_direct::<true>();
    check_delay_metadata::<true>(&d);
    // The exported binary is the mode the feature selects.
    let exported = TestPlugin::new_entry();
    let desc = unsafe { &*(*exported.plugin()).desc };
    let id = unsafe { CStr::from_ptr(desc.id) };
    if cfg!(feature = "delay") {
        assert_eq!(id, c"org.oscairn.midi-delay");
    } else {
        assert_eq!(id, c"org.oscairn.transpose");
    }
}

#[test]
fn transpose_processes_notes_midi_expressions_and_state() {
    let p: TestPlugin = TestPlugin::new_direct::<false>();
    assert!(p.activate(48000.0));
    // Transpose +12 via a parameter event, then a note at 60 -> output key 72, note id 0.
    let out = run(&p, 64, &[param(0, 12.0), note_on(1, 60)]);
    assert_eq!(out.status, CLAP_PROCESS_CONTINUE);
    assert_eq!(out.events.len(), 1);
    let n = out.events[0].raw.note();
    assert_eq!(n.header.type_, CLAP_EVENT_NOTE_ON);
    assert_eq!(n.header.time, 1);
    assert_eq!(n.key, 72);
    assert_eq!(n.note_id, 0);
    assert_eq!(n.channel, 0);
    // Parameter change while held: release still addresses key 72 and id 0.
    let out = run(&p, 64, &[param(0, -12.0), note_off(2, 60)]);
    assert_eq!(out.events.len(), 2);
    let off = out.events[0].raw.note();
    assert_eq!(off.header.type_, CLAP_EVENT_NOTE_OFF);
    assert_eq!(off.key, 72);
    assert_eq!(off.note_id, 0);
    let end = out.events[1].raw.note();
    assert_eq!(end.header.type_, CLAP_EVENT_NOTE_END);
    assert_eq!(end.key, 60); // the input address
    assert_eq!(end.note_id, 0);
    // Out-of-range suppression: 60 - 12 = 48 is fine; key 20 + 40 -> 60; key 100 + 40 -> suppressed.
    let out = run(&p, 64, &[param(0, 40.0), note_on(0, 100)]);
    assert_eq!(out.events.len(), 1);
    assert_eq!(out.events[0].raw.note().header.type_, CLAP_EVENT_NOTE_END);
    assert_eq!(out.events[0].raw.note().key, 100);
    // MIDI note on/off and pressure, repeated keys release in press order.
    let out = run(
        &p,
        64,
        &[param(0, 0.0), midi(0, [0x90, 60, 100]), midi(1, [0x90, 60, 110]), midi(2, [0xa0, 60, 64]), midi(3, [0x80, 60, 0]), midi(4, [0x80, 60, 0])],
    );
    let types: Vec<u16> = out.events.iter().map(|e| e.raw.header().type_).collect();
    assert_eq!(
        types,
        vec![
            CLAP_EVENT_NOTE_ON,
            CLAP_EVENT_NOTE_ON,
            CLAP_EVENT_NOTE_EXPRESSION,
            CLAP_EVENT_NOTE_EXPRESSION,
            CLAP_EVENT_NOTE_OFF,
            CLAP_EVENT_NOTE_END,
            CLAP_EVENT_NOTE_OFF,
            CLAP_EVENT_NOTE_END,
        ]
    );
    // The first note consumed id 0 and the suppressed note consumed none; next ids are 1 and 2.
    assert_eq!(out.events[0].raw.note().note_id, 1);
    assert_eq!(out.events[1].raw.note().note_id, 2);
    let e0 = out.events[2].raw.expression();
    let e1 = out.events[3].raw.expression();
    assert_eq!(e0.note_id, 1);
    assert_eq!(e1.note_id, 2);
    assert_eq!(e0.expression_id, CLAP_NOTE_EXPRESSION_PRESSURE);
    assert_eq!(e0.value, 64.0 / 127.0);
    assert_eq!(out.events[4].raw.note().note_id, 1); // repeated keys release in press order
    assert_eq!(out.events[4].raw.note().key, 60);
    assert_eq!(out.events[5].raw.note().note_id, -1); // NOTE_END returns the MIDI input address
    assert_eq!(out.events[5].raw.note().key, 60);
    assert_eq!(out.events[6].raw.note().note_id, 2);
    assert_eq!(out.events[7].raw.note().note_id, -1);
    // State bytes are the C++ OMFX blob and load back.
    let state = p.save().unwrap();
    assert_eq!(state, vec![b'O', b'M', b'F', b'X', 1, 0, 48, 0]); // value 0 stored as 0 - (-48)
    let q: TestPlugin = TestPlugin::new_direct::<false>();
    assert!(q.load(&[b'O', b'M', b'F', b'X', 1, 0, 48, 0])); // stored 48 -> minimum + 48 = 0
    assert_eq!(q.value(), 0.0);
}

#[test]
fn state_loads_the_cpp_blob_and_refuses_hostile_bytes() {
    let p: TestPlugin = TestPlugin::new_direct::<false>();
    assert_eq!(p.value(), 0.0);
    assert!(p.load(&[b'O', b'M', b'F', b'X', 1, 0, 12, 0])); // -48 + 12 = -36
    assert_eq!(p.value(), -36.0);
    assert!(p.load(&[b'O', b'M', b'F', b'X', 1, 0, 96, 0])); // -48 + 96 = 48
    assert_eq!(p.value(), 48.0);
    // Oversized: the C++ reads exactly eight bytes and ignores the rest.
    assert!(p.load(&[b'O', b'M', b'F', b'X', 1, 0, 24, 0, 1, 2, 3, 4]));
    assert_eq!(p.value(), -24.0);
    // Refusals leave the value alone.
    for bad in [
        vec![],
        vec![b'O', b'M', b'F', b'X', 1, 0, 24],
        vec![b'X', b'M', b'F', b'X', 1, 0, 24, 0],
        vec![b'O', b'M', b'F', b'X', 2, 0, 24, 0],
        vec![b'O', b'M', b'F', b'X', 1, 1, 24, 0],
        vec![b'O', b'M', b'F', b'X', 1, 0, 97, 0],
    ] {
        assert!(!p.load(&bad));
        assert_eq!(p.value(), -24.0);
    }
    let d: TestPlugin = TestPlugin::new_direct::<true>();
    assert_eq!(d.value(), 250.0);
    assert!(d.load(&[b'O', b'M', b'F', b'X', 1, 1, 0x2c, 0x01])); // 300
    assert_eq!(d.value(), 300.0);
    assert!(!d.load(&[b'O', b'M', b'F', b'X', 1, 1, 0xd1, 0x07])); // 2001
    assert_eq!(d.value(), 300.0);
}

#[test]
fn delay_timing_rounding_and_mode_changes_match_the_cpp_plugin() {
    let p: TestPlugin = TestPlugin::new_direct::<true>();
    assert!(p.activate(48000.0));
    // 250 ms at 48 kHz = 12000 samples: a note-on at frame 0 of a 64-frame block is still queued.
    let out = run(&p, 64, &[note_on(0, 60)]);
    assert!(out.events.is_empty());
    // Clock is 64 after the first block. Block 187 starts at 11968 and frame 32 is sample 12000.
    let mut delivered = None;
    for block in 1..=188 {
        let r = run(&p, 64, &[]);
        if let Some(e) = r.events.first() {
            delivered = Some((block, *e));
            break;
        }
    }
    let (block, e) = delivered.expect("delayed note-on delivered");
    assert_eq!(block, 187);
    assert_eq!(e.raw.note().header.type_, CLAP_EVENT_NOTE_ON);
    assert_eq!(e.raw.note().header.time, 32);
    assert_eq!(e.raw.note().key, 60);
    // Delay rounding at 44100: 5 ms -> llround(220.5) = 221 samples, delivered at frame 221 of the same block.
    let q: TestPlugin = TestPlugin::new_direct::<true>();
    assert!(q.activate(44100.0));
    let out = run(&q, 256, &[param(0, 5.0), note_on(0, 60)]);
    assert_eq!(out.events.len(), 1);
    assert_eq!(out.events[0].raw.note().header.type_, CLAP_EVENT_NOTE_ON);
    assert_eq!(out.events[0].raw.note().header.time, 221);
    assert_eq!(out.events[0].raw.note().key, 60);
    // Choke before a pending note-on is delivered cancels it and sends NOTE_END only.
    let r: TestPlugin = TestPlugin::new_direct::<true>();
    assert!(r.activate(48000.0));
    let out = run(&r, 64, &[note_on(0, 60), InputEntry::event(note_raw(CLAP_EVENT_NOTE_CHOKE, 1, 0, 0, 0, 60, 0.0))]);
    assert_eq!(out.events.len(), 1);
    assert_eq!(out.events[0].raw.note().header.type_, CLAP_EVENT_NOTE_END);
    // Transport playing -> stopped cancels queued events and chokes at sample 0 of the next block.
    let s: TestPlugin = TestPlugin::new_direct::<true>();
    assert!(s.activate(48000.0));
    let playing = transport(true, 120.0);
    let stopped = transport(false, 120.0);
    assert!(run_with(&s, 64, &[note_on(0, 60)], Some(&playing), usize::MAX, None).events.is_empty());
    let out = run_with(&s, 64, &[], Some(&stopped), usize::MAX, None);
    assert!(out.events.len() >= 18);
    assert_eq!(out.events[0].raw.note().header.type_, CLAP_EVENT_NOTE_CHOKE);
    assert_eq!(out.events[0].raw.note().header.time, 0);
}

#[test]
fn flush_updates_parameter_and_hostile_inputs_do_not_panic() {
    let p: TestPlugin = TestPlugin::new_direct::<false>();
    p.flush(&[param(0, 13.9), param(0, f64::NAN), InputEntry::null()]);
    assert_eq!(p.value(), 13.0); // C++ clamps double then truncates to int
    p.flush(&[param(0, -0.5)]);
    assert_eq!(p.value(), 0.0);
    // Audio buffers are untouched, and 250 generated hostile inputs do not panic.
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for case in 0..250 {
        let q = if case % 2 == 0 { TestPlugin::new_direct::<false>() } else { TestPlugin::new_direct::<true>() };
        let _ = q.activate([44100.0, 48000.0, 96000.0][case % 3]);
        for _ in 0..3 {
            let frames = (next() % 80) as u32;
            let mut entries = Vec::new();
            let count = (next() % 8) as usize;
            for _ in 0..count {
                let time = (next() % (u64::from(frames) + 2)) as u32;
                match next() % 8 {
                    0 => entries.push(InputEntry::null()),
                    1 => entries.push(InputEntry::event(note_raw(
                        [CLAP_EVENT_NOTE_ON, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_CHOKE][(next() % 3) as usize],
                        time,
                        (next() % 5) as i32 - 1,
                        (next() % 4) as i16 - 2,
                        (next() % 20) as i16 - 2,
                        (next() % 132) as i16 - 2,
                        [0.0, 0.5, -1.0, f64::NAN, f64::INFINITY][(next() % 5) as usize],
                    ))),
                    2 => entries.push(param(time, [f64::NAN, f64::INFINITY, -1e9, 1e9, -0.5, 2000.5, 48.5][(next() % 7) as usize])),
                    3 => {
                        entries.push(InputEntry::event(midi_raw(time, [(next() % 256) as u8, (next() % 256) as u8, (next() % 256) as u8], (next() % 2) as u16)))
                    }
                    4 => entries.push(InputEntry::event(expression_raw(
                        time,
                        6,
                        (next() % 4) as i16 - 2,
                        (next() % 20) as i16 - 2,
                        (next() % 132) as i16 - 2,
                        f64::NAN,
                    ))),
                    5 => {
                        let mut raw = RawEvent::zero();
                        let h = header(time, 99, 32, 0, 0);
                        unsafe { ptr::write_unaligned(raw.bytes.as_mut_ptr().cast::<clap_event_header>(), h) };
                        entries.push(InputEntry::event(raw));
                    }
                    6 => entries.push(InputEntry::event(note_raw(CLAP_EVENT_NOTE_ON, time, 0, 0, 0, 60, 0.8))),
                    _ => entries.push(InputEntry::event(midi_raw(time, [0x90, 60, 100], 0))),
                }
            }
            let mut inputs = vec![vec![0.25f32; frames as usize]; 2];
            let mut outputs = vec![vec![0.5f32; frames as usize]; 2];
            let before_in = inputs.clone();
            let before_out = outputs.clone();
            let _ = run_with(&q, frames, &entries, None, usize::MAX, Some((&mut inputs, &mut outputs)));
            assert_eq!(inputs, before_in);
            assert_eq!(outputs, before_out);
        }
    }
}

#[test]
fn processing_allocates_nothing() {
    for delay in [false, true] {
        let p = if delay { TestPlugin::new_direct::<true>() } else { TestPlugin::new_direct::<false>() };
        assert!(p.activate(48000.0));
        let entries = vec![
            param(0, 12.0),
            note_on(1, 60),
            note_off(2, 60),
            midi(3, [0x90, 64, 100]),
            midi(4, [0x80, 64, 0]),
            midi(5, [0xb0, 64, 127]),
            midi(6, [0xb0, 64, 0]),
            InputEntry::event(expression_raw(7, 6, 0, 0, 60, 0.5)),
        ];
        let mut input = InputBuf { entries };
        let mut output = OutputBuf::new();
        let in_list = clap_input_events { ctx: (&mut input as *mut InputBuf).cast(), size: Some(in_size), get: Some(in_get) };
        let out_list = clap_output_events { ctx: (&mut output as *mut OutputBuf).cast(), try_push: Some(out_push) };
        let mut t = transport(true, 120.0);
        let pr = clap_process {
            steady_time: 0,
            frames_count: 64,
            transport: &mut t,
            audio_inputs: null(),
            audio_outputs: null_mut(),
            audio_inputs_count: 0,
            audio_outputs_count: 0,
            in_events: &in_list,
            out_events: &out_list,
        };
        ALLOCATIONS.with(|n| n.set(0));
        COUNTING.with(|c| c.set(true));
        let status = p.process_raw(&pr);
        COUNTING.with(|c| c.set(false));
        assert_eq!(status, CLAP_PROCESS_CONTINUE);
        let allocs = ALLOCATIONS.with(Cell::get);
        assert_eq!(allocs, 0, "allocations in {} mode: {allocs}", if delay { "delay" } else { "transpose" });
    }
}

#[test]
fn sustain_threshold_64_and_poly_pressure_key_match_the_cpp_plugin() {
    let t: TestPlugin = TestPlugin::new_direct::<false>();
    assert!(t.activate(48000.0));
    // Sustain value exactly 64 holds the release; 63 releases it.
    let out = run(&t, 64, &[midi(0, [0x90, 60, 100]), midi(0, [0xb0, 64, 64]), midi(0, [0x80, 60, 0]), midi(0, [0xb0, 64, 63])]);
    let types: Vec<u16> = out.events.iter().map(|e| e.raw.header().type_).collect();
    assert_eq!(types, vec![CLAP_EVENT_NOTE_ON, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_END]);
    // Two keys on one channel: poly pressure 0xa0 addresses only the key it names.
    let t: TestPlugin = TestPlugin::new_direct::<false>();
    assert!(t.activate(48000.0));
    let out = run(&t, 64, &[midi(0, [0x90, 60, 100]), midi(0, [0x90, 64, 100]), midi(0, [0xa0, 60, 64]), midi(0, [0x80, 60, 0]), midi(0, [0x80, 64, 0])]);
    let expressions: Vec<_> = out.events.iter().filter(|e| e.raw.header().type_ == CLAP_EVENT_NOTE_EXPRESSION).collect();
    assert_eq!(expressions.len(), 1);
    let e = expressions[0].raw.expression();
    assert_eq!(e.note_id, 0); // the first voice is key 60; key 64 is voice 1
    assert_eq!(e.key, 60);
    assert_eq!(e.value, 64.0 / 127.0);
    // The delay mode's 0 ms queue path keeps the same sustain and key rules.
    let d: TestPlugin = TestPlugin::new_direct::<true>();
    assert!(d.activate(48000.0));
    let out = run(&d, 64, &[param(0, 0.0), midi(0, [0x90, 60, 100]), midi(0, [0xb0, 64, 64]), midi(0, [0x80, 60, 0]), midi(0, [0xb0, 64, 63])]);
    let types: Vec<u16> = out.events.iter().map(|e| e.raw.header().type_).collect();
    assert_eq!(types, vec![CLAP_EVENT_NOTE_ON, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_END]);
    let out = run(&d, 64, &[midi(0, [0x90, 60, 100]), midi(0, [0x90, 64, 100]), midi(0, [0xa0, 60, 64]), midi(0, [0x80, 60, 0]), midi(0, [0x80, 64, 0])]);
    let expressions: Vec<_> = out.events.iter().filter(|e| e.raw.header().type_ == CLAP_EVENT_NOTE_EXPRESSION).collect();
    assert_eq!(expressions.len(), 1);
    assert_eq!(expressions[0].raw.expression().key, 60);
}

#[test]
fn delay_changes_wait_for_held_and_queued_notes() {
    let p: TestPlugin = TestPlugin::new_direct::<true>();
    assert!(p.activate(48000.0));
    // Block 0: 5 ms applies while idle; the note is then held and queued. A change to 100 ms while the
    // stream is busy must not apply, so the release and the next note keep 5 ms (240 samples).
    let out = run(&p, 64, &[param(0, 5.0), note_on(0, 60), param(1, 100.0), note_off(2, 60), note_on(3, 62)]);
    assert!(out.events.is_empty());
    // Block 1 starts at sample 64; its note-off is scheduled at 64 + 0 + 240 = 304.
    let out = run(&p, 64, &[note_off(0, 62)]);
    assert!(out.events.is_empty());
    let mut events = Vec::new();
    for block in 2..12u64 {
        let r = run(&p, 64, &[]);
        for e in r.events {
            let h = e.raw.header();
            events.push((block * 64 + u64::from(h.time), h.type_));
        }
    }
    assert_eq!(
        events,
        vec![
            (240, CLAP_EVENT_NOTE_ON),
            (242, CLAP_EVENT_NOTE_OFF),
            (242, CLAP_EVENT_NOTE_END),
            (243, CLAP_EVENT_NOTE_ON),
            (304, CLAP_EVENT_NOTE_OFF),
            (304, CLAP_EVENT_NOTE_END),
        ]
    );
    // After block 11 the clock is 768 and the stream is idle; a 10 ms change now applies to the next note.
    let out = run(&p, 1024, &[param(0, 10.0), note_on(0, 64), note_off(0, 64)]);
    let got: Vec<(u32, u16)> = out.events.iter().map(|e| (e.raw.header().time, e.raw.header().type_)).collect();
    assert_eq!(got, vec![(480, CLAP_EVENT_NOTE_ON), (480, CLAP_EVENT_NOTE_OFF), (480, CLAP_EVENT_NOTE_END)]);
}

#[test]
fn exported_entry_factory_and_state_streams_match_the_selected_mode() {
    let p = TestPlugin::new_entry();
    let desc = unsafe { &*(*p.plugin()).desc };
    assert_eq!(unsafe { CStr::from_ptr(desc.version) }, c"0.1.1");
    assert_eq!(unsafe { CStr::from_ptr(desc.vendor) }, c"Oscairn");
    let saved = p.save().expect("save");
    assert_eq!(saved.len(), 8);
    assert_eq!(&saved[0..4], b"OMFX");
    assert_eq!(saved[4], 1);
    let q = TestPlugin::new_entry();
    assert!(q.load(&saved));
    assert_eq!(q.value(), p.value());
    let _ = clap_version { major: 1, minor: 2, revision: 10 };
    let _: &clap_plugin_entry = &clap_entry;
    let _: *const clap_plugin = p.plugin();
}

#[test]
fn a_rate_out_of_range_is_refused_and_leaves_the_last_one() {
    let d: TestPlugin = TestPlugin::new_direct::<true>();
    assert!(d.activate(48000.0));
    for bad in [0.5, 768_001.0, f64::NAN, f64::INFINITY] {
        assert!(!d.activate(bad), "{bad}");
    }
    // 1 ms at the 48 kHz it kept is 48 samples.
    let out = run(&d, 64, &[param(0, 1.0), note_on(0, 60)]);
    let on: Vec<u32> = out.events.iter().filter(|e| e.raw.header().type_ == CLAP_EVENT_NOTE_ON).map(|e| e.raw.header().time).collect();
    assert_eq!(on, vec![48]);
}

#[test]
fn a_non_finite_expression_is_dropped() {
    for delayed in [false, true] {
        let t = if delayed { TestPlugin::new_direct::<true>() } else { TestPlugin::new_direct::<false>() };
        assert!(t.activate(48000.0));
        let mut entries = if delayed { vec![param(0, 0.0)] } else { vec![] };
        entries.push(note_on(0, 60));
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            entries.push(InputEntry::event(expression_raw(1, CLAP_NOTE_EXPRESSION_PRESSURE, 0, 0, 60, bad)));
        }
        entries.push(InputEntry::event(expression_raw(2, CLAP_NOTE_EXPRESSION_PRESSURE, 0, 0, 60, 0.5)));
        let out = run(&t, 64, &entries);
        let values: Vec<f64> = out.events.iter().filter(|e| e.raw.header().type_ == CLAP_EVENT_NOTE_EXPRESSION).map(|e| e.raw.expression().value).collect();
        assert_eq!(values, vec![0.5], "delayed {delayed}");
    }
}
