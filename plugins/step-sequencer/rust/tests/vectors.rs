// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sequencer held to the C++ plugin it replaced (#441): tests/vectors.txt is what that plugin answered to the same
//! calls. First everything it says of itself, as text; then a line for each of 600 seeded random runs, a hash of every
//! output event's bytes, every status and every read-only value. A run's blocks have moving, stopped, jumping and
//! malformed transports, parameter events in and out of order, malformed events, and a host that refuses some output.
//! No process call may allocate.
//!
//! The C++ source is plugins/step-sequencer at 6d7952a5e, recorded from a build with -ffp-contract=off: Rust does not
//! fuse a multiply and an add. For a reviewed change of behavior, record from the new plugin:
//!   OSCAIRN_SEQUENCER_RECORD=<plugin.clap> cargo test --release --test vectors
use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::clap_sys::events::*;
use oscairn_plugin::clap_sys::ext::event_registry::*;
use oscairn_plugin::clap_sys::ext::note_ports::*;
use oscairn_plugin::clap_sys::ext::params::*;
use oscairn_plugin::clap_sys::factory::plugin_factory::*;
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::plugin::clap_plugin;
use oscairn_plugin::clap_sys::process::*;
use oscairn_plugin::{sys, CLAP_VERSION};
use oscairn_step_sequencer::params::{self, StepKind, COUNT, TRACKS};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CStr, CString};
use std::fmt::Write;
use std::mem::size_of;
use std::ptr::{from_ref, null, null_mut};

struct Counting;
thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u32> = const { Cell::new(0) };
}
// SAFETY: System's allocator with a thread-local count beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        // SAFETY: the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: the caller's pointer, from alloc.
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const LOCK_SPACE: u16 = 77;

/// xorshift64*.
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }
    fn one_in(&mut self, n: u32) -> bool {
        self.below(n) == 0
    }
    fn of<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u32) as usize]
    }
    fn unit(&mut self) -> f64 {
        f64::from(self.below(1 << 24)) / f64::from(1 << 24)
    }
}

/// What a run gave: a hash (FNV-1a) of all of it, and how much of each kind.
#[derive(Default)]
struct Heard {
    hash: u64,
    on: u32,
    off: u32,
    locks: u32,
    values: u32,
    refused: u32,
    errors: u32,
}
impl Heard {
    fn add(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.hash = (self.hash ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
        }
    }
}

struct Output {
    heard: Heard,
    refuse: Random,
    /// One event in this many is refused; 0: none.
    refuse_one_in: u32,
}

unsafe extern "C" fn push(list: *const clap_output_events, event: *const clap_event_header) -> bool {
    // SAFETY: our list, its ctx a RefCell<Output>; the plugin's event, whole as its header says.
    let (mut o, h, bytes) =
        unsafe { ((*(*list).ctx.cast::<RefCell<Output>>()).borrow_mut(), &*event, std::slice::from_raw_parts(event.cast::<u8>(), (*event).size as usize)) };
    let o = &mut *o;
    o.heard.add(bytes);
    if o.refuse_one_in != 0 && o.refuse.one_in(o.refuse_one_in) {
        o.heard.refused += 1;
        return false;
    }
    *match (h.space_id, h.type_) {
        (LOCK_SPACE, 0) => &mut o.heard.locks,
        (CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_ON) => &mut o.heard.on,
        (CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_OFF) => &mut o.heard.off,
        (CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE) => &mut o.heard.values,
        other => panic!("an event of no kind it sends: {other:?}"),
    } += 1;
    true
}

/// An input event, or a null one.
type In = Option<clap_event_param_value>;

unsafe extern "C" fn list_size(l: *const clap_input_events) -> u32 {
    // SAFETY: our list, its ctx a Vec<In>.
    unsafe { (*(*l).ctx.cast::<Vec<In>>()).len() as u32 }
}
unsafe extern "C" fn list_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    // SAFETY: as list_size; a place the plugin was told of.
    unsafe { (&(*(*l).ctx.cast::<Vec<In>>()))[i as usize].as_ref().map_or(null(), |e| from_ref(e).cast()) }
}
fn input(events: &Vec<In>) -> clap_input_events {
    clap_input_events { ctx: from_ref(events).cast_mut().cast(), size: Some(list_size), get: Some(list_get) }
}

