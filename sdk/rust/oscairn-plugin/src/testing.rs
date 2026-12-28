// SPDX-License-Identifier: MIT
//! A small in-process CLAP host for a plugin's own tests: it loads a plugin through its exported `clap_entry` (the
//! same calls a host makes), renders blocks with events, and saves and loads state. It is not Oscairn's host: run
//! `oscairn-plugin-check` on the built plugin for that (docs/plugin-porting.md, "Testing").
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::*;
use clap_sys::ext::event_registry::{clap_host_event_registry, CLAP_EXT_EVENT_REGISTRY};
use clap_sys::ext::params::{clap_host_params, clap_param_info, clap_plugin_params, CLAP_EXT_PARAMS};
use clap_sys::ext::state::{clap_host_state, clap_plugin_state, CLAP_EXT_STATE};
use clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{clap_process, clap_process_status};
use clap_sys::stream::{clap_istream, clap_ostream};
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};

/// An event to send in a block, at its sample.
#[derive(Clone, Copy, Debug)]
pub enum Send {
    NoteOn { time: u32, id: i32, key: i16, velocity: f64 },
    NoteOff { time: u32, id: i32, key: i16 },
    Choke { time: u32, id: i32, key: i16 },
    Volume { time: u32, id: i32, key: i16, value: f64 },
    Param { time: u32, id: u32, value: f64 },
    /// A parameter value in a space other than CLAP_CORE_EVENT_SPACE_ID (ignored by the crate).
    OtherSpaceParam { time: u32, id: u32, value: f64 },
    Midi { time: u32, data: [u8; 3] },
    Sysex { time: u32, data: &'static [u8] },
    /// `oscairn.beat` and `oscairn.harmony`, in the spaces this host gives a plugin that asks for them.
    Beat { time: u32, beats: i64, tempo: f64 },
    Harmony { time: u32, harmony: crate::sys::oscairn_harmony },
    /// The transport from this sample on, playing at `tempo`.
    Transport { time: u32, tempo: f64 },
}

/// What the plugin sent out of a block besides its NOTE_ENDs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sent {
    Event { time: u32, event: crate::Event },
    Sysex { time: u32, size: u32 },
    Gesture { time: u32, id: u32, begin: bool },
    Target { time: u32, lane: u32, mode: crate::TargetMode, value: f64, note: crate::Note },
}

// This host's event spaces.
const BEAT: u16 = 101;
const HARMONY: u16 = 102;
const TARGET: u16 = 103;

/// Every event type the harness sends, as one block of bytes CLAP's list hands out.
#[repr(C)]
union Raw {
    header: clap_event_header,
    note: clap_event_note,
    expression: clap_event_note_expression,
    param: clap_event_param_value,
    midi: clap_event_midi,
    sysex: clap_event_midi_sysex,
    beat: std::mem::ManuallyDrop<crate::sys::oscairn_event_beat>,
    harmony: std::mem::ManuallyDrop<crate::sys::oscairn_event_harmony>,
    transport: clap_event_transport,
}

fn header(time: u32, type_: u16, size: usize) -> clap_event_header {
    clap_event_header { size: size as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 }
}

