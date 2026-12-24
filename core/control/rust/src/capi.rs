// SPDX-License-Identifier: AGPL-3.0-or-later
//! The C seam the C++ engine host (hosts/engine, built with OSCAIRN_CONTROL=rust) drives the Rust `Session` and
//! `LocalServer` through: include/oscairn/control_rust.h. Only what the host calls; Rust components call each other
//! directly (RFC 0049). Deleted when the host itself is Rust.
//! Threads: every call but `oscairn_session_audio_process_with` is the control thread's; that one is the audio thread's.
//! Safety, for every function: handles are this seam's, live, each freed once; strings are NUL-ended; buffers hold `size`.
#![allow(unsafe_code)] // C pointers and strings across the seam
#![allow(clippy::missing_safety_doc)] // the module's, above

use crate::session::{
    AudioDevices, AudioHost, AudioSetting, ControlInput, ControlInputKind, ControllerHost, ControllerMidi, EndpointKind, HostError, Lamp, Lamps,
    MidiClockEvent, MidiEndpoint, MidiPort, Navigation, NavigationAction, SessionAudio,
};
use crate::{LocalServer, Session};
use oscairn_engine_core::graph::{MidiMessage, Port};
use oscairn_engine_core::Event;
use std::ffi::{c_char, c_void, CStr};
use std::path::Path;

/// Runs one seam call, a panic in it caught there and turned into `fallback` (and, with `error`, a reason), so it never
/// unwinds into the C++ caller (which would end the engine). The caller's state may be part-way through the call.
fn guard<R>(fallback: R, error: Option<(*mut c_char, usize)>, call: impl FnOnce() -> R) -> R {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)).unwrap_or_else(|_| {
        if let Some((error, size)) = error {
            report(error, size, "a panic in the Rust control layer");
        }
        fallback
    })
}

/// `message` into the caller's buffer of `size` bytes, cut to fit and NUL-ended; none if `error` is null.
fn report(error: *mut c_char, size: usize, message: &str) {
    if error.is_null() || size == 0 {
        return;
    }
    let n = message.len().min(size - 1);
    // SAFETY: the caller gives `size` writable bytes at `error`.
    unsafe {
        std::ptr::copy_nonoverlapping(message.as_ptr(), error.cast::<u8>(), n);
        *error.add(n) = 0;
    }
}

/// A C string as UTF-8; none if null or not UTF-8.
fn text<'a>(s: *const c_char) -> Option<&'a str> {
    // SAFETY: the caller gives a NUL-ended string, alive for the call.
    (!s.is_null()).then(|| unsafe { CStr::from_ptr(s) }).and_then(|s| s.to_str().ok())
}

/// An audio layout's port (kick::clap::Port's ID, channels and name).
#[repr(C)]
pub struct OscairnPort {
    pub id: u32,
    pub channels: u32,
    pub name: *const c_char,
}

/// `n` items at `p` (none if null).
///
/// # Safety
/// `p` points at `n` readable items, or is null.
unsafe fn slice<'a, T>(p: *const T, n: usize) -> &'a [T] {
    if p.is_null() || n == 0 {
        &[]
    } else {
        // SAFETY: the caller's.
        unsafe { std::slice::from_raw_parts(p, n) }
    }
}