unsafe extern "C" fn query(_: *const clap_host, name: *const c_char, id: *mut u16) -> bool {
    // SAFETY: the plugin's name and out value.
    unsafe {
        assert_eq!(CStr::from_ptr(name).to_bytes_with_nul(), sys::OSCAIRN_EVENT_SPACE_PARAM_TARGET);
        *id = LOCK_SPACE;
    }
    true
}
static REGISTRY: clap_host_event_registry = clap_host_event_registry { query: Some(query) };
unsafe extern "C" fn with_registry(_: *const clap_host, id: *const c_char) -> *const c_void {
    // SAFETY: the plugin's NUL-terminated id.
    if unsafe { CStr::from_ptr(id) } == CLAP_EXT_EVENT_REGISTRY {
        from_ref(&REGISTRY).cast()
    } else {
        null()
    }
}
unsafe extern "C" fn without_registry(_: *const clap_host, _: *const c_char) -> *const c_void {
    null()
}
unsafe extern "C" fn request(_: *const clap_host) {}

fn host(registry: bool) -> clap_host {
    clap_host {
        clap_version: CLAP_VERSION,
        host_data: null_mut(),
        name: c"vectors".as_ptr(),
        vendor: c"".as_ptr(),
        url: c"".as_ptr(),
        version: c"0".as_ptr(),
        get_extension: Some(if registry { with_registry } else { without_registry }),
        request_restart: Some(request),
        request_process: Some(request),
        request_callback: Some(request),
    }
}

fn parameter(id: u32, value: f64, time: u32) -> clap_event_param_value {
    clap_event_param_value {
        header: clap_event_header {
            size: size_of::<clap_event_param_value>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: id,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    }
}

/// A parameter edit as a user or a hostile host may send it.
fn edit(r: &mut Random, time: u32) -> In {
    let (p, t, i) = (r.below(2), r.below(TRACKS), r.below(16));
    let (id, value) = match r.below(9) {
        0 | 1 => (params::REQUESTED_PATTERN, f64::from(r.below(2))),
        2 => (params::channel(t), f64::from(r.below(16))),
        3 => (params::mute(t), f64::from(r.below(3) / 2)),
        4 => (params::lock_scope(t), f64::from(r.below(2))),
        5 => (params::length(p, t), f64::from(r.below(18))),
        6 => (params::step(p, t, StepKind::On, i), f64::from(r.below(3).min(1))),
        7 => (params::step(p, t, StepKind::Note, i), r.unit() * 130.0),
        _ => (params::step(p, t, StepKind::Lock, i), r.unit() * 1.1),
    };
    let mut e = parameter(id, value, time);
    match r.below(60) {
        0 => return None,
        1 => e.value = r.of(&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0, -1e300, 1e300, 0.5, 1.5, -0.4]),
        2 => e.param_id = r.below(40_000),
        3 => e.param_id = r.of(&[params::ACTIVE_PATTERN, params::playhead(0), params::playhead(1), 0, u32::MAX]),
        4 => e.header.space_id = LOCK_SPACE,
        5 => e.header.type_ = r.of(&[CLAP_EVENT_PARAM_MOD, CLAP_EVENT_NOTE_ON, 999]),
        6 => e.header.size -= 8,
        7 => match r.below(4) {
            0 => e.note_id = 3,
            1 => e.port_index = 0,
            2 => e.channel = 0,
            _ => e.key = 60,
        },
        _ => {}
    }
    Some(e)
}

/// One plugin, from its factory.
struct Loaded {
    factory: *const clap_plugin_factory,
    entry: *const clap_plugin_entry,
}

