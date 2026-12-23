// SPDX-License-Identifier: AGPL-3.0-or-later
// What device_selection_test, device_channels_test and audio_recovery_test hear and time on the C++ engine, on AudioEngine's null
// devices: the startup Performance's synth, from the plugins folder of the build (OSCAIRN_TEST_PLUGINS, as ctest audio-rust sets it; unset,
// the tests say so and skip, as the control layer's fixture tests do). With OSCAIRN_PLUGIN_WORKER set, every plugin runs in a worker
// (ctest audio-rust-workers). No sound card and no MIDI port is opened.
#![cfg(feature = "host")]

use oscairn_audio_host::audio_host::{AudioEngine, Backend};
use oscairn_audio_host::channel_map::{AudioConfiguration, AudioPort};
use oscairn_audio_host::null_backend::{Device, NullBackend, PlayingStream};
use oscairn_control::session::SessionStatus;
use oscairn_control::{JsonRpc, Session};
use oscairn_engine_core::graph::Port;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A data folder of the test's own, never the user's; the environment is the process's, so one test at a time.
struct Home(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);
impl Home {
    fn new() -> Self {
        static ONE: Mutex<()> = Mutex::new(());
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = std::env::temp_dir().join(format!("oscairn-audio-sound-{}-{}", std::process::id(), NEXT.fetch_add(1, SeqCst)));
        std::fs::create_dir_all(&folder).expect("a folder of the test's own");
        std::env::set_var("OSCAIRN_DATA_HOME", &folder);
        std::env::set_var("OSCAIRN_CONFIG_HOME", &folder);
        Home(folder, one)
    }
    fn choice(&self) -> PathBuf {
        self.0.join("audio.json")
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The build's plugins folder, or none (said) where the test is not given one.
fn plugins() -> Option<PathBuf> {
    let folder = std::env::var_os("OSCAIRN_TEST_PLUGINS").filter(|p| !p.is_empty());
    if folder.is_none() {
        eprintln!("OSCAIRN_TEST_PLUGINS not set: skipped");
    }
    folder.map(PathBuf::from)
}

fn device(name: &str, rates: &[f64], sizes: &[u32], channels: u32) -> Device {
    Device { name: name.into(), rates: rates.into(), sizes: sizes.into(), channels }
}
/// Studio, Headphones and Broken, which refuses; those named. Unpaced: the test plays the device's callbacks.
fn fakes(names: &[&str]) -> NullBackend {
    let backend = NullBackend::new(names.iter().map(|name| fake(name)).collect(), Vec::new(), false);
    backend.set_refuse(|name| if name == "Broken" { "the fake device refuses to open".into() } else { String::new() });
    backend
}
fn fake(name: &str) -> Device {
    if name == "Headphones" {
        device(name, &[48000.0], &[128, 256], 2)
    } else {
        device(name, &[44100.0, 48000.0, 96000.0], &[64, 128, 256, 512], 2)
    }
}
fn config(options: &[(&str, &str)]) -> AudioConfiguration {
    let mut config = AudioConfiguration::default();
    for (name, value) in options {
        config.set_option(name, value).expect(name);
    }
    config
}
/// The engine with the startup Performance, as the shell makes it.
fn engine(plugins: &std::path::Path, config: AudioConfiguration, backend: Option<&NullBackend>) -> Result<AudioEngine, String> {
    AudioEngine::new(config, None, backend.map(|b| Backend::Null(b.clone())), |rate, frames, layout| {
        let ports = |ports: &[AudioPort]| ports.iter().map(|p| Port { id: p.id, channels: p.channels }).collect();
        let names = layout.outputs.iter().map(|p| p.name.clone()).collect();
        Session::startup(rate, frames, ports(&layout.inputs), ports(&layout.outputs), names, plugins)
    })
}
fn pump(engine: &mut AudioEngine, ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    engine.run(|| Instant::now() >= until, |_| {});
}
fn wait(engine: &mut AudioEngine, seconds: u64, mut done: impl FnMut(&mut AudioEngine) -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < until {
        if done(engine) {
            return true;
        }
        pump(engine, 10);
    }
    false
}
fn status(engine: &mut AudioEngine) -> SessionStatus {
    engine.with_session(|s| s.session_status())
}
/// The raw reply, errors included.
fn reply(engine: &mut AudioEngine, method: &str, params: &str) -> String {
    let request = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"{method}\",\"params\":{params}}}");
    engine.with_session(|s| JsonRpc::new().dispatch(s, request.as_bytes())).unwrap_or_default()
}
fn call(engine: &mut AudioEngine, method: &str, params: &str) -> String {
    let reply = reply(engine, method, params);
    assert!(!reply.contains("\"error\""), "{method}: {reply}");
    reply
}
/// The number after `key` in a reply.
fn number(reply: &str, key: &str) -> f64 {
    let start = reply.find(key).unwrap_or_else(|| panic!("{key} in {reply}")) + key.len();
    let end = reply[start..].find(|c: char| !(c.is_ascii_digit() || "-+.eE".contains(c))).map_or(reply.len(), |n| start + n);
    reply[start..end].parse().unwrap_or_else(|_| panic!("a number after {key} in {reply}"))
}
fn beat(engine: &mut AudioEngine) -> f64 {
    number(&call(engine, "transport.get", "{}"), "\"beat\":")
}
fn note(engine: &mut AudioEngine, on: bool, key: u8) {
    if on {
        call(engine, "notes.send", &format!("{{\"on\":true,\"key\":{key},\"velocity\":0.8}}"));
    } else {
        call(engine, "notes.send", &format!("{{\"on\":false,\"key\":{key}}}"));
    }
}
fn playing(backend: &NullBackend) -> PlayingStream {
    backend.playing().expect("a stream plays")
}
/// Seconds of the device's left channel, playing its callbacks.
fn render(backend: &NullBackend, seconds: f64) -> Vec<f32> {
    let mut stream = playing(backend);
    let (rate, frames) = (stream.info().rate, stream.info().frames);
    let mut out = Vec::new();
    while (out.len() as f64) < seconds * rate {
        out.extend_from_slice(stream.render().get(..frames as usize).unwrap_or_default());
    }
    out
}
fn rms(x: &[f32], from: usize) -> f64 {
    let tail = x.get(from..).unwrap_or_default();
    if tail.is_empty() {
        return 0.0;
    }
    (tail.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / tail.len() as f64).sqrt()
}
/// The frequency between 150 and 400 Hz whose period repeats best (autocorrelation), from 0.2 s on.
fn pitch(x: &[f32], rate: f64) -> f64 {
    let (from, length) = ((rate * 0.2) as usize, (rate * 0.1) as usize);
    if x.len() < from + length + (rate / 150.0) as usize + 1 {
        return 0.0;
    }
    let (mut best, mut lag) = (-1.0, 1);
    for l in (rate / 400.0) as usize..=(rate / 150.0) as usize {
        let (mut sum, mut a, mut b) = (0.0, 0.0, 0.0);
        for i in from..from + length {
            let (p, q) = (f64::from(x[i]), f64::from(x[i + l]));
            (sum, a, b) = (sum + p * q, a + p * p, b + q * q);
        }
        let r = sum / (a * b + 1e-30).sqrt();
        if r > best {
            (best, lag) = (r, l);
        }
    }
    rate / lag as f64
}
fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |most, v| most.max(v.abs()))
}
fn workers_only_when_given_one(e: &mut AudioEngine) {
    assert_eq!(!status(e).workers.is_empty(), std::env::var_os("OSCAIRN_PLUGIN_WORKER").is_some(), "the plugins run in workers only when given one");
}