/// A session of `rate` Hz and blocks of up to `frames`, the audio layout's `inputs` and `outputs` (none: a stereo main), its plugins' helpers set (`worker`, `scan`; empty or null: the
/// environment's), and the startup Performance from `plugins` (AudioEngine's): a Synth part with the synth, and a
/// Sequencer part whose step sequencer plays the synth, with undo starting there. Null with `error` set if it fails.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_new(
    rate: f64,
    frames: u32,
    inputs: *const OscairnPort,
    input_count: u32,
    outputs: *const OscairnPort,
    output_count: u32,
    plugins: *const c_char,
    worker: *const c_char,
    scan: *const c_char,
    error: *mut c_char,
    size: usize,
) -> *mut Session {
    guard(std::ptr::null_mut(), Some((error, size)), || {
        let start = || -> Result<Session, String> {
            let plugins = text(plugins).ok_or("no plugin folder")?;
            // SAFETY: the caller's arrays of `input_count` and `output_count` ports.
            let ports =
                |p: *const OscairnPort, n: u32| unsafe { slice(p, n as usize) }.iter().map(|p| Port { id: p.id, channels: p.channels }).collect::<Vec<_>>();
            // SAFETY: as `ports`; each name is NUL-terminated or null.
            let names = |p: *const OscairnPort, n: u32, unnamed: &str| {
                unsafe { slice(p, n as usize) }.iter().map(|p| text(p.name).unwrap_or(unnamed).to_owned()).collect::<Vec<_>>()
            };
            let mut output_names = names(outputs, output_count, "Main");
            let mut outputs = ports(outputs, output_count);
            if outputs.is_empty() {
                outputs.push(Port { id: 0, channels: 2 });
                output_names.push("Main".to_owned());
            }
            let mut policy = oscairn_engine_core::placement_policy();
            if let Some(w) = text(worker).filter(|w| !w.is_empty()) {
                policy.worker = w.to_owned();
            }
            if let Some(s) = text(scan).filter(|s| !s.is_empty()) {
                policy.scan = s.to_owned();
            }
            oscairn_engine_core::set_placement_policy(policy);
            Session::startup(rate, frames, ports(inputs, input_count), outputs, names(inputs, input_count, "Input"), output_names, Path::new(plugins))
        };
        match start() {
            Ok(session) => Box::into_raw(Box::new(session)),
            Err(e) => {
                report(error, size, &e);
                std::ptr::null_mut()
            }
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn oscairn_session_free(session: *mut Session) {
    guard((), None, || {
        if !session.is_null() {
            // SAFETY: made by oscairn_session_new, freed once.
            drop(unsafe { Box::from_raw(session) });
        }
    })
}

/// The session's audio side, for the audio thread; once (null after).
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_take_audio(session: *mut Session) -> *mut SessionAudio {
    guard(std::ptr::null_mut(), None, || {
        // SAFETY: a live session, on the control thread.
        match unsafe { session.as_mut() }.and_then(Session::take_audio) {
            Some(audio) => Box::into_raw(Box::new(audio)),
            None => std::ptr::null_mut(),
        }
    })
}

/// After the audio thread's last process().
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_audio_free(audio: *mut SessionAudio) {
    guard((), None, || {
        if !audio.is_null() {
            // SAFETY: made by oscairn_session_take_audio, freed once.
            drop(unsafe { Box::from_raw(audio) });
        }
    })
}

/// The control tick (Session::service). False with `error` set: what failed this tick; the next starts again.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_service(session: *mut Session, error: *mut c_char, size: usize) -> bool {
    guard(false, Some((error, size)), || {
        // SAFETY: a live session, on the control thread.
        let Some(session) = (unsafe { session.as_mut() }) else { return false };
        session.service().map_err(|e| report(error, size, &e)).is_ok()
    })
}

/// The transport's play state (Control::setPlaying).
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_playing(session: *mut Session, playing: bool) {
    guard((), None, || {
        // SAFETY: a live session, on the control thread.
        if let Some(session) = unsafe { session.as_mut() } {
            session.set_playing(playing);
        }
    })
}

#[no_mangle]
pub extern "C" fn oscairn_server_new() -> *mut LocalServer {
    guard(std::ptr::null_mut(), None, || Box::into_raw(Box::new(LocalServer::new())))
}

#[no_mangle]
pub unsafe extern "C" fn oscairn_server_free(server: *mut LocalServer) {
    guard((), None, || {
        if !server.is_null() {
            // SAFETY: made by oscairn_server_new, freed once.
            drop(unsafe { Box::from_raw(server) });
        }
    })
}

/// Listens at `path`, whose folder must be this user's and private. False with `error` set if not.
#[no_mangle]
pub unsafe extern "C" fn oscairn_server_listen(server: *mut LocalServer, path: *const c_char, error: *mut c_char, size: usize) -> bool {
    guard(false, Some((error, size)), || {
        // SAFETY: a live server, on the control thread.
        let (Some(server), Some(path)) = (unsafe { server.as_mut() }, text(path)) else {
            report(error, size, "no server or path");
            return false;
        };
        server.listen(Path::new(path)).map_err(|e| report(error, size, &e.to_string())).is_ok()
    })
}

/// A connection made elsewhere (one end of a socket pair), the server's from now on, closed by it; false (and closed) if refused.
#[no_mangle]
pub unsafe extern "C" fn oscairn_server_adopt(server: *mut LocalServer, socket: crate::local_transport::Raw) -> bool {
    guard(false, None, || {
        // SAFETY: the caller hands over an open socket it no longer uses.
        let stream = unsafe { crate::sys::from_raw(socket) };
        // SAFETY: a live server, on the control thread.
        unsafe { server.as_mut() }.is_some_and(|s| s.adopt(stream))
    })
}

/// `wake(context)` from the server's own thread when a request comes (LocalServer::watch). False if it cannot watch.
#[no_mangle]
pub unsafe extern "C" fn oscairn_server_watch(server: *mut LocalServer, wake: extern "C" fn(*mut c_void), context: *mut c_void) -> bool {
    guard(false, None, || {
        struct Context(*mut c_void);
        // SAFETY: the caller's context is safe to use from the server's thread (it says so by passing it).
        unsafe impl Send for Context {}
        unsafe impl Sync for Context {}
        let context = Context(context);
        // SAFETY: a live server, on the control thread.
        let Some(server) = (unsafe { server.as_mut() }) else { return false };
        server
            .watch(move || {
                let c = &context;
                wake(c.0)
            })
            .is_ok()
    })
}

/// The requests answered and what changed sent (LocalServer::poll); `now` in steady nanoseconds.
#[no_mangle]
pub unsafe extern "C" fn oscairn_server_poll(server: *mut LocalServer, session: *mut Session, now: u64) {
    guard((), None, || {
        // SAFETY: both live, on the control thread.
        if let (Some(server), Some(session)) = unsafe { (server.as_mut(), session.as_mut()) } {
            server.poll(session, now);
        }
    })
}

/// A managed engine may stop: its UIs attached and all released it.
#[no_mangle]
pub unsafe extern "C" fn oscairn_server_released(server: *const LocalServer) -> bool {
    guard(false, None, || {
        // SAFETY: a live server.
        unsafe { server.as_ref() }.is_some_and(LocalServer::released)
    })
}

/// One block (Session::process): the layout's `inputs` (`input_count` channels), `outputs`, `count` events (kick::clap::Event,
/// 64 bytes each, sorted, offsets in the block) each from its source in `sources` (null: untagged), `clock_count` MIDI clock
/// messages. False: invalid arguments or a panic part-way, outputs silenced. Allocates nothing, takes no lock.
#[no_mangle]
#[allow(clippy::too_many_arguments)] // Session::process's own
pub unsafe extern "C" fn oscairn_session_audio_process_with(
    audio: *mut SessionAudio,
    inputs: *const *const f32,
    input_count: u32,
    outputs: *const *mut f32,
    output_count: u32,
    frames: u32,
    events: *const Event,
    count: u32,
    sources: *const u8,
    clocks: *const MidiClockEvent,
    clock_count: u32,
) -> bool {
    // SAFETY: a live audio side, on the audio thread alone.
    let Some(audio) = (unsafe { audio.as_mut() }) else { return false };
    // SAFETY: the caller's arrays of those counts.
    let (inputs, outputs, events, clocks) = unsafe {
        (slice(inputs, input_count as usize), slice(outputs, output_count as usize), slice(events, count as usize), slice(clocks, clock_count as usize))
    };
    // SAFETY: as above; `count` sources when not null.
    let sources = unsafe { slice(sources, if sources.is_null() { 0 } else { count as usize }) };
    // A panic part-way leaves the outputs silent (the device plays them whatever this returns, ChannelMap.h), never the
    // last block again.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| audio.process_with(inputs, outputs, frames, events, clocks, sources))).unwrap_or_else(|_| {
        audio.fail_block(outputs, frames);
        false
    })
}

/// The last block's MIDI for hardware outputs (Session::midiOutput), in time order, into `messages`; their count. Audio thread.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_audio_midi_output(audio: *const SessionAudio, messages: *mut *const MidiMessage) -> usize {
    guard(0, None, || {
        // SAFETY: a live audio side, on the audio thread alone.
        let Some(audio) = (unsafe { audio.as_ref() }) else { return 0 };
        let out = audio.midi_output();
        if !messages.is_null() {
            // SAFETY: the caller's pointer to write.
            unsafe { *messages = out.as_ptr() };
        }
        out.len()
    })
}