impl Loaded {
    fn new(entry: *const clap_plugin_entry) -> Loaded {
        // SAFETY: the plugin's entry, called as CLAP orders it.
        unsafe {
            assert!((*entry).init.unwrap()(c"".as_ptr()));
            let get = (*entry).get_factory.unwrap();
            assert!(get(c"clap.no-such-factory".as_ptr()).is_null());
            Loaded { factory: get(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast(), entry }
        }
    }

    fn plugin<'a>(&self, host: &'a clap_host) -> &'a clap_plugin {
        // SAFETY: as above; the plugin lives until the test destroys it.
        unsafe {
            let p = (*self.factory).create_plugin.unwrap()(self.factory, host, c"org.oscairn.step-sequencer".as_ptr());
            assert!((*p).init.unwrap()(p));
            &*p
        }
    }

    /// Everything the plugin says of itself.
    fn describe(&self) -> String {
        let mut o = String::new();
        let host = host(true);
        let p = self.plugin(&host);
        // SAFETY: the plugin's own tables and texts, on this one thread, with our buffers' true sizes.
        unsafe {
            let text = |t: *const c_char| CStr::from_ptr(t).to_str().unwrap().to_owned();
            let version = |v: oscairn_plugin::clap_sys::version::clap_version| format!("{}.{}.{}", v.major, v.minor, v.revision);
            let f = &*self.factory;
            assert_eq!(f.get_plugin_count.unwrap()(f), 1);
            assert!(f.get_plugin_descriptor.unwrap()(f, 1).is_null());
            assert!(f.create_plugin.unwrap()(f, &host, c"org.oscairn.other".as_ptr()).is_null());
            let d = f.get_plugin_descriptor.unwrap()(f, 0);
            assert_eq!(d, p.desc);
            let d = &*d;
            writeln!(o, "entry {} descriptor {}", version((*self.entry).clap_version), version(d.clap_version)).unwrap();
            for t in [d.id, d.name, d.vendor, d.url, d.manual_url, d.support_url, d.version, d.description] {
                writeln!(o, "  {:?}", text(t)).unwrap();
            }
            for feature in (0..).map(|i| *d.features.add(i)).take_while(|t| !t.is_null()) {
                writeln!(o, "  feature {:?}", text(feature)).unwrap();
            }
            for id in [
                c"clap.note-ports",
                c"clap.params",
                c"oscairn.param-target-lanes/draft",
                c"clap.state",
                c"clap.audio-ports",
                c"clap.latency",
                c"clap.tail",
                c"clap.preset-load/2",
                c"clap.render",
                c"oscairn.ui/draft",
                c"oscairn.memory/draft-1",
                c"clap.gui",
                c"",
            ] {
                writeln!(o, "extension {id:?} {}", !p.get_extension.unwrap()(p, id.as_ptr()).is_null()).unwrap();
            }

            let ports = &*p.get_extension.unwrap()(p, CLAP_EXT_NOTE_PORTS.as_ptr()).cast::<clap_plugin_note_ports>();
            for input in [true, false] {
                writeln!(o, "note ports input={input} {}", ports.count.unwrap()(p, input)).unwrap();
                for index in 0..2 {
                    let mut info = std::mem::zeroed::<clap_note_port_info>();
                    if ports.get.unwrap()(p, index, input, &mut info) {
                        let name = text(info.name.as_ptr());
                        writeln!(o, "  {index} id={} {}/{} {name:?}", info.id, info.supported_dialects, info.preferred_dialect).unwrap();
                    }
                }
            }
            let lanes = &*p.get_extension.unwrap()(p, sys::OSCAIRN_EXT_PARAM_TARGET_LANES.as_ptr().cast()).cast::<sys::oscairn_plugin_param_target_lanes>();
            writeln!(o, "lanes {}", lanes.count.unwrap()(p)).unwrap();
            for index in 0..3 {
                let mut info = sys::oscairn_param_target_lane_info::default();
                if lanes.get.unwrap()(p, index, &mut info) {
                    writeln!(o, "  {index} lane={} {:?}", info.lane, text(info.name.as_ptr())).unwrap();
                }
            }

            let ext = &*p.get_extension.unwrap()(p, CLAP_EXT_PARAMS.as_ptr()).cast::<clap_plugin_params>();
            let count = ext.count.unwrap()(p);
            writeln!(o, "params {count}").unwrap();
            let mut ids = Vec::new();
            for index in 0..count + 2 {
                let mut i = std::mem::MaybeUninit::<clap_param_info>::zeroed();
                i.as_mut_ptr().cast::<u8>().write_bytes(0xa5, size_of::<clap_param_info>());
                if !ext.get_info.unwrap()(p, index, i.as_mut_ptr()) {
                    writeln!(o, "  {index} none").unwrap();
                    continue;
                }
                let i = i.assume_init();
                let mut value = 0.0;
                assert!(ext.get_value.unwrap()(p, i.id, &mut value));
                let (module, name) = (text(i.module.as_ptr()), text(i.name.as_ptr()));
                assert!(i.cookie.is_null());
                let tail = |s: &[c_char], text: &str| s[text.len()..].iter().all(|c| *c == 0);
                assert!(tail(&i.module, &module) && tail(&i.name, &name), "the rest of a text's room is zero");
                writeln!(
                    o,
                    "  {index} {} flags={:x} {module:?} {name:?} {:?}..{:?} {:?} now {value:?}",
                    i.id, i.flags, i.min_value, i.max_value, i.default_value
                )
                .unwrap();
                ids.push(i.id);
            }
            ids.extend([0, 3, 14, 49, 116, 400, 2050, 20050, u32::MAX]);
            let mut value = 0.0;
            for &id in &ids[count as usize..] {
                assert!(!ext.get_value.unwrap()(p, id, &mut value));
            }
            // One of each kind, and ids there are not.
            for id in [1, 2, 10, 20, 11, 12, 23, 50, 11050, 100, 215, 300, 11315, 0, 14, 116, u32::MAX] {
                write!(o, "text {id}").unwrap();
                for value in
                    [0.0, -0.0, 0.004, 0.005, 0.015, 0.45, 0.5, 1.0, 1.5, 2.5, 14.0, 127.0, -1.0, -0.3, 1e20, 1e300, f64::INFINITY, f64::NEG_INFINITY, f64::NAN]
                {
                    for size in [256, 3, 1, 0] {
                        let mut buffer = [b'#' as c_char; 512];
                        let ok = ext.value_to_text.unwrap()(p, id, value, buffer.as_mut_ptr(), size);
                        if size == 256 {
                            let shown = if ok { text(buffer.as_ptr()) } else { "refused".into() };
                            // 1e300's whole digits are cut at the buffer's end: their length says enough.
                            write!(o, " {}", if shown.len() > 40 { format!("{}..{}", &shown[..20], shown.len()) } else { shown }).unwrap();
                        } else {
                            let end = buffer.iter().position(|c| *c == b'#' as c_char).unwrap();
                            assert!(end <= size as usize && (!ok || size == 0 || buffer[end - 1] == 0));
                        }
                    }
                }
                writeln!(o).unwrap();
                write!(o, "value {id}").unwrap();
                for t in [
                    "A",
                    "B",
                    "a",
                    "AB",
                    "",
                    " ",
                    "0",
                    "1",
                    "-0",
                    "2",
                    "7.5",
                    "0.5",
                    "50%",
                    "33.3 %",
                    " \t12",
                    "+3",
                    "1e2",
                    "1e400",
                    "-1e400",
                    "1e-400",
                    "0x10",
                    "0x1p3",
                    "inf",
                    "nan",
                    "12abc",
                    ".5",
                    "5.",
                    "-",
                    "1e",
                    "128",
                    "99999999999999999999",
                ] {
                    let t = CString::new(t).unwrap();
                    let mut value = 0.0f64;
                    if ext.text_to_value.unwrap()(p, id, t.as_ptr(), &mut value) {
                        write!(o, " {value:?}").unwrap();
                    } else {
                        write!(o, " refused").unwrap();
                    }
                }
                writeln!(o).unwrap();
            }
            for rate in [f64::NAN, f64::INFINITY, -48000.0, 0.0, 7999.9, 8000.0, 192000.0] {
                writeln!(o, "activate {rate:?} {}", p.activate.unwrap()(p, rate, 1, 512)).unwrap();
            }
            p.destroy.unwrap()(p);
        }
        o
    }

    fn run(&self, seed: u32) -> String {
        let r = &mut Random(u64::from(seed) * 0x9E37_79B9 + 1);
        let host = host(!seed.is_multiple_of(5));
        let output = RefCell::new(Output {
            heard: Heard { hash: 0xcbf2_9ce4_8422_2325, ..Heard::default() },
            refuse: Random(u64::from(seed) + 99),
            refuse_one_in: [0, 0, 0, 40, 7, 2][seed as usize % 6],
        });
        let out = clap_output_events { ctx: from_ref(&output).cast_mut().cast(), try_push: Some(push) };
        // Every third run is as a host plays: its transport only runs, stops and seeks.
        let hostile = !seed.is_multiple_of(3);
        let mut rate = r.of(&[44100.0, 48000.0, 96000.0, 8000.0]);
        let mut tempo = r.of(&[120.0, 90.0, 133.7, 300.0, 999.0]);
        let signature = |r: &mut Random| r.of(&[(4u16, 4u16), (3, 4), (6, 8), (7, 8), (5, 16), (4, 3), (5, 6), (1, 1)]);
        let (mut beat, mut bar) = (0.0f64, signature(r));
        let mut playing = true;
        // SAFETY: the plugin's own tables, called on this one thread as CLAP orders them, on lists that outlive each call.
        unsafe {
            let p = self.plugin(&host);
            let ext = &*p.get_extension.unwrap()(p, CLAP_EXT_PARAMS.as_ptr()).cast::<clap_plugin_params>();
            assert!(p.activate.unwrap()(p, rate, 1, 8192));
            assert!(p.start_processing.unwrap()(p));
            // The second track plays in most runs.
            let first: Vec<In> = if r.one_in(4) { vec![] } else { vec![Some(parameter(params::mute(1), 0.0, 0))] };
            ext.flush.unwrap()(p, &input(&first), &out);
            for _ in 0..250 {
                let dense = r.one_in(500);
                let frames = if dense { 8192 } else { r.of(&[0, 1, 37, 64, 128, 128, 512, 512, 1024, 4096]) };
                let mut events: Vec<In> = if dense {
                    (0..5000).map(|t| Some(parameter(params::step(1, 1, StepKind::Lock, 3), 0.5, t))).collect()
                } else {
                    let count = r.of(&[0, 0, 0, 1, 1, 2, 5, 20]);
                    (0..count)
                        .map(|_| {
                            let time = r.below(frames + 1);
                            edit(r, time)
                        })
                        .collect()
                };
                if !(hostile && r.one_in(4)) {
                    events.sort_by_key(|e| e.map_or(0, |e| e.header.time));
                } else if let Some(Some(e)) = events.last_mut() {
                    e.header.time = r.of(&[0, frames, frames + 1, u32::MAX]);
                }

                match r.below(60) {
                    0 | 1 => playing = !playing,
                    2 => beat = f64::from(r.below(640)) / 16.0,
                    3 => beat += 0.3,
                    4 => tempo = r.of(&[1.0, 60.0, 120.0, 174.0, 1000.0]),
                    5 => bar = signature(r),
                    6 => p.reset.unwrap()(p),
                    7 => {
                        p.stop_processing.unwrap()(p);
                        p.deactivate.unwrap()(p);
                        rate = r.of(&[44100.0, 48000.0, 192000.0]);
                        assert!(p.activate.unwrap()(p, rate, 1, 8192));
                        assert!(p.start_processing.unwrap()(p));
                    }
                    8 => {
                        let edits: Vec<In> = (0..5).map(|time| edit(r, time)).collect();
                        ext.flush.unwrap()(p, &input(&edits), &out);
                    }
                    _ => {}
                }
                let bar_beats = f64::from(bar.0) * 4.0 / f64::from(bar.1);
                if r.one_in(40) {
                    // A request at a bar's start that the fixed-point beat is just past.
                    beat = f64::from(r.below(8)) * bar_beats + 1.0 / (1i64 << 31) as f64;
                    events.insert(0, Some(parameter(params::REQUESTED_PATTERN, f64::from(r.below(2)), 0)));
                }
                let fixed = |beats: f64| (beats * (1i64 << 31) as f64) as i64;
                let mut t = clap_event_transport {
                    header: clap_event_header {
                        size: size_of::<clap_event_transport>() as u32,
                        time: 0,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        type_: CLAP_EVENT_TRANSPORT,
                        flags: 0,
                    },
                    flags: CLAP_TRANSPORT_HAS_TEMPO
                        | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
                        | CLAP_TRANSPORT_HAS_TIME_SIGNATURE
                        | if playing { CLAP_TRANSPORT_IS_PLAYING } else { 0 },
                    song_pos_beats: fixed(beat),
                    song_pos_seconds: 0,
                    tempo,
                    tempo_inc: 0.0,
                    loop_start_beats: 0,
                    loop_end_beats: 0,
                    loop_start_seconds: 0,
                    loop_end_seconds: 0,
                    bar_start: fixed((beat / bar_beats).floor() * bar_beats),
                    bar_number: 0,
                    tsig_num: bar.0,
                    tsig_denom: bar.1,
                };
                let mut absent = false;
                if hostile {
                    match r.below(80) {
                        0 => absent = true,
                        1 => t.flags &= !r.of(&[CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_TIME_SIGNATURE]),
                        2 => t.tempo = r.of(&[0.0, 0.99, 1000.1, -120.0, f64::NAN, f64::INFINITY]),
                        3 => (t.tsig_num, t.tsig_denom) = r.of(&[(0, 4), (4, 0), (65535, 1), (1, 65535)]),
                        4 => t.song_pos_beats = r.of(&[i64::MIN, i64::MAX, -1, -(1i64 << 33)]),
                        5 => t.bar_start = r.of(&[i64::MIN, i64::MAX, -1, fixed(beat) + (1 << 33)]),
                        _ => {}
                    }
                }
                let list = input(&events);
                let block = clap_process {
                    steady_time: -1,
                    frames_count: frames,
                    transport: if absent { null() } else { &t },
                    audio_inputs: null(),
                    audio_outputs: null_mut(),
                    audio_inputs_count: 0,
                    audio_outputs_count: 0,
                    in_events: if hostile && events.is_empty() && r.one_in(3) { null() } else { &list },
                    out_events: &out,
                };
                COUNTING.with(|c| c.set(true));
                let status = p.process.unwrap()(p, &block);
                COUNTING.with(|c| c.set(false));
                if playing {
                    beat += f64::from(frames) * tempo / (60.0 * rate);
                }

                let heard = &mut output.borrow_mut().heard;
                heard.errors += u32::from(status == CLAP_PROCESS_ERROR);
                heard.add(&status.to_le_bytes());
                for id in [params::ACTIVE_PATTERN, params::playhead(0), params::playhead(1)] {
                    let mut value = 0.0f64;
                    assert!(ext.get_value.unwrap()(p, id, &mut value));
                    heard.add(&value.to_bits().to_le_bytes());
                }
            }
            for index in 0..COUNT {
                let mut value = 0.0f64;
                assert!(ext.get_value.unwrap()(p, params::id(index), &mut value));
                output.borrow_mut().heard.add(&value.to_bits().to_le_bytes());
            }
            p.stop_processing.unwrap()(p);
            p.deactivate.unwrap()(p);
            p.destroy.unwrap()(p);
        }
        let h = &output.borrow().heard;
        format!("run {seed} {:016x} on={} off={} locks={} values={} refused={} errors={}\n", h.hash, h.on, h.off, h.locks, h.values, h.refused, h.errors)
    }

    fn vectors(&self) -> String {
        self.describe() + &(0..600).map(|seed| self.run(seed)).collect::<String>()
    }
}