impl Send {
    fn raw(self) -> Raw {
        let note = |time, type_, id, key, velocity| clap_event_note {
            header: header(time, type_, std::mem::size_of::<clap_event_note>()),
            note_id: id,
            port_index: 0,
            channel: 0,
            key,
            velocity,
        };
        match self {
            Send::NoteOn { time, id, key, velocity } => Raw { note: note(time, CLAP_EVENT_NOTE_ON, id, key, velocity) },
            Send::NoteOff { time, id, key } => Raw { note: note(time, CLAP_EVENT_NOTE_OFF, id, key, 0.0) },
            Send::Choke { time, id, key } => Raw { note: note(time, CLAP_EVENT_NOTE_CHOKE, id, key, 0.0) },
            Send::Volume { time, id, key, value } => Raw {
                expression: clap_event_note_expression {
                    header: header(time, CLAP_EVENT_NOTE_EXPRESSION, std::mem::size_of::<clap_event_note_expression>()),
                    expression_id: CLAP_NOTE_EXPRESSION_VOLUME,
                    note_id: id,
                    port_index: 0,
                    channel: 0,
                    key,
                    value,
                },
            },
            Send::Param { time, id, value } => Raw {
                param: clap_event_param_value {
                    header: header(time, CLAP_EVENT_PARAM_VALUE, std::mem::size_of::<clap_event_param_value>()),
                    param_id: id,
                    cookie: null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key: -1,
                    value,
                },
            },
            Send::OtherSpaceParam { time, id, value } => Raw {
                param: clap_event_param_value {
                    header: clap_event_header {
                        size: std::mem::size_of::<clap_event_param_value>() as u32,
                        time,
                        space_id: 42,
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
                },
            },
            Send::Sysex { time, data } => Raw {
                sysex: clap_event_midi_sysex {
                    header: header(time, CLAP_EVENT_MIDI_SYSEX, std::mem::size_of::<clap_event_midi_sysex>()),
                    port_index: 0,
                    buffer: data.as_ptr(),
                    size: data.len() as u32,
                },
            },
            Send::Beat { time, beats, tempo } => {
                let header = clap_event_header { space_id: BEAT, ..header(time, 0, std::mem::size_of::<crate::sys::oscairn_event_beat>()) };
                Raw { beat: std::mem::ManuallyDrop::new(crate::sys::oscairn_event_beat { header, beats, tempo }) }
            }
            Send::Harmony { time, harmony } => {
                let header = clap_event_header { space_id: HARMONY, ..header(time, 0, std::mem::size_of::<crate::sys::oscairn_event_harmony>()) };
                Raw { harmony: std::mem::ManuallyDrop::new(crate::sys::oscairn_event_harmony { header, harmony }) }
            }
            Send::Transport { time, tempo } => Raw {
                transport: clap_event_transport {
                    header: header(time, CLAP_EVENT_TRANSPORT, std::mem::size_of::<clap_event_transport>()),
                    flags: CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_IS_PLAYING,
                    song_pos_beats: 0,
                    song_pos_seconds: 0,
                    tempo,
                    tempo_inc: 0.0,
                    loop_start_beats: 0,
                    loop_end_beats: 0,
                    loop_start_seconds: 0,
                    loop_end_seconds: 0,
                    bar_start: 0,
                    bar_number: 0,
                    tsig_num: 4,
                    tsig_denom: 4,
                },
            },
            Send::Midi { time, data } => {
                Raw { midi: clap_event_midi { header: header(time, CLAP_EVENT_MIDI, std::mem::size_of::<clap_event_midi>()), port_index: 0, data } }
            }
        }
    }
}

/// A note the plugin said it ended (CLAP_EVENT_NOTE_END), at its sample of the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteEnd {
    pub time: u32,
    pub id: i32,
    pub key: i16,
}

struct Lists {
    input: Vec<Raw>,
    output: Vec<NoteEnd>,
    sent: Vec<Sent>,
    params: crate::Params, // no parameters: decode stores none
}

unsafe extern "C" fn list_size(l: *const clap_input_events) -> u32 {
    // SAFETY: our list, its ctx our Lists.
    unsafe { (*(*l).ctx.cast::<Lists>()).input.len() as u32 }
}

unsafe extern "C" fn list_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    // SAFETY: as list_size.
    let lists = unsafe { &*(*l).ctx.cast::<Lists>() };
    lists.input.get(i as usize).map_or(null(), |r| std::ptr::from_ref(r).cast())
}