#[test]
fn an_eight_channel_device_plays_the_main_in_channels_0_and_1_and_a_device_that_comes_later_plays() -> Result<(), String> {
    let Some(plugins) = plugins() else { return Ok(()) };
    let _home = Home::new();
    let backend = NullBackend::new(vec![device("Interface", &[48000.0], &[128], 8)], Vec::new(), false);
    let mut e = engine(&plugins, AudioConfiguration::default(), Some(&backend))?;
    pump(&mut e, 20);
    assert_eq!(playing(&backend).info().output_channels, 8, "the device opens with its 8 channels");
    let s = status(&mut e);
    assert!(s.audio_ready && s.audio_outputs.len() == 2 && s.audio_outputs[1].available, "and plays: the engine's stereo main is mapped");
    note(&mut e, true, 60);
    pump(&mut e, 20);
    let mut peaks = [0.0f32; 8];
    for _ in 0..200 {
        let mut stream = playing(&backend);
        stream.render();
        for (c, most) in peaks.iter_mut().enumerate() {
            *most = (*most).max(peak(stream.output(c as u32).ok_or("an output channel")?));
        }
    }
    assert!(peaks[0] > 0.01 && peaks[1] > 0.01, "the main sounds in channels 0 and 1: {peaks:?}");
    assert!(peaks[2..].iter().all(|&p| p == 0.0), "the other channels are silent: {peaks:?}");
    drop(e);

    // No device at all: the engine is up with no audio, says so, and plays on the device that appears.
    let backend = fakes(&[]);
    let mut e = engine(&plugins, AudioConfiguration::default(), Some(&backend))?;
    pump(&mut e, 100);
    let s = status(&mut e);
    assert!(!s.audio_ready && s.audio_device.is_empty() && s.notices.iter().any(|n| n.contains("No audio device opened")), "{:?}", s.notices);
    call(&mut e, "transport.get", "{}"); // the session answers
    backend.change(vec![device("Studio", &[48000.0], &[128], 2)]);
    assert!(wait(&mut e, 3, |e| status(e).audio_ready), "a device that appears later opens");
    assert_eq!(status(&mut e).audio_device, "Studio");
    note(&mut e, true, 60);
    pump(&mut e, 20);
    assert!(peak(&render(&backend, 0.25)) > 0.01, "and plays");
    Ok(())
}

