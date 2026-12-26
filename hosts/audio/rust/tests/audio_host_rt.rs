// SPDX-License-Identifier: AGPL-3.0-or-later
// AudioEngine's callback allocates nothing: notes, clock out, MIDI clock in, more messages than a block takes, and a stream's
// first callback included. In a file of its own for its allocator.
#![cfg(feature = "host")]

use oscairn_audio_host::audio_host::{AudioEngine, Backend};
use oscairn_audio_host::channel_map::AudioConfiguration;
use oscairn_audio_host::null_backend::{Device, MidiPortInfo, NullBackend};
use oscairn_control::session::AudioSetting;
use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};
use oscairn_engine_core::graph::Port;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

struct Counting;
thread_local! { static COUNTING: Cell<bool> = const { Cell::new(false) }; }
static CALLS: AtomicU64 = AtomicU64::new(0);
fn count() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        CALLS.fetch_add(1, Relaxed);
    }
}
// SAFETY: forwards to the system allocator, counting what the rendering thread asks and gives back.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: as the system allocator's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        // SAFETY: as the system allocator's.
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: as the system allocator's.
        unsafe { System.realloc(pointer, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn render(backend: &NullBackend, blocks: u32) {
    let mut stream = backend.playing().expect("a stream plays");
    COUNTING.with(|c| c.set(true));
    for _ in 0..blocks {
        std::hint::black_box(stream.render());
    }
    COUNTING.with(|c| c.set(false));
}

/// The counter is the process's, so one test counts at a time.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn the_callback_allocates_nothing() -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    CALLS.store(0, Relaxed);
    let home = std::env::temp_dir().join(format!("oscairn-audio-host-rt-{}", std::process::id()));
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_DATA_HOME", &home);
    std::env::set_var("OSCAIRN_CONFIG_HOME", &home);
    let port = |id: &str| MidiPortInfo { identifier: id.into(), name: id.into() };
    let studio = Device { name: "Studio".into(), rates: vec![48000.0, 96000.0], sizes: vec![1300], channels: 4 }; // more than a block
    let backend = NullBackend::new(vec![studio], Vec::new(), false);
    backend.set_midi(vec![port("in")], vec![port("out")]);
    let mut config = AudioConfiguration::default();
    config.set_option("--buffer-frames", "1300").map_err(|e| e.message())?;
    let mut engine = AudioEngine::new(config, None, Some(Backend::Null(backend.clone())), |rate, frames, _| {
        let mut session = Session::with_layout(rate, frames, Vec::new(), vec![Port { id: 0, channels: 2 }])?;
        session.add_part("Keys", Default::default(), None)?;
        session.commit()?;
        Ok(session)
    })?;
    let play = br#"{"jsonrpc":"2.0","id":1,"method":"transport.set","params":{"playing":true,"clockOutputs":[{"kind":"all"}]}}"#;
    let reply = engine.with_session(|s| JsonRpc::new().dispatch(s, play)).unwrap_or_default();
    assert!(!reply.contains("\"error\""), "{reply}");
    // An Ableton Link session is followed too, on this computer's own interface.
    let ask = |engine: &mut AudioEngine, method: &str, params: &str| {
        let asked = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
        let reply = engine.with_session(|s| JsonRpc::new().dispatch(s, asked.as_bytes())).unwrap_or_default();
        json::parse(reply.as_bytes()).and_then(|v| v.member("result").cloned()).ok_or(reply)
    };
    let there = ask(&mut engine, "link.get", "{}")?;
    let Some(Value::Array(there)) = there.member("interfaces") else { return Err("no interfaces".into()) };
    let own = there.iter().find(|i| matches!(i.member("thisComputer"), Some(Value::Bool(true)))).and_then(|i| i.member("name"));
    let Some(Value::String(own)) = own else { return Err("no loopback".into()) };
    ask(&mut engine, "link.set", &format!(r#"{{"interfaces":["{own}"]}}"#))?;

    for stream in 0..2 {
        for block in 0..200u32 {
            let notes = if block % 50 == 49 { 2000 } else { 4 }; // at times more than the queue holds
            for note in 0..notes {
                backend.feed("in", &[if note % 2 == 0 { 0x90 } else { 0x80 }, (note % 128) as u8, 90]);
            }
            backend.feed("in", &[0xF8]);
            backend.feed("in", &[0xD0, 30]);
            render(&backend, 2);
            engine.service();
        }
        if stream == 0 {
            let rate = AudioSetting { sample_rate: Some(96000.0), ..AudioSetting::default() };
            engine.with_session(|s| s.set_audio(&rate)).map_err(|e| e.to_string())?;
        }
    }
    // The clock goes out when it is due, by the wall clock: the blocks above took a few milliseconds.
    let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
    engine.run(|| std::time::Instant::now() >= until, |_| {});
    assert!(!backend.sent().is_empty() && engine.with_session(|s| s.session_status()).midi_event_drops > 0, "the paths meant were taken");
    // A ramp arrives at once in a Link session, so it was followed: the callback says when each block is heard.
    ask(&mut engine, "transport.set", r#"{"tempo":61,"ramp":{"seconds":600}}"#)?;
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        engine.service();
        render(&backend, 1);
    }
    let now = ask(&mut engine, "transport.get", "{}")?;
    assert!(matches!(now.member("tempo"), Some(Value::Number(n)) if n.parse() == Ok(61.0)), "{now:?}");
    assert_eq!(CALLS.load(Relaxed), 0, "allocations and frees in the callback");
    drop(engine);
    let _ = std::fs::remove_dir_all(&home);
    Ok(())
}

/// callback_allocation_test: the startup Performance's synth sounding, the transport running and an audio input to hand over,
/// 4000 blocks of 128 frames; with OSCAIRN_TEST_PLUGINS, the build's plugins folder (ctest audio-rust sets it), else skipped.
#[test]
fn the_callback_allocates_nothing_with_notes_the_transport_and_an_input() -> Result<(), String> {
    let Some(plugins) = std::env::var_os("OSCAIRN_TEST_PLUGINS").filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_PLUGINS not set: skipped");
        return Ok(());
    };
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    CALLS.store(0, Relaxed);
    let home = std::env::temp_dir().join(format!("oscairn-audio-host-rt-input-{}", std::process::id()));
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_DATA_HOME", &home);
    std::env::set_var("OSCAIRN_CONFIG_HOME", &home);
    let device = |name: &str| Device { name: name.into(), rates: vec![48000.0], sizes: vec![128], channels: 2 };
    let backend = NullBackend::new(vec![device("Test")], vec![device("Test in")], false);
    let mut config = AudioConfiguration::default();
    config.set_option("--audio-inputs", "0,1").map_err(|e| e.message())?; // the callback has an input to hand over too
    let mut engine = AudioEngine::new(config, None, Some(Backend::Null(backend.clone())), |rate, frames, layout| {
        let ports = |ports: &[oscairn_audio_host::channel_map::AudioPort]| ports.iter().map(|p| Port { id: p.id, channels: p.channels }).collect();
        let names = |ports: &[oscairn_audio_host::channel_map::AudioPort]| ports.iter().map(|p| p.name.clone()).collect();
        Session::startup(rate, frames, ports(&layout.inputs), ports(&layout.outputs), names(&layout.inputs), names(&layout.outputs), std::path::Path::new(&plugins))
    })?;
    engine.run(|| true, |_| {}); // no tick yet
    let mut stream = backend.playing().ok_or("no stream is playing")?;
    assert_eq!(stream.info().input_channels, 2, "the device has the input");
    for request in [
        r#"{"jsonrpc":"2.0","id":1,"method":"transport.set","params":{"tempo":120,"playing":true}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"notes.send","params":{"on":true,"key":60,"velocity":0.8}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"notes.send","params":{"on":true,"key":64,"velocity":0.8}}"#,
    ] {
        let reply = engine.with_session(|s| JsonRpc::new().dispatch(s, request.as_bytes())).unwrap_or_default();
        assert!(!reply.contains("\"error\""), "{reply}");
    }
    let until = std::time::Instant::now() + std::time::Duration::from_millis(20);
    engine.run(|| std::time::Instant::now() >= until, |_| {}); // the control thread's side of it done
    for _ in 0..20 {
        stream.render(); // warmed up
    }
    let mut peak = 0.0f32;
    COUNTING.with(|c| c.set(true));
    for _ in 0..4000 {
        peak = stream.render().iter().fold(peak, |most, x| most.max(x.abs()));
    }
    COUNTING.with(|c| c.set(false));
    assert!(peak >= 0.01, "nothing sounded (peak {peak}), so the callback was not exercised");
    assert_eq!(CALLS.load(Relaxed), 0, "allocations and frees in the callback");
    drop(stream);
    drop(engine);
    let _ = std::fs::remove_dir_all(&home);
    Ok(())
}