unsafe extern "C" fn list_push(l: *const clap_output_events, h: *const clap_event_header) -> bool {
    // SAFETY: as list_size; the plugin's event, whole for its type.
    let (lists, h) = unsafe { (&mut *(*l).ctx.cast::<Lists>(), &*h) };
    if h.type_ == CLAP_EVENT_NOTE_END && lists.output.len() < lists.output.capacity() {
        // SAFETY: a NOTE_END is a clap_event_note.
        let e = unsafe { &*std::ptr::from_ref(h).cast::<clap_event_note>() };
        lists.output.push(NoteEnd { time: h.time, id: e.note_id, key: e.key });
        return true;
    }
    if lists.sent.len() == lists.sent.capacity() {
        return false;
    }
    let time = h.time;
    let sent = match (h.space_id, h.type_) {
        (TARGET, 0) => {
            // SAFETY: the plugin's event, whole for its space and type.
            let e = unsafe { &*std::ptr::from_ref(h).cast::<crate::sys::oscairn_event_param_target>() };
            let mode = if e.mode == 0 { crate::TargetMode::Set } else { crate::TargetMode::Modulate };
            Some(Sent::Target {
                time,
                lane: e.lane,
                mode,
                value: e.value,
                note: crate::Note { id: e.note_id, port: e.port_index, channel: e.channel, key: e.key },
            })
        }
        (CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_GESTURE_BEGIN | CLAP_EVENT_PARAM_GESTURE_END) => {
            // SAFETY: as above.
            let e = unsafe { &*std::ptr::from_ref(h).cast::<clap_event_param_gesture>() };
            Some(Sent::Gesture { time, id: e.param_id, begin: h.type_ == CLAP_EVENT_PARAM_GESTURE_BEGIN })
        }
        (CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI_SYSEX) => {
            // SAFETY: as above.
            let e = unsafe { &*std::ptr::from_ref(h).cast::<clap_event_midi_sysex>() };
            Some(Sent::Sysex { time, size: e.size })
        }
        // SAFETY: as above.
        _ => unsafe { crate::ffi::decode(h, &lists.params, false) }.map(|event| Sent::Event { time, event }),
    };
    lists.sent.extend(sent);
    sent.is_some()
}

/// What the plugin asked of the harness's host: a main-thread callback, and the parameter rescans' flags.
#[derive(Default)]
struct Asked {
    callback: std::sync::atomic::AtomicBool,
    rescan: std::sync::atomic::AtomicU32,
    dirty: std::sync::atomic::AtomicBool,
    /// The last feed id the plugin said changed, plus one (0: none).
    feed: std::sync::atomic::AtomicU64,
    // oscairn.ui-channel: how many messages were written, and the last one's channel, length and first 64 bytes, kept
    // without an allocation on the plugin's audio thread.
    ui_writes: std::sync::atomic::AtomicU32,
    ui_id: std::sync::atomic::AtomicU32,
    ui_len: std::sync::atomic::AtomicU32,
    ui_bytes: [std::sync::atomic::AtomicU32; 16],
    /// How many times a floating editor's window was said to be closed (`clap.host-gui`).
    gui_closed: std::sync::atomic::AtomicU32,
}

fn asked<'a>(h: *const clap_host) -> &'a Asked {
    // SAFETY: the harness's host, its host_data the Box<Asked> the Harness owns.
    unsafe { &*(*h).host_data.cast::<Asked>() }
}

unsafe extern "C" fn host_rescan(h: *const clap_host, flags: u32) {
    asked(h).rescan.fetch_or(flags, std::sync::atomic::Ordering::Relaxed);
}
unsafe extern "C" fn host_clear(_: *const clap_host, _: clap_sys::id::clap_id, _: u32) {}
unsafe extern "C" fn host_flush(_: *const clap_host) {}
static HOST_PARAMS: clap_host_params = clap_host_params { rescan: Some(host_rescan), clear: Some(host_clear), request_flush: Some(host_flush) };

unsafe extern "C" fn host_dirty(h: *const clap_host) {
    asked(h).dirty.store(true, std::sync::atomic::Ordering::Relaxed);
}
static HOST_STATE: clap_host_state = clap_host_state { mark_dirty: Some(host_dirty) };