/// Session::panicInput (audio thread): the next block releases every note the graph input holds.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_audio_panic_input(audio: *mut SessionAudio) {
    guard((), None, || {
        // SAFETY: a live audio side, on the audio thread alone.
        if let Some(audio) = unsafe { audio.as_mut() } {
            audio.panic_input();
        }
    })
}

/// Session::blockTimes (audio thread): the device callback's start and end and its period, steady_clock nanoseconds,
/// for engine.timing.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_audio_block_times(audio: *mut SessionAudio, start: i64, end: i64, period: i64) {
    guard((), None, || {
        // SAFETY: a live audio side, on the audio thread alone.
        if let Some(audio) = unsafe { audio.as_mut() } {
            audio.block_times(start, end, period);
        }
    })
}

/// realtime.h's callbackDeadline for the blocks the next process calls render (audio thread): steady_clock nanoseconds,
/// 0 none. No wait on a plugin worker goes past it.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_audio_set_deadline(audio: *mut SessionAudio, at: i64) {
    guard((), None, || {
        // SAFETY: a live audio side, on the audio thread alone.
        if let Some(audio) = unsafe { audio.as_mut() } {
            audio.set_callback_deadline(at);
        }
    })
}

/// Session::audioStarted: the device (re)started; engine.timing's callback blocks count as startup again. Any thread.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_audio_started(session: *const Session) {
    guard((), None, || {
        // SAFETY: a live session; audio_started touches only atomics.
        if let Some(session) = unsafe { session.as_ref() } {
            session.audio_started();
        }
    })
}