#[cfg(unix)]
fn open(path: &str) -> *const clap_plugin_entry {
    extern "C" {
        fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(library: *mut c_void, name: *const c_char) -> *const c_void;
    }
    let file = CString::new(path).unwrap();
    // SAFETY: the plugin the caller names, kept loaded; 2 is RTLD_NOW.
    unsafe {
        let library = dlopen(file.as_ptr(), 2);
        assert!(!library.is_null(), "{path} does not load");
        dlsym(library, c"clap_entry".as_ptr()).cast()
    }
}

#[test]
fn answers_as_the_cpp_plugin_did() {
    #[cfg(unix)]
    if let Ok(plugin) = std::env::var("OSCAIRN_SEQUENCER_RECORD") {
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors.txt"), Loaded::new(open(&plugin)).vectors()).unwrap();
        return;
    }
    let ours = Loaded::new(&oscairn_step_sequencer::clap_entry).vectors();
    assert_eq!(ALLOCATIONS.with(Cell::get), 0, "process allocated");
    let recorded = include_str!("vectors.txt");
    let differing: Vec<_> = ours.lines().zip(recorded.lines()).filter(|(a, b)| a != b).collect();
    for (a, b) in differing.iter().take(10) {
        eprintln!("now      {a}\nrecorded {b}");
    }
    assert!(differing.is_empty() && ours.lines().count() == recorded.lines().count(), "{} lines differ", differing.len());
}