unsafe extern "C" fn host_feed_changed(h: *const clap_host, id: u32) {
    asked(h).feed.store(u64::from(id) + 1, std::sync::atomic::Ordering::Relaxed);
}
static HOST_WIDGET_DATA: crate::sys::oscairn_host_widget_data = crate::sys::oscairn_host_widget_data { feed_changed: Some(host_feed_changed) };

unsafe extern "C" fn host_query(_: *const clap_host, name: *const c_char, id: *mut u16) -> bool {
    use crate::sys::ids::*;
    // SAFETY: the plugin's NUL-terminated name and its out value.
    let name = unsafe { CStr::from_ptr(name) };
    let spaces = [(OSCAIRN_EVENT_SPACE_BEAT, BEAT), (OSCAIRN_EVENT_SPACE_HARMONY, HARMONY), (OSCAIRN_EVENT_SPACE_PARAM_TARGET, TARGET)];
    let space = spaces.into_iter().find(|s| s.0 == name);
    // SAFETY: as above.
    space.map(|s| unsafe { *id = s.1 }).is_some()
}
static HOST_REGISTRY: clap_host_event_registry = clap_host_event_registry { query: Some(host_query) };

/// Takes every message, every channel always open: Oscairn's checks are its own (`oscairn-plugin-check`).
unsafe extern "C" fn host_ui_write(h: *const clap_host, id: u32, data: *const c_void, size: u32) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let a = asked(h);
    // SAFETY: the plugin's message, readable for size.
    let bytes = if size == 0 || data.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) } };
    for (to, word) in a.ui_bytes.iter().zip(bytes.chunks(4)) {
        let mut w = [0u8; 4];
        w[..word.len()].copy_from_slice(word);
        to.store(u32::from_ne_bytes(w), Relaxed);
    }
    a.ui_id.store(id, Relaxed);
    a.ui_len.store(size, Relaxed);
    a.ui_writes.fetch_add(1, Relaxed);
    true
}
unsafe extern "C" fn host_ui_open(_: *const clap_host, _: u32) -> bool {
    true
}
static HOST_UI_CHANNEL: crate::sys::oscairn_host_ui_channel = crate::sys::oscairn_host_ui_channel { write: Some(host_ui_write), is_open: Some(host_ui_open) };