/// What a MIDI input thread holds to hand the controller input its messages (Session::controllerMidi).
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_controller_midi(session: *const Session) -> *mut ControllerMidi {
    guard(std::ptr::null_mut(), None, || {
        // SAFETY: a live session, on the control thread.
        unsafe { session.as_ref() }.map_or(std::ptr::null_mut(), |s| Box::into_raw(Box::new(s.controller_midi_input())))
    })
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_controller_midi_free(midi: *mut ControllerMidi) {
    guard((), None, || {
        if !midi.is_null() {
            // SAFETY: made by oscairn_session_controller_midi, freed once.
            drop(unsafe { Box::from_raw(midi) });
        }
    })
}
/// A message from the input numbered `source`; any thread but the audio thread's. Allocates nothing, takes no lock.
#[no_mangle]
pub unsafe extern "C" fn oscairn_controller_midi_push(midi: *const ControllerMidi, source: u8, bytes: *const u8, size: usize) -> bool {
    guard(false, None, || {
        // SAFETY: a live handle; `size` bytes at `bytes`.
        match unsafe { (midi.as_ref(), slice(bytes, size)) } {
            (Some(midi), bytes) if !bytes.is_empty() => midi.push(source, bytes),
            _ => false,
        }
    })
}

/// `wake(context)` from a MIDI thread when it hands the controller input a message; null: none, and once this returns the
/// last one is not called again.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_controller_wake(session: *mut Session, wake: Option<extern "C" fn(*mut c_void)>, context: *mut c_void) {
    guard((), None, || {
        struct Context(*mut c_void);
        // SAFETY: the caller's context is safe to use from the MIDI threads (it says so by passing it).
        unsafe impl Send for Context {}
        unsafe impl Sync for Context {}
        let context = Context(context);
        // SAFETY: a live session, on the control thread.
        let Some(session) = (unsafe { session.as_mut() }) else { return };
        match wake {
            // Once cleared, no MIDI thread calls the last one: the host may then change or free what it calls.
            None => session.clear_controller_wake(),
            Some(wake) => session.set_controller_wake(move || {
                let c = &context;
                wake(c.0);
            }),
        }
    })
}

/// The host's sound asset store for the session's plugins (Session's graph_.setAssets): `table` (an oscairn_clap_assets,
/// copied) what a plugin in this process calls, `answer` what answers a worker's asset request from the table's
/// context. Null `table`: none. The store outlives the session.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_assets(session: *mut Session, table: *const oscairn_clap_host::oscairn_clap_assets, answer: Option<oscairn_engine_core::Answer>) {
    guard((), None, || {
        if let Some(answer) = answer {
            oscairn_engine_core::set_answer(answer);
        }
        // SAFETY: the caller's table or null, read once.
        let table = unsafe { table.as_ref() }.copied();
        // SAFETY: a live session, on the control thread.
        if let Some(session) = unsafe { session.as_mut() } {
            session.set_assets(table);
        }
    })
}

/// Session::serviceControllers: the controllers' moves to the model, at once.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_service_controllers(session: *mut Session) {
    guard((), None, || {
        // SAFETY: a live session, on the control thread.
        if let Some(session) = unsafe { session.as_mut() } {
            session.take_controller_midi();
        }
    })
}

/// Session::controllerControl: a panel's control by identity (kind 0 absolute, 1 relative, 2 switch), with its navigation
/// (action 0 move, 1 confirm, 2 cancel, 3 step, 4 apps) when `navigation`. Whether it played something. Control thread.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_controller_control(
    session: *mut Session,
    control: *const c_char,
    kind: u32,
    value: f64,
    navigation: bool,
    action: u32,
    pane: i32,
    steps: i32,
) -> bool {
    guard(false, None, || {
        // SAFETY: a live session, on the control thread.
        let (Some(session), Some(control)) = (unsafe { session.as_mut() }, text(control)) else { return false };
        let kind = match kind {
            0 => ControlInputKind::Absolute,
            1 => ControlInputKind::Relative,
            2 => ControlInputKind::Switch,
            _ => return false,
        };
        let input = ControlInput { kind, value };
        if !navigation {
            return session.controller_control(control, input);
        }
        let action = match action {
            0 => NavigationAction::Move,
            1 => NavigationAction::Confirm,
            2 => NavigationAction::Cancel,
            3 => NavigationAction::Step,
            4 => NavigationAction::Apps,
            _ => return false,
        };
        session.controller_control_with_navigation(control, input, Navigation { action, pane, steps })
    })
}

/// Session::pad: a pad pressed or released.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_pad(session: *mut Session, index: u32, on: bool, velocity: f64) -> bool {
    guard(false, None, || {
        // SAFETY: a live session, on the control thread.
        unsafe { session.as_mut() }.is_some_and(|s| s.pad(index, on, velocity, 0).unwrap_or(false))
    })
}

/// Session::setSampleRate. False with `error` set if a plugin did not follow.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_sample_rate(session: *mut Session, rate: f64, error: *mut c_char, size: usize) -> bool {
    guard(false, Some((error, size)), || {
        // SAFETY: a live session, on the control thread.
        let Some(session) = (unsafe { session.as_mut() }) else { return false };
        session.set_sample_rate(rate).map_err(|e| report(error, size, &e)).is_ok()
    })
}