#[test]
fn a_new_rate_a_switch_with_a_note_held_and_a_failed_open_keep_the_sound() -> Result<(), String> {
    let Some(plugins) = plugins() else { return Ok(()) };
    let home = Home::new();
    let backend = fakes(&["Studio", "Headphones", "Broken"]);
    let mut e = engine(&plugins, config(&[]), Some(&backend))?;
    // Its external controllers: every MIDI input it has, as the status names them.
    let ports = call(&mut e, "controllers.inputs", "{}");
    let inputs = status(&mut e).midi_inputs.len();
    assert_eq!(ports.matches("\"name\"").count(), inputs, "the engine lists its MIDI inputs' controller profiles: {ports}");
    assert!(call(&mut e, "session.status", "{}").contains("\"midiPortList\""));

    // A new rate: every plugin activated again at it, key 57 still at 220 Hz.
    let set = call(&mut e, "audio.set", r#"{"sampleRate":96000}"#);
    pump(&mut e, 20);
    assert_eq!((number(&set, "\"sampleRate\":"), status(&mut e).sample_rate), (96000.0, 96000.0), "the device runs at 96 kHz");
    assert_eq!(e.with_session(|s| s.sample_rate()), 96000.0, "the Session runs at 96 kHz");
    workers_only_when_given_one(&mut e);
    call(&mut e, "graph.enable", r#"{"node":"delay","enabled":false}"#);
    note(&mut e, true, 57);
    let measured = pitch(&render(&backend, 0.5), 96000.0);
    assert!((measured - 220.0).abs() < 3.0, "key 57 at 220 Hz at 96 kHz, measured {measured}");
    note(&mut e, false, 57);
    render(&backend, 1.0);

    // Refused, each with RPC code -32602, and nothing changed.
    for bad in [r#"{"sampleRate":12345}"#, r#"{"bufferSize":100}"#, r#"{"output":"Nowhere"}"#, r#"{"input":"Microphone"}"#, r#"{"rate":48000}"#, r#"{"output":"Headphones","sampleRate":96000}"#] {
        let refused = reply(&mut e, "audio.set", bad);
        assert!(refused.contains("\"code\":-32602"), "refused with -32602: {bad}: {refused}");
    }
    assert!(call(&mut e, "audio.devices", "{}").contains("\"output\":\"Studio\"") && playing(&backend).info().rate == 96000.0, "a refusal changes nothing");

    // A switch with a note held: the note plays on and is released.
    assert_eq!(number(&call(&mut e, "audio.set", r#"{"sampleRate":48000,"bufferSize":256}"#), "\"bufferSize\":"), 256.0);
    note(&mut e, true, 57);
    let held = rms(&render(&backend, 0.3), (48000.0 * 0.1) as usize);
    let switched = call(&mut e, "audio.set", r#"{"output":"Headphones"}"#);
    assert!(switched.contains("\"output\":\"Headphones\"") && switched.contains("\"source\":\"user\""), "{switched}");
    assert_eq!(playing(&backend).info().output, "Headphones");
    let after = rms(&render(&backend, 0.2), 0);
    assert!(held > 0.01 && after > held * 0.5, "the held note plays on after the switch: {held}, {after}");
    note(&mut e, false, 57);
    let released = rms(&render(&backend, 2.0), (48000.0 * 1.8) as usize);
    assert!(released < held * 0.01, "the note is released after the switch: {released}");

    // A device that fails to open: the last one plays again, says so with -32005, and sounds.
    let failed = reply(&mut e, "audio.set", r#"{"output":"Broken"}"#);
    assert!(failed.contains("\"code\":-32005") && failed.contains("Broken did not open: the fake device refuses to open; Headphones plays again"), "{failed}");
    assert!(call(&mut e, "audio.devices", "{}").contains("\"output\":\"Headphones\"") && playing(&backend).info().output == "Headphones");
    pump(&mut e, 20);
    let s = status(&mut e);
    assert!(s.audio_ready && s.audio_device == "Headphones", "and plays");
    note(&mut e, true, 60);
    assert!(rms(&render(&backend, 0.3), (48000.0 * 0.1) as usize) > 0.01, "it sounds");
    note(&mut e, false, 60);
    assert!(home.choice().is_file(), "the choice is saved in the data folder");
    Ok(())
}

#[test]
fn the_null_device_plays_at_the_pace_of_the_wall_clock_and_misses_no_deadline() -> Result<(), String> {
    let Some(plugins) = plugins() else { return Ok(()) };
    let home = Home::new();
    let mut e = engine(&plugins, config(&[("--audio", "null")]), None)?;
    pump(&mut e, 50);
    let s = status(&mut e);
    assert!(s.audio_device == "null" && s.audio_ready, "the null device plays");
    let meter = |e: &mut AudioEngine| -> f64 {
        let meters = call(e, "parts.meters", "{}");
        meters.match_indices("\"peak\":").map(|(at, _)| number(&meters[at..], "\"peak\":")).fold(0.0, f64::max)
    };
    // A note sent reaches the synth: the parts' meters move from silence.
    let quiet = meter(&mut e);
    note(&mut e, true, 60);
    pump(&mut e, 300);
    let sounding = meter(&mut e);
    note(&mut e, false, 60);
    assert!(quiet == 0.0 && sounding > 0.01, "a note sent moves the parts' meters: {quiet}, {sounding}");
    // At pace: the beat follows the wall clock (120 bpm, two beats a second), no block missing its deadline.
    call(&mut e, "transport.set", r#"{"tempo":120,"playing":true}"#);
    let (began, first) = (Instant::now(), beat(&mut e));
    pump(&mut e, 2000);
    let (beats, seconds) = (beat(&mut e) - first, began.elapsed().as_secs_f64());
    call(&mut e, "transport.set", r#"{"playing":false}"#);
    assert!((beats - 2.0 * seconds).abs() < 0.2 * seconds, "blocks rendered at real-time pace: {beats} beats in {seconds} s");
    let s = status(&mut e);
    assert_eq!(s.deadline_misses, 0, "no deadline missed (late callbacks {})", s.audio_underruns);
    assert!(!home.choice().exists(), "nothing is saved as the user's");
    Ok(())
}

#[test]
fn a_device_that_stops_is_opened_again_with_the_performance_as_it_was_on_the_exact_schedule() -> Result<(), String> {
    let Some(plugins) = plugins() else { return Ok(()) };
    let _home = Home::new();
    let backend = NullBackend::new(vec![device("null", &[48000.0], &[128], 2)], Vec::new(), true);
    let refuse = Arc::new(AtomicBool::new(false));
    let opened = Arc::new(AtomicU32::new(0));
    backend.set_refuse({
        let (refuse, opened) = (refuse.clone(), opened.clone());
        move |_| {
            if refuse.load(SeqCst) {
                return "not back yet".into();
            }
            opened.fetch_add(1, SeqCst);
            String::new()
        }
    });
    let mut e = engine(&plugins, config(&[("--audio", "null")]), Some(&backend))?;
    let notices = |e: &mut AudioEngine| status(e).notices.join("\n");
    call(&mut e, "transport.set", r#"{"tempo":120,"playing":true}"#);
    pump(&mut e, 300);
    let before = beat(&mut e);
    pump(&mut e, 300);
    assert!(opened.load(SeqCst) == 1 && beat(&mut e) > before && status(&mut e).audio_ready, "the device plays");

    let graph = call(&mut e, "graph.get", "{}");
    // Its thread ends: within a second it is opened again and plays on.
    playing(&backend).freeze();
    pump(&mut e, 1500);
    let after = beat(&mut e);
    pump(&mut e, 300);
    assert!(opened.load(SeqCst) == 2 && beat(&mut e) > after, "a device that stopped calling back is opened again and plays: opened {}", opened.load(SeqCst));
    assert_eq!(call(&mut e, "graph.get", "{}"), graph, "the Performance as it was, its plugins kept");
    assert!(status(&mut e).audio_ready && notices(&mut e).contains("stopped and was opened again (1 try)"), "{}", notices(&mut e));

    // One that will not open again: three tries at once, half a second apart, then every 10 s.
    refuse.store(true, SeqCst);
    playing(&backend).freeze();
    pump(&mut e, 2500);
    assert!(!status(&mut e).audio_ready && notices(&mut e).contains("opening it again, try 3"), "tried three times, said meanwhile: {}", notices(&mut e));
    pump(&mut e, 4000);
    assert!(notices(&mut e).contains("try 3") && !notices(&mut e).contains("try 4"), "then not for 10 s");
    refuse.store(false, SeqCst);
    pump(&mut e, 7000);
    let back = beat(&mut e);
    pump(&mut e, 300);
    assert!(opened.load(SeqCst) == 3 && beat(&mut e) > back && status(&mut e).audio_ready && notices(&mut e).contains("(4 tries)"), "and back at the slow try once it opens: {}", notices(&mut e));
    Ok(())
}

#[test]
fn a_note_from_a_midi_input_is_heard_and_a_device_at_another_rate_is_refused() -> Result<(), String> {
    let Some(plugins) = plugins() else { return Ok(()) };
    let _home = Home::new();
    let off = NullBackend::new(vec![device("Test", &[44100.0], &[128], 2)], Vec::new(), false);
    off.set_rate_override(Some(44100.0)); // opens at its own rate, whatever is asked
    let refused = engine(&plugins, config(&[("--sample-rate", "48000")]), Some(&off)).err().unwrap_or_default();
    assert!(refused.contains("the audio device runs at 44100 Hz, not the 48000 Hz asked for"), "{refused}");

    let backend = NullBackend::new(vec![device("Test", &[48000.0], &[128], 2)], Vec::new(), false);
    backend.set_midi(vec![oscairn_audio_host::null_backend::MidiPortInfo { identifier: "in-1".into(), name: "Keys".into() }], Vec::new());
    let mut e = engine(&plugins, config(&[]), Some(&backend))?;
    pump(&mut e, 20);
    let source = status(&mut e).midi_inputs[0].source;
    backend.feed("in-1", &[0x90, 60, 100]);
    let heard = peak(&render(&backend, 100.0 * 128.0 / 48000.0));
    pump(&mut e, 20);
    assert_eq!(status(&mut e).held_notes, [(source, vec![60])], "the note is held, on the input's source");
    assert!(heard > 0.01, "and heard: {heard}");
    Ok(())
}