unsafe extern "C" fn host_gui_closed(h: *const clap_host, _: bool) {
    asked(h).gui_closed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
unsafe extern "C" fn host_gui_hints(_: *const clap_host) {}
unsafe extern "C" fn host_gui_request(_: *const clap_host) -> bool {
    false
}
unsafe extern "C" fn host_gui_resize(_: *const clap_host, _: u32, _: u32) -> bool {
    false
}
static HOST_GUI: clap_sys::ext::gui::clap_host_gui = clap_sys::ext::gui::clap_host_gui {
    resize_hints_changed: Some(host_gui_hints),
    request_resize: Some(host_gui_resize),
    request_show: Some(host_gui_request),
    request_hide: Some(host_gui_request),
    closed: Some(host_gui_closed),
};

unsafe extern "C" fn host_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: the plugin's NUL-terminated id.
    match unsafe { CStr::from_ptr(id) } {
        id if id == CLAP_EXT_PARAMS => std::ptr::from_ref(&HOST_PARAMS).cast(),
        id if id == CLAP_EXT_STATE => std::ptr::from_ref(&HOST_STATE).cast(),
        id if id == clap_sys::ext::gui::CLAP_EXT_GUI => std::ptr::from_ref(&HOST_GUI).cast(),
        id if id == CLAP_EXT_EVENT_REGISTRY => std::ptr::from_ref(&HOST_REGISTRY).cast(),
        id if id.to_bytes_with_nul() == crate::sys::OSCAIRN_EXT_WIDGET_DATA => std::ptr::from_ref(&HOST_WIDGET_DATA).cast(),
        id if id == crate::sys::ids::OSCAIRN_EXT_UI_CHANNEL => std::ptr::from_ref(&HOST_UI_CHANNEL).cast(),
        _ => null(),
    }
}
unsafe extern "C" fn host_request(_: *const clap_host) {}
unsafe extern "C" fn host_callback(h: *const clap_host) {
    asked(h).callback.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// One plugin instance, activated and processing.
pub struct Harness {
    entry: &'static clap_plugin_entry,
    plugin: *const clap_plugin,
    _host: Box<clap_host>,
    asked: Box<Asked>,
    lists: Box<Lists>,
    frames: u32,
    steady: i64,
}

impl Harness {
    /// Loads plugin `id` from `entry` (the crate's `clap_entry`), and activates it at `rate` with blocks of at most
    /// `max_frames`.
    pub fn new(entry: &'static clap_plugin_entry, id: &CStr, rate: f64, max_frames: u32) -> Result<Harness, String> {
        let asked = Box::new(Asked::default());
        let host = Box::new(clap_host {
            clap_version: crate::CLAP_VERSION,
            host_data: std::ptr::from_ref(&*asked).cast_mut().cast(),
            name: c"oscairn-plugin testing".as_ptr(),
            vendor: c"".as_ptr(),
            url: c"".as_ptr(),
            version: c"0".as_ptr(),
            get_extension: Some(host_extension),
            request_restart: Some(host_request),
            request_process: Some(host_request),
            request_callback: Some(host_callback),
        });
        // SAFETY: the plugin's entry and factory, called as CLAP orders them, on this (the main) thread.
        unsafe {
            if !(entry.init.ok_or("no init")?)(c"".as_ptr()) {
                return Err("entry init failed".into());
            }
            let factory = (entry.get_factory.ok_or("no get_factory")?)(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
            let factory = factory.as_ref().ok_or("no plugin factory")?;
            let plugin = (factory.create_plugin.ok_or("no create_plugin")?)(factory, &*host, id.as_ptr());
            let p = plugin.as_ref().ok_or_else(|| format!("{id:?} not created"))?;
            let mut h = Harness {
                entry,
                plugin,
                _host: host,
                asked,
                lists: Box::new(Lists { input: Vec::new(), output: Vec::with_capacity(1024), sent: Vec::with_capacity(1024), params: crate::Params::new(&[]) }),
                frames: max_frames,
                steady: 0,
            };
            if !(p.init.ok_or("no init")?)(plugin) {
                return Err("plugin init failed".into());
            }
            if !(p.activate.ok_or("no activate")?)(plugin, rate, 1, max_frames) || !(p.start_processing.ok_or("no start_processing")?)(plugin) {
                return Err("activation failed".into());
            }
            h.lists.input.reserve(1024);
            Ok(h)
        }
    }

    /// The host's main-thread turn: runs the plugin's `on_main_thread` if it asked for a callback, and returns the
    /// parameter rescan flags it sent since the last call (0: none).
    pub fn main_thread(&mut self) -> u32 {
        use std::sync::atomic::Ordering::Relaxed;
        if self.asked.callback.swap(false, Relaxed) {
            let p = self.plugin();
            if let Some(f) = p.on_main_thread {
                // SAFETY: the live plugin, on this (the main) thread.
                unsafe { f(p) }
            }
        }
        self.asked.rescan.swap(0, Relaxed)
    }

    /// How many times the plugin said its floating editor's window was closed (`clap_host_gui.closed`).
    pub fn gui_closed(&self) -> u32 {
        self.asked.gui_closed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many messages the plugin wrote on its UI channels (`oscairn.ui-channel`), and the last one: its channel and its
    /// bytes (the first 64 of them).
    pub fn ui_written(&self) -> (u32, Option<(u32, Vec<u8>)>) {
        use std::sync::atomic::Ordering::Relaxed;
        let a = &self.asked;
        let writes = a.ui_writes.load(Relaxed);
        let mut bytes: Vec<u8> = a.ui_bytes.iter().flat_map(|w| w.load(Relaxed).to_ne_bytes()).collect();
        bytes.truncate(a.ui_len.load(Relaxed) as usize);
        (writes, (writes > 0).then(|| (a.ui_id.load(Relaxed), bytes)))
    }

    /// Whether the plugin marked its state changed since the last call.
    pub fn marked_dirty(&mut self) -> bool {
        self.asked.dirty.swap(false, std::sync::atomic::Ordering::Relaxed)
    }

    /// The last feed the plugin said changed ([`crate::Host::feed_changed`]) since the last call.
    pub fn feed_changed(&mut self) -> Option<u32> {
        let last = self.asked.feed.swap(0, std::sync::atomic::Ordering::Relaxed);
        (last != 0).then(|| (last - 1) as u32)
    }

    /// What the last block sent out, in order, its NOTE_ENDs aside ([`Harness::process`] returns those).
    pub fn sent(&self) -> &[Sent] {
        &self.lists.sent
    }

    /// Parameter `id`'s info as the plugin reports it now (CLAP param info), or None for an unknown id.
    pub fn param_info(&self, id: u32) -> Option<clap_param_info> {
        // SAFETY: the params extension's table type.
        let params = unsafe { self.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()) }?;
        let (count, get_info) = (params.count?, params.get_info?);
        // SAFETY: the live plugin; info is plain old data, all zeros valid, and filled by the plugin.
        unsafe {
            (0..count(self.plugin)).find_map(|i| {
                let mut info: clap_param_info = std::mem::zeroed();
                (get_info(self.plugin, i, &mut info) && info.id == id).then_some(info)
            })
        }
    }

    /// Parameter `id`'s default as the plugin reports it now (CLAP param info), or None for an unknown id.
    pub fn param_default(&self, id: u32) -> Option<f64> {
        self.param_info(id).map(|info| info.default_value)
    }

    /// Parameter `id`'s flags as the plugin reports them now (CLAP param info), or None for an unknown id.
    pub fn param_flags(&self, id: u32) -> Option<u32> {
        self.param_info(id).map(|info| info.flags)
    }

    pub fn plugin(&self) -> &clap_plugin {
        // SAFETY: live until drop.
        unsafe { &*self.plugin }
    }

    /// The plugin's extension table `id`, as T.
    ///
    /// # Safety
    /// T must be the table type CLAP (or the Oscairn header) gives for `id`.
    pub unsafe fn extension<T>(&self, id: &[u8]) -> Option<&T> {
        let p = self.plugin();
        // SAFETY: a NUL-terminated id (the caller's), and the caller's T.
        unsafe { p.get_extension.map(|f| f(p, id.as_ptr().cast()).cast::<T>()).and_then(|t| t.as_ref()) }
    }

    /// Renders one block: `inputs` and `outputs` are one buffer per channel of the main ports (stereo: two each, at
    /// most 16), all of the same length, at most `max_frames`. Returns the plugin's status and the NOTE_ENDs it sent.
    /// Allocates nothing for up to 1,024 events, so a test can count the plugin's own allocations around it.
    pub fn process(&mut self, inputs: &mut [Vec<f32>], outputs: &mut [Vec<f32>], events: &[Send]) -> (clap_process_status, &[NoteEnd]) {
        let frames = outputs.first().or(inputs.first()).map_or(0, Vec::len) as u32;
        assert!(frames <= self.frames, "a block longer than the activation's max_frames");
        assert!(inputs.len() <= 16 && outputs.len() <= 16, "at most 16 channels");
        self.lists.input.clear();
        self.lists.input.extend(events.iter().map(|e| e.raw()));
        self.lists.output.clear();
        self.lists.sent.clear();
        let mut in_channels = [null_mut::<f32>(); 16];
        let mut out_channels = [null_mut::<f32>(); 16];
        for (p, c) in in_channels.iter_mut().zip(inputs.iter_mut()) {
            *p = c.as_mut_ptr();
        }
        for (p, c) in out_channels.iter_mut().zip(outputs.iter_mut()) {
            *p = c.as_mut_ptr();
        }
        let buffer = |channels: &mut [*mut f32; 16], n: usize| clap_audio_buffer {
            data32: channels.as_mut_ptr(),
            data64: null_mut(),
            channel_count: n as u32,
            latency: 0,
            constant_mask: 0,
        };
        let input = [buffer(&mut in_channels, inputs.len())];
        let mut output = [buffer(&mut out_channels, outputs.len())];
        let ctx: *mut Lists = &mut *self.lists;
        let in_events = clap_input_events { ctx: ctx.cast(), size: Some(list_size), get: Some(list_get) };
        let out_events = clap_output_events { ctx: ctx.cast(), try_push: Some(list_push) };
        let process = clap_process {
            steady_time: self.steady,
            frames_count: frames,
            transport: null(),
            audio_inputs: if inputs.is_empty() { null() } else { input.as_ptr() },
            audio_outputs: if outputs.is_empty() { null_mut() } else { output.as_mut_ptr() },
            audio_inputs_count: u32::from(!inputs.is_empty()),
            audio_outputs_count: u32::from(!outputs.is_empty()),
            in_events: &in_events,
            out_events: &out_events,
        };
        self.steady += i64::from(frames);
        let p = self.plugin();
        // SAFETY: an active, processing plugin; every pointer lives through the call.
        let status = unsafe { (p.process.expect("process"))(p, &process) };
        (status, &self.lists.output)
    }

    /// The plugin's state, as `clap.state` saves it.
    pub fn save(&self) -> Option<Vec<u8>> {
        unsafe extern "C" fn write(s: *const clap_ostream, buffer: *const c_void, size: u64) -> i64 {
            // SAFETY: our stream, its ctx our Vec; the plugin's `size` bytes.
            unsafe { (*(*s).ctx.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(buffer.cast::<u8>(), size as usize)) };
            size as i64
        }
        let mut bytes = Vec::new();
        let stream = clap_ostream { ctx: std::ptr::from_mut(&mut bytes).cast(), write: Some(write) };
        // SAFETY: CLAP_EXT_STATE's table is a clap_plugin_state.
        let state = unsafe { self.extension::<clap_plugin_state>(CLAP_EXT_STATE.to_bytes_with_nul()) }?;
        // SAFETY: the plugin's call, our stream living through it.
        unsafe { (state.save?)(self.plugin, &stream) }.then_some(bytes)
    }

    /// Loads a state into the plugin; false when it refuses it.
    pub fn load(&mut self, bytes: &[u8]) -> bool {
        unsafe extern "C" fn read(s: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
            // SAFETY: our stream, its ctx our cursor over the bytes; the plugin's buffer of `size` bytes.
            let rest = unsafe { &mut *(*s).ctx.cast::<&[u8]>() };
            let n = rest.len().min(size as usize);
            // SAFETY: as above.
            unsafe { std::ptr::copy_nonoverlapping(rest.as_ptr(), buffer.cast::<u8>(), n) };
            *rest = &rest[n..];
            n as i64
        }
        let mut rest = bytes;
        let stream = clap_istream { ctx: std::ptr::from_mut(&mut rest).cast(), read: Some(read) };
        // SAFETY: as save.
        let Some(state) = (unsafe { self.extension::<clap_plugin_state>(CLAP_EXT_STATE.to_bytes_with_nul()) }) else { return false };
        // SAFETY: as save.
        state.load.is_some_and(|load| unsafe { load(self.plugin, &stream) })
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let p = self.plugin();
        // SAFETY: CLAP's order to end an instance, then the entry's deinit.
        unsafe {
            p.stop_processing.expect("stop_processing")(p);
            p.deactivate.expect("deactivate")(p);
            p.destroy.expect("destroy")(p);
            if let Some(deinit) = self.entry.deinit {
                deinit();
            }
        }
    }
}