/// A MIDI input or output the host has (MidiEndpoint): kind 0 built in, 1 port, 2 USB, 3 network.
#[repr(C)]
pub struct OscairnEndpoint {
    pub kind: u32,
    pub source: u8,
    pub name: *const c_char,
    pub port: u32,
}

/// What the host says of itself (Session::setHostStatus); strings NUL-ended, `notice` empty or null for none.
#[repr(C)]
pub struct OscairnHostStatus {
    pub inputs: *const OscairnEndpoint,
    pub input_count: u32,
    pub outputs: *const OscairnEndpoint,
    pub output_count: u32,
    pub audio_ready: bool,
    pub audio_device: *const c_char,
    pub sample_rate: f64,
    pub buffer_size: u32,
    pub cpu_load: f64,
    pub audio_underruns: u64,
    pub audio_device_list: u64,
    pub midi_port_list: u64,
    pub midi_event_drops: u64,
    pub notice: *const c_char,
}

/// Session::setHostStatus: the host's MIDI inputs and outputs (the parts' selectors and clock outputs resolved again) and
/// its audio device's state.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_host_status(session: *mut Session, status: *const OscairnHostStatus) {
    guard((), None, || {
        // SAFETY: a live session, on the control thread; a status alive for the call.
        let (Some(session), Some(st)) = (unsafe { session.as_mut() }, unsafe { status.as_ref() }) else { return };
        let endpoints = |p: *const OscairnEndpoint, n: u32| -> Vec<MidiEndpoint> {
            // SAFETY: the caller's array.
            unsafe { slice(p, n as usize) }
                .iter()
                .map(|e| MidiEndpoint {
                    kind: match e.kind {
                        0 => EndpointKind::BuiltIn,
                        1 => EndpointKind::Port,
                        3 => EndpointKind::Network,
                        _ => EndpointKind::Usb,
                    },
                    source: e.source,
                    name: text(e.name).unwrap_or_default().to_owned(),
                    port: e.port,
                })
                .collect()
        };
        session.set_midi_inputs(endpoints(st.inputs, st.input_count));
        session.set_midi_outputs(endpoints(st.outputs, st.output_count));
        session.set_host_audio(crate::session::HostAudio {
            ready: st.audio_ready,
            device: text(st.audio_device).unwrap_or_default().to_owned(),
            sample_rate: st.sample_rate,
            buffer_size: st.buffer_size,
            cpu_load: st.cpu_load,
            underruns: st.audio_underruns,
            device_list: st.audio_device_list,
            port_list: st.midi_port_list,
            midi_drops: st.midi_event_drops,
            notice: text(st.notice).unwrap_or_default().to_owned(),
            ..Default::default() // shortcut: the seam carries no device channels; the Rust host sets them, and the seam goes with the C++ one
        });
    })
}

/// Session::setControllers (`host` false: the device's own groups) or setHostControllers (`host` true: the controllers' profiles,
/// with the inputs ignored), as JSON: {"groups":[...],"ports":[...],"ignored":[...]}, each group as controllers.set takes it with
/// a host's "jump", "follows" and "rest" (null: unsprung). False with `error` set if refused.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_controllers(session: *mut Session, json: *const c_char, host: bool, error: *mut c_char, size: usize) -> bool {
    guard(false, Some((error, size)), || {
        // SAFETY: a live session, on the control thread.
        let (Some(session), Some(json)) = (unsafe { session.as_mut() }, text(json)) else { return false };
        let mut set = || -> Result<(), String> {
            let (groups, ports, ignored) = crate::rpc::host_controllers(json)?;
            if host {
                session.set_host_ignored(ignored);
                session.set_host_controllers(groups, ports)
            } else {
                session.set_controllers(groups, ports)
            }
        };
        set().map_err(|e| report(error, size, &e)).is_ok()
    })
}

/// A request answered as an unrestricted client's (JsonRpc::dispatch), for what the host sets at its start (the budget,
/// repositories, capture). The answer into `reply` (cut to fit); false if it was an error or none.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_request(session: *mut Session, request: *const c_char, reply: *mut c_char, size: usize) -> bool {
    guard(false, None, || {
        // SAFETY: a live session, on the control thread.
        let (Some(session), Some(request)) = (unsafe { session.as_mut() }, text(request)) else { return false };
        let mut client = crate::JsonRpc::default();
        let answer = client.dispatch(session, request.as_bytes()).unwrap_or_default();
        report(reply, size, &answer);
        !answer.is_empty() && !answer.contains(r#""error":"#)
    })
}

/// One panel lamp (Control::Lamp): `number` -1, `level` -1 and `has_color` false for none.
#[repr(C)]
pub struct OscairnLamp {
    pub control: *const c_char,
    pub number: i32,
    pub on: bool,
    pub level: i32,
    pub has_color: bool,
    pub color: [u8; 3],
}

/// The panel's lamps (Session::setLampHost): `set(context, lamps, count, unknown, sent)` writes 1 into `unknown` for each lamp
/// the panel has not and the count sent into `sent`, and returns whether lamps are supported. Null: none.
pub type LampCall = extern "C" fn(*mut c_void, *const OscairnLamp, usize, *mut u8, *mut u32) -> bool;

/// Session::setLampHost.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_lamp_host(session: *mut Session, set: Option<LampCall>, context: *mut c_void) {
    guard((), None, || {
        struct Host(LampCall, *mut c_void);
        // SAFETY: the caller's context is for the control thread, where the session calls it.
        unsafe impl Send for Host {}
        impl crate::session::LampHost for Host {
            fn set_lamps(&mut self, lamps: &[Lamp]) -> Result<Lamps, String> {
                let names: Vec<std::ffi::CString> = lamps.iter().map(|l| std::ffi::CString::new(l.control.as_str()).unwrap_or_default()).collect();
                let list: Vec<OscairnLamp> = lamps
                    .iter()
                    .zip(&names)
                    .map(|(l, n)| OscairnLamp {
                        control: n.as_ptr(),
                        number: l.number.map_or(-1, i32::from),
                        on: l.on,
                        level: l.level.map_or(-1, i32::from),
                        has_color: l.color.is_some(),
                        color: l.color.unwrap_or_default(),
                    })
                    .collect();
                let (mut unknown, mut sent) = (vec![0u8; lamps.len()], 0u32);
                let supported = (self.0)(self.1, list.as_ptr(), list.len(), unknown.as_mut_ptr(), &mut sent);
                let unknown = lamps.iter().zip(&unknown).filter(|(_, &u)| u != 0).map(|(l, _)| l.control.clone()).collect();
                Ok(Lamps { supported, sent, unknown })
            }
        }
        // SAFETY: a live session, on the control thread.
        if let Some(session) = unsafe { session.as_mut() } {
            session.set_lamp_host(set.map(|f| Box::new(Host(f, context)) as Box<dyn crate::session::LampHost>));
        }
    })
}

/// A host callback answering in JSON: `call(context, request, reply, size)` writes the answer's JSON (cut to `size`) and
/// returns its length, or 0 with an error's text written instead (as {"error":"..."}).
pub type JsonCall = extern "C" fn(*mut c_void, *const c_char, *mut c_char, usize) -> usize;

/// The host's call with `request`, its answer parsed; a reply of {"error":TEXT} is that error.
fn host_call(call: JsonCall, context: *mut c_void, request: &str) -> Result<crate::json::Value, HostError> {
    let request = std::ffi::CString::new(request).map_err(|e| e.to_string())?;
    let mut buffer = vec![0u8; 1 << 16];
    let n = call(context, request.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len());
    buffer.truncate(n.min(buffer.len().saturating_sub(1)));
    let value = crate::json::parse(&buffer).ok_or("the host's answer is not JSON")?;
    match value.member("error") {
        Some(crate::json::Value::String(e)) if value.member("invalid").is_some() => Err(HostError::Invalid(e.clone())),
        Some(crate::json::Value::String(e)) => Err(HostError::Failed(e.clone())),
        Some(_) => Err("the host refused".into()),
        None => Ok(value),
    }
}

/// Session::setAudioHost: audio.devices and audio.set answered by the host, `call` taking {} for the list or the setting
/// ({"output","input","sampleRate","bufferSize"}, each optional) and answering as audio.devices does. Null: none.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_audio_host(session: *mut Session, call: Option<JsonCall>, context: *mut c_void) {
    guard((), None, || {
        struct Host(JsonCall, *mut c_void);
        // SAFETY: the caller's context is for the control thread, where the session calls it.
        unsafe impl Send for Host {}
        impl AudioHost for Host {
            fn devices(&mut self) -> Result<AudioDevices, HostError> {
                Ok(crate::rpc::audio_devices_from(&host_call(self.0, self.1, "{}")?)?)
            }
            fn set(&mut self, s: &AudioSetting) -> Result<AudioDevices, HostError> {
                let mut fields = Vec::new();
                if let Some(o) = &s.output {
                    fields.push(format!(r#""output":{}"#, crate::json::quote(o)));
                }
                if let Some(i) = &s.input {
                    fields.push(format!(r#""input":{}"#, crate::json::quote(i)));
                }
                if let Some(r) = s.sample_rate {
                    fields.push(format!(r#""sampleRate":{r}"#));
                }
                if let Some(b) = s.buffer_size {
                    fields.push(format!(r#""bufferSize":{b}"#));
                }
                Ok(crate::rpc::audio_devices_from(&host_call(self.0, self.1, &format!("{{{}}}", fields.join(",")))?)?)
            }
        }
        // SAFETY: a live session, on the control thread.
        if let Some(session) = unsafe { session.as_mut() } {
            session.set_audio_host(call.map(|f| Box::new(Host(f, context)) as Box<dyn AudioHost>));
        }
    })
}

/// Session::setControllerHost: controllers.inputs, choose and ignore answered by the host, `call` taking
/// {"list":true}, {"choose":INPUT,"profiles":[...]|null} or {"ignore":INPUT,"ignored":B} and answering with the ports as
/// controllers.inputs lists them ({"inputs":[...]}). Null: none.
#[no_mangle]
pub unsafe extern "C" fn oscairn_session_set_controller_host(session: *mut Session, call: Option<JsonCall>, context: *mut c_void) {
    guard((), None, || {
        struct Host(JsonCall, *mut c_void);
        // SAFETY: the caller's context is for the control thread, where the session calls it.
        unsafe impl Send for Host {}
        impl Host {
            fn ports(&self, request: &str) -> Result<Vec<MidiPort>, HostError> {
                Ok(crate::rpc::midi_ports_from(&host_call(self.0, self.1, request)?)?)
            }
        }
        impl ControllerHost for Host {
            fn list(&mut self) -> Result<Vec<MidiPort>, HostError> {
                self.ports(r#"{"list":true}"#)
            }
            fn choose(&mut self, input: &str, profiles: Option<&[String]>) -> Result<Vec<MidiPort>, HostError> {
                let profiles =
                    profiles.map_or_else(|| "null".to_owned(), |p| format!("[{}]", p.iter().map(|x| crate::json::quote(x)).collect::<Vec<_>>().join(",")));
                self.ports(&format!(r#"{{"choose":{},"profiles":{profiles}}}"#, crate::json::quote(input)))
            }
            fn ignore(&mut self, input: &str, ignored: bool) -> Result<Vec<MidiPort>, HostError> {
                self.ports(&format!(r#"{{"ignore":{},"ignored":{ignored}}}"#, crate::json::quote(input)))
            }
        }
        // SAFETY: a live session, on the control thread.
        if let Some(session) = unsafe { session.as_mut() } {
            session.set_controller_host(call.map(|f| Box::new(Host(f, context)) as Box<dyn ControllerHost>));
        }
    })
}

/// clap_host.h's items for every plugin of the session (oscairn.assets draft 5, RFC 0052): `context` the session's
/// ItemListing. Any thread; what the session's library last published, never the session itself.
#[allow(clippy::unnecessary_cast)] // c_char is u8 on some targets
pub(crate) unsafe extern "C" fn list_items(
    context: *mut std::ffi::c_void,
    type_id: *const std::ffi::c_char,
    max_version: u32,
    out: *mut oscairn_clap_sys::oscairn_item_t,
    capacity: u32,
) -> u32 {
    // SAFETY: the session's listing, never freed (Session::with_layout); the host's checked type, NUL-terminated.
    let (listing, type_id) = unsafe { (&*context.cast_const().cast::<crate::files::library::ItemListing>(), std::ffi::CStr::from_ptr(type_id)) };
    let Some(listed) = type_id.to_str().ok().and_then(|_| listing.listed()) else { return 0 };
    let Ok(found) = crate::session::asset_items_of(&listed.0, &listed.1, &type_id.to_string_lossy(), max_version) else { return 0 };
    let mut n = 0;
    for item in &found.items {
        if n == capacity {
            break;
        }
        let fields = [type_id.to_bytes(), item.id.as_bytes(), item.name.as_bytes(), item.hash.as_bytes(), item.library.as_bytes(), item.path.as_bytes()];
        if fields.iter().any(|f| f.contains(&0)) {
            continue; // does not fit: left out, never cut short
        }
        // SAFETY: the host's buffer of `capacity` items; plain old data, all zeros valid.
        let to = unsafe { &mut *out.add(n as usize) };
        *to = oscairn_clap_sys::oscairn_item_t::default();
        for (slot, f) in [&mut to.type_[..], &mut to.id, &mut to.name, &mut to.sha256, &mut to.library, &mut to.path].into_iter().zip(fields) {
            slot.iter_mut().zip(f).for_each(|(c, &b)| *c = b as std::ffi::c_char); // each fits with its NUL (asset_items_of)
        }
        to.version = item.version;
        n += 1;
    }
    n
}

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A panic inside a seam call comes back as the call's failure, with a reason, not unwinding into C.
    #[test]
    fn a_panic_is_the_calls_failure() {
        let mut why = [0 as c_char; 64];
        assert!(!guard(false, Some((why.as_mut_ptr(), why.len())), || panic!("inside")));
        // SAFETY: report NUL-ended it.
        assert_eq!(unsafe { CStr::from_ptr(why.as_ptr()) }.to_str().unwrap(), "a panic in the Rust control layer");
        assert!(guard(std::ptr::null_mut::<u8>(), None, || panic!("inside")).is_null());
    }

    /// The controller wake the host sets is the one called, and once cleared none is (the host may then free it).
    #[test]
    fn the_controller_wake_changes_and_clears() -> Result<(), String> {
        use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
        extern "C" fn count(c: *mut c_void) {
            // SAFETY: the test's counter, alive for the test.
            unsafe { &*c.cast::<AtomicU32>() }.fetch_add(1, Relaxed);
        }
        let mut session = Session::new(48000.0, 256)?;
        let midi = session.controller_midi_input();
        let (first, second) = (AtomicU32::new(0), AtomicU32::new(0));
        let push = |session: &mut Session| {
            assert!(midi.push(1, &[0xB0, 1, 64]));
            session.take_controller_midi();
        };
        let context = |c: &AtomicU32| std::ptr::from_ref(c).cast_mut().cast::<c_void>();
        // SAFETY: a live session; the counters outlive it.
        unsafe { oscairn_session_set_controller_wake(&mut session, Some(count), context(&first)) };
        push(&mut session);
        // SAFETY: as above.
        unsafe { oscairn_session_set_controller_wake(&mut session, Some(count), context(&second)) };
        push(&mut session);
        // SAFETY: as above.
        unsafe { oscairn_session_set_controller_wake(&mut session, None, std::ptr::null_mut()) };
        push(&mut session);
        assert_eq!((first.load(Relaxed), second.load(Relaxed)), (1, 1), "each wake while set, none once cleared");
        Ok(())
    }

    /// A block that panics part-way leaves its outputs silent and sends no MIDI, not what was there before.
    #[test]
    fn a_panicking_block_is_silent() -> Result<(), String> {
        let mut session = Session::new(48000.0, 256)?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        let (mut left, mut right) = (vec![0.5f32; 256], vec![0.5f32; 256]);
        let outputs = [left.as_mut_ptr(), right.as_mut_ptr()];
        crate::session::PANIC_IN_BLOCK.store(true, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: a live audio side, two channels of 256 frames, no inputs, events or clocks.
        let played = unsafe {
            oscairn_session_audio_process_with(&mut audio, std::ptr::null(), 0, outputs.as_ptr(), 2, 256, std::ptr::null(), 0, std::ptr::null(), std::ptr::null(), 0)
        };
        assert!(!played, "the block failed");
        assert!(left.iter().chain(&right).all(|&x| x == 0.0), "and its outputs are silent");
        assert!(audio.midi_output().is_empty(), "with no MIDI out");
        Ok(())
    }

    /// A socket pair's end handed over as the engine host does for performance.reopen, as the platform's raw socket: a request
    /// written before a half-close is answered; past the client limit the end is refused and closed.
    #[test]
    fn a_socket_handed_over_is_served() -> Result<(), String> {
        use crate::local_transport::{socket_pair, wait_for, Stream, UnixStream, POLLIN};
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        let mut session = Session::new(48000.0, 256)?;
        let server = oscairn_server_new();
        let hand_over = || -> (bool, UnixStream) {
            let (theirs, ours) = socket_pair().unwrap();
            ours.set_read_timeout(Some(Duration::from_secs(5))).unwrap(); // macOS takes it only while the other end is open
            let socket = crate::sys::raw(&theirs);
            std::mem::forget(theirs); // the server's to close
            // SAFETY: a live server; an open socket nothing else uses.
            (unsafe { oscairn_server_adopt(server, socket) }, ours)
        };
        let (taken, mut ours) = hand_over();
        assert!(taken);
        ours.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session.hello\",\"params\":{}}\n").unwrap();
        ours.shutdown(std::net::Shutdown::Write).unwrap();
        let mut stream = Stream::new(ours).unwrap();
        let (mut lines, until) = (Vec::new(), Instant::now() + Duration::from_secs(5));
        while !stream.eof {
            assert!(Instant::now() < until, "the server neither answered nor closed");
            // SAFETY: both live, on this thread.
            unsafe { oscairn_server_poll(server, &mut session, 0) };
            let _ = wait_for(stream.raw().unwrap(), POLLIN, Instant::now() + Duration::from_millis(5));
            stream.read(1 << 20).unwrap();
            lines.extend(std::iter::from_fn(|| stream.line()));
        }
        let answers: Vec<_> = lines.iter().map(|l| String::from_utf8_lossy(l)).collect();
        assert!(matches!(answers.as_slice(), [one] if one.contains(r#""id":1,"result""#)), "one answer, then closed: {answers:?}");

        let kept: Vec<_> = (0..crate::local_socket::MAX_CLIENTS).map(|_| hand_over()).collect();
        assert!(kept.iter().all(|(taken, _)| *taken), "up to the limit");
        let (taken, mut ours) = hand_over();
        assert!(!taken, "past it, refused");
        let end = ours.read(&mut [0; 1]);
        assert!(matches!(&end, Ok(0)) || matches!(&end, Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset), "and closed: {end:?}");
        // SAFETY: made above, freed once.
        unsafe { oscairn_server_free(server) };
        Ok(())
    }
}
