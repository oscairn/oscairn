// SPDX-License-Identifier: AGPL-3.0-or-later
// AudioEngine on null devices, as device_selection_test, device_channels_test, audio_recovery_test and midi_engine_test ask of
// the C++ one: no sound card and no MIDI port is opened. An empty Session: no plugin is needed.
#![cfg(feature = "host")]

use oscairn_audio_host::audio_host::{AudioEngine, Backend};
use oscairn_audio_host::channel_map::AudioConfiguration;
use oscairn_audio_host::null_backend::{Device, MidiPortInfo, NullBackend, PlayingStream};
use oscairn_control::session::{AudioDevices, AudioSetting, HostError, Lamp, Lamps, SessionStatus};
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
        let folder = std::env::temp_dir().join(format!("oscairn-audio-host-{}-{}", std::process::id(), NEXT.fetch_add(1, SeqCst)));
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

fn device(name: &str, rates: &[f64], sizes: &[u32], channels: u32) -> Device {
    Device { name: name.into(), rates: rates.into(), sizes: sizes.into(), channels }
}
/// Studio, Headphones and Broken, which refuses; those named.
fn fakes(names: &[&str]) -> NullBackend {
    let backend = NullBackend::new(names.iter().map(|name| fake(name)).collect(), Vec::new(), false);
    backend.set_refuse(|name| if name == "Broken" { "the fake device refuses to open".into() } else { String::new() });
    backend
}
fn fake(name: &str) -> Device {
    if name == "Headphones" {
        device(name, &[48000.0], &[128, 256], 2)
    } else {
        device(name, &[48000.0, 44100.0, 96000.0], &[128, 64, 256, 512], 2)
    }
}
fn config(options: &[(&str, &str)]) -> AudioConfiguration {
    let mut config = AudioConfiguration::default();
    for (name, value) in options {
        config.set_option(name, value).expect(name);
    }
    config
}
fn engine(config: AudioConfiguration, backend: Option<&NullBackend>) -> Result<AudioEngine, String> {
    AudioEngine::new(config, None, backend.map(|b| Backend::Null(b.clone())), |rate, frames, layout| {
        let ports = |ports: &[oscairn_audio_host::channel_map::AudioPort]| ports.iter().map(|p| Port { id: p.id, channels: p.channels }).collect();
        Session::with_layout(rate, frames, ports(&layout.inputs), ports(&layout.outputs))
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
fn devices(engine: &mut AudioEngine) -> AudioDevices {
    engine.with_session(|s| s.audio_devices()).expect("the Session has an audio host")
}
fn set(engine: &mut AudioEngine, setting: AudioSetting) -> Result<AudioDevices, String> {
    engine.with_session(|s| s.set_audio(&setting)).map_err(|e| e.to_string())
}
fn output(name: &str) -> AudioSetting {
    AudioSetting { output: Some(name.into()), ..AudioSetting::default() }
}
fn rate(rate: f64) -> AudioSetting {
    AudioSetting { sample_rate: Some(rate), ..AudioSetting::default() }
}
fn names(d: &AudioDevices) -> Vec<&str> {
    d.outputs.iter().map(|d| d.name.as_str()).collect()
}
fn playing(backend: &NullBackend) -> PlayingStream {
    backend.playing().expect("a stream plays")
}
fn render(backend: &NullBackend, blocks: u32) {
    for _ in 0..blocks {
        playing(backend).render();
    }
}
fn request(engine: &mut AudioEngine, method: &str, params: &str) -> String {
    let request = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"{method}\",\"params\":{params}}}");
    let reply = engine.with_session(|s| JsonRpc::new().dispatch(s, request.as_bytes())).unwrap_or_default();
    assert!(!reply.contains("\"error\""), "{method}: {reply}");
    reply
}

#[test]
fn a_device_is_listed_set_refused_and_restored() -> Result<(), String> {
    let home = Home::new();
    let backend = fakes(&["Studio", "Headphones", "Broken"]);
    let mut e = engine(config(&[]), Some(&backend))?;
    let d = devices(&mut e);
    assert_eq!((names(&d), d.output.as_str(), d.source.as_str(), d.fixed, d.inputs.len()), (vec!["Studio", "Headphones", "Broken"], "Studio", "default", false, 0));
    assert_eq!((d.outputs[0].sample_rates.len(), d.outputs[1].buffer_sizes.as_slice()), (3, &[128, 256][..]), "another device's, asked without opening it");

    // A new rate: the Session has it before the stream is heard.
    assert_eq!(set(&mut e, rate(96000.0))?.sample_rate, 96000.0);
    assert_eq!((e.with_session(|s| s.sample_rate()), playing(&backend).info().rate), (96000.0, 96000.0));
    pump(&mut e, 20);
    let s = status(&mut e);
    assert_eq!((s.audio_ready, s.sample_rate, s.audio_device.as_str()), (true, 96000.0, "Studio"));

    let refused = set(&mut e, rate(12345.0)).unwrap_err();
    assert_eq!(refused, "12345 Hz is not a sample rate Studio offers (48000, 44100, 96000)");
    assert!(matches!(e.with_session(|s| s.set_audio(&rate(12345.0))), Err(HostError::Invalid(_))), "what was asked is at fault, not the device");
    assert_eq!(playing(&backend).info().rate, 96000.0, "a refusal changes nothing");
    assert!(set(&mut e, output("Nowhere")).is_err() && set(&mut e, AudioSetting { input: Some("Microphone".into()), ..AudioSetting::default() }).is_err());

    let d = set(&mut e, AudioSetting { sample_rate: Some(48000.0), buffer_size: Some(256), output: Some("Headphones".into()), input: None })?;
    assert_eq!((d.output.as_str(), d.source.as_str(), d.sample_rate, d.buffer_size), ("Headphones", "user", 48000.0, 256));
    let failed = set(&mut e, output("Broken")).unwrap_err();
    assert_eq!(failed, "Broken did not open: the fake device refuses to open; Headphones plays again, as it was");
    assert_eq!(playing(&backend).info().output, "Headphones");
    pump(&mut e, 20);
    assert!(status(&mut e).audio_ready);
    drop(e);
    assert!(backend.playing().is_none(), "the engine closed its device");

    // The next start opens the saved choice; one that is missing falls back to the profile's, then the default, saying why.
    assert!(home.choice().is_file());
    let d = devices(&mut engine(config(&[]), Some(&backend))?);
    assert_eq!((d.output.as_str(), d.source.as_str(), d.sample_rate, d.buffer_size, d.notice.as_str()), ("Headphones", "user", 48000.0, 256, ""));
    let d = devices(&mut engine(config(&[("--output-device", "Studio")]), Some(&fakes(&["Studio"])))?);
    assert_eq!((d.output.as_str(), d.source.as_str()), ("Studio", "profile"));
    assert!(d.notice.starts_with("the device chosen Headphones did not open: "), "{}", d.notice);
    let d = devices(&mut engine(config(&[("--output-device", "Gone")]), Some(&fakes(&["Studio"])))?);
    assert_eq!((d.output.as_str(), d.source.as_str()), ("Studio", "default"));
    assert!(d.notice.contains("; the profile's device Gone did not open: "), "{}", d.notice);
    Ok(())
}

#[test]
fn a_hostile_choice_file_is_no_choice() -> Result<(), String> {
    let home = Home::new();
    let kept = |text: &str| -> Result<(String, f64, u32), String> {
        std::fs::write(home.choice(), text).map_err(|e| e.to_string())?;
        let d = devices(&mut engine(config(&[]), Some(&fakes(&["Studio", "Headphones"])))?);
        Ok((d.output, d.sample_rate, d.buffer_size))
    };
    let default = ("Studio".to_owned(), 48000.0, 128);
    let deep = "[".repeat(100_000);
    for text in ["", "{", "[1]", "{\"output\":\"Headphones\"}", "{\"format\":\"other\",\"output\":\"Headphones\"}", &deep] {
        assert_eq!(kept(text)?, default, "{}", &text[..text.len().min(60)]);
    }
    for values in ["\"sampleRate\":1e300,\"bufferSize\":2147483647", "\"sampleRate\":-1,\"bufferSize\":-1", "\"sampleRate\":\"x\",\"bufferSize\":1.5,\"output\":7"] {
        assert_eq!(kept(&format!("{{\"format\":\"oscairn.audio\",{values}}}"))?, default, "{values}");
    }
    assert_eq!(kept("{\"format\":\"oscairn.audio\",\"output\":\"Headphones\",\"bufferSize\":256}")?, ("Headphones".to_owned(), 48000.0, 256));
    Ok(())
}

#[test]
fn a_profiles_channel_map_fixes_the_device_and_is_never_left_out() -> Result<(), String> {
    let _home = Home::new();
    let profile = [("--output-device", "Studio"), ("--audio-outputs", "0,1"), ("--sample-rate", "48000")];
    let backend = fakes(&["Studio", "Headphones"]);
    let mut e = engine(config(&profile), Some(&backend))?;
    let d = devices(&mut e);
    assert_eq!((d.fixed, d.source.as_str(), names(&d), d.outputs[0].sample_rates.as_slice()), (true, "profile", vec!["Studio"], &[48000.0][..]));
    assert!(set(&mut e, output("Headphones")).is_err() && set(&mut e, rate(96000.0)).is_err());
    assert_eq!(set(&mut e, AudioSetting { buffer_size: Some(64), ..AudioSetting::default() })?.buffer_size, 64);

    // The device goes: nothing else plays in its place.
    backend.change(vec![fake("Headphones")]);
    pump(&mut e, 30);
    assert_eq!(devices(&mut e).notice, "Studio went away; the profile fixes the device, so nothing plays");
    drop(e);

    // A map past the device's channels: a stand-in, said, and never another device.
    let mut e = engine(config(&[("--audio-outputs", "0,5")]), Some(&fakes(&["Studio"])))?;
    let s = status(&mut e);
    assert!(!s.audio_ready && s.notices[0].contains("the default device did not open: it lacks the channels asked for"), "{:?}", s.notices);
    Ok(())
}

// The audio input is missing or too small (#830): the output plays on without it, said in audio.devices and in the status's
// inputs, and tried again with the next choice. An input the user chooses there must open, or what played before does.
#[test]
fn a_missing_audio_input_is_silent_and_the_output_plays() -> Result<(), String> {
    let _home = Home::new();
    let mic = |name: &str, channels: u32| Device { channels, ..fake(name) };
    let takes = config(&[("--audio-inputs", "0,1")]);
    let there = |e: &mut AudioEngine| status(e).audio_inputs.iter().map(|i| i.available).collect::<Vec<_>>();
    // Whether the Session is played: its transport moves.
    let plays = |e: &mut AudioEngine, backend: &NullBackend| {
        e.with_session(|s| s.set_playing(true));
        render(backend, 4);
        let from = e.with_session(|s| s.transport_state().beat);
        render(backend, 20);
        e.with_session(|s| s.transport_state().beat) > from
    };

    let backend = NullBackend::new(vec![fake("Studio")], vec![mic("Mic", 2), mic("Narrow", 1)], false);
    let mut e = engine(takes.clone(), Some(&backend))?;
    let d = devices(&mut e);
    assert_eq!((d.input.as_str(), d.notice.as_str(), there(&mut e), plays(&mut e, &backend)), ("Mic", "", vec![true, true], true));
    let input = |name: &str| AudioSetting { input: Some(name.into()), ..AudioSetting::default() };
    let refused = set(&mut e, input("Narrow")).unwrap_err();
    assert!(refused.contains("the audio input Narrow lacks the channels asked for") && refused.contains("plays again"), "{refused}");
    assert_eq!((devices(&mut e).input.as_str(), there(&mut e), plays(&mut e, &backend)), ("Mic", vec![true, true], true));
    drop(e);

    for (inputs, why) in [(vec![], "no audio input device"), (vec![mic("Narrow", 1)], "lacks the channels")] {
        let backend = NullBackend::new(vec![fake("Studio")], inputs, false);
        let mut e = engine(takes.clone(), Some(&backend))?;
        let d = devices(&mut e);
        assert!(d.notice.contains("No audio input, so it is silent: the ") && d.notice.contains(why), "{}", d.notice);
        let s = status(&mut e);
        assert_eq!((s.audio_ready, s.audio_device.as_str(), d.input.as_str(), there(&mut e)), (true, "Studio", "", vec![false, false]));
        assert!(plays(&mut e, &backend), "{why}");
        let d = set(&mut e, rate(96000.0))?;
        assert!(d.sample_rate == 96000.0 && d.notice.contains(why), "another choice still can be made: {}", d.notice);
        assert!(plays(&mut e, &backend), "{why}, at another rate");
    }
    Ok(())
}

#[test]
fn no_device_keeps_the_engine_up_until_one_comes_and_one_that_goes_is_replaced() -> Result<(), String> {
    let _home = Home::new();
    let backend = fakes(&[]);
    let mut e = engine(config(&[]), Some(&backend))?;
    pump(&mut e, 50);
    let s = status(&mut e);
    assert!(!s.audio_ready && s.audio_device.is_empty() && s.notices[0].starts_with("No audio device opened, so nothing sounds: "), "{:?}", s.notices);

    backend.change(vec![device("Interface", &[44100.0], &[128], 8)]);
    assert!(wait(&mut e, 5, |e| status(e).audio_ready), "a device that comes later opens");
    let s = status(&mut e);
    assert_eq!((s.audio_device.as_str(), s.sample_rate, s.notices[0].as_str()), ("Interface", 44100.0, "The audio device Interface opened"));
    assert_eq!(e.with_session(|s| s.sample_rate()), 44100.0, "the Session moved from the stand-in's rate");
    assert_eq!(playing(&backend).info().output_channels, 8);

    let changes = status(&mut e).audio_device_list;
    backend.change(vec![fake("Studio")]);
    assert!(wait(&mut e, 5, |e| status(e).audio_device == "Studio"));
    let d = devices(&mut e);
    assert_eq!((d.notice.as_str(), d.source.as_str()), ("Interface went away; Studio plays instead", "default"));
    assert!(status(&mut e).audio_device_list > changes, "and clients see the list changed");
    Ok(())
}

// The only device unplugged and plugged in again: it plays again without a restart or a choice made anew.
#[test]
fn the_last_device_that_goes_plays_again_when_it_comes_back() -> Result<(), String> {
    let _home = Home::new();
    let backend = fakes(&["Studio"]);
    let mut e = engine(config(&[]), Some(&backend))?;
    pump(&mut e, 30);
    assert_eq!(status(&mut e).audio_device, "Studio");

    backend.change(Vec::new());
    pump(&mut e, 50);
    let s = status(&mut e);
    assert!(!s.audio_ready && s.notices.iter().any(|n| n == "Studio went away; no audio device is open; trying again"), "{:?}", s.notices);

    backend.change(vec![fake("Studio")]);
    assert!(wait(&mut e, 5, |e| status(e).audio_ready), "{:?}", status(&mut e).notices);
    let s = status(&mut e);
    assert_eq!((s.audio_device.as_str(), s.notices[0].as_str()), ("Studio", "The audio device Studio opened"));
    Ok(())
}

#[test]
fn a_device_that_stops_is_opened_again() -> Result<(), String> {
    let _home = Home::new();
    let backend = NullBackend::new(vec![fake("Studio")], Vec::new(), true);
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
    let mut e = engine(config(&[]), Some(&backend))?;
    pump(&mut e, 200);
    assert!(status(&mut e).audio_ready && opened.load(SeqCst) == 1, "it plays, opened once");

    playing(&backend).freeze();
    assert!(wait(&mut e, 5, |e| status(e).notices.iter().any(|n| n == "The audio device Studio stopped and was opened again (1 try)")), "{:?}", status(&mut e).notices);
    assert!(status(&mut e).audio_ready && opened.load(SeqCst) == 2);

    refuse.store(true, SeqCst);
    playing(&backend).freeze();
    assert!(wait(&mut e, 5, |e| status(e).notices.iter().any(|n| n.ends_with("opening it again, try 2"))), "{:?}", status(&mut e).notices);
    assert!(!status(&mut e).audio_ready, "said meanwhile");
    refuse.store(false, SeqCst);
    assert!(wait(&mut e, 5, |e| status(e).audio_ready), "{:?}", status(&mut e).notices);
    assert_eq!(status(&mut e).notices[0], "The audio device Studio stopped and was opened again (3 tries)");
    Ok(())
}

#[test]
fn the_null_device_is_the_only_one_with_no_midi_and_saves_nothing() -> Result<(), String> {
    let home = Home::new();
    let ports = NullBackend::new(vec![fake("null")], Vec::new(), true);
    ports.set_midi(vec![port("in-1", "Keys")], vec![port("out-1", "Module")]);
    let s = status(&mut engine(config(&[("--audio", "null")]), Some(&ports))?);
    assert!(s.midi_inputs.is_empty() && s.midi_outputs.is_empty(), "a port there is not opened");

    let mut e = engine(config(&[("--audio", "null"), ("--sample-rate", "32000")]), None)?;
    pump(&mut e, 100);
    let d = devices(&mut e);
    assert_eq!((d.output.as_str(), d.source.as_str(), d.fixed, names(&d), d.sample_rate), ("null", "null", true, vec!["null"], 32000.0));
    let s = status(&mut e);
    assert!(s.audio_ready && s.midi_inputs.is_empty() && s.midi_outputs.is_empty(), "no MIDI port is open");
    assert_eq!(set(&mut e, output("Studio")).unwrap_err(), "--audio null fixes the audio device: null");
    assert_eq!(set(&mut e, AudioSetting { buffer_size: Some(256), ..AudioSetting::default() })?.buffer_size, 256);
    assert!(!home.choice().exists(), "nothing is saved as the user's");
    Ok(())
}

#[test]
fn what_this_build_does_not_read_is_refused_before_a_device_opens() {
    let _home = Home::new();
    let backend = fakes(&["Studio"]);
    let refused = |options: &[(&str, &str)]| engine(config(options), Some(&backend)).err().unwrap_or_default();
    if !cfg!(feature = "roland-fantom0") {
        assert_eq!(refused(&[("--panel-device", "/dev/panel"), ("--panel-map", "map.json")]), "this build reads no panel (OSCAIRN_ROLAND_FANTOM0 is off)");
        assert_eq!(refused(&[("--keyboard-device", "/dev/keys")]), "this build reads no keyboard (OSCAIRN_ROLAND_FANTOM0 is off)");
    }
    if !cfg!(all(feature = "roland-fantom0", target_os = "linux")) {
        assert_eq!(refused(&[("--input-keys", "keys"), ("--input-key-map", "30=play")]), "this build reads no input keys (OSCAIRN_ROLAND_FANTOM0 on Linux)");
    }
    assert_ne!(refused(&[("--controller", "/nowhere/controller.json")]), "");
    assert!(backend.playing().is_none());
}

fn port(identifier: &str, name: &str) -> MidiPortInfo {
    MidiPortInfo { identifier: identifier.into(), name: name.into() }
}
/// (source, name) of each input the status lists.
fn inputs(e: &mut AudioEngine) -> Vec<(u8, String)> {
    status(e).midi_inputs.into_iter().map(|i| (i.source, i.name)).collect()
}

/// MIDI clock in from the inputs: Start, clock and Song Position are followed, but not from an input ignored (its device's
/// other port sends the same), nor a Song Position that is none.
#[test]
fn a_clock_is_followed_unless_its_input_is_ignored() -> Result<(), String> {
    let _home = Home::new();
    let backend = NullBackend::new(vec![fake("Studio")], Vec::new(), false);
    backend.set_midi(vec![port("in-1", "Sequencer"), port("in-2", "Sequencer Copy")], Vec::new());
    let mut e = engine(config(&[]), Some(&backend))?;
    request(&mut e, "transport.set", "{\"clockSource\":\"midi\"}");
    request(&mut e, "midi.ignore", "{\"inputs\":[\"Sequencer Copy\"]}");
    render(&backend, 2);
    let mut after = |input: &str, messages: &[&[u8]]| {
        messages.iter().for_each(|m| backend.feed(input, m));
        render(&backend, 2);
        let t = e.with_session(|s| s.transport_state());
        (t.playing, (t.beat * 24.0).floor())
    };
    assert_eq!(after("in-2", &[&[0xFA], &[0xF8]]), (false, 0.0), "the ignored input's");
    assert_eq!(after("in-1", &[&[0xF2, 0, 1]]), (false, 768.0), "bar 9");
    for bad in [&[0xF2][..], &[0xF2, 5], &[0xF2, 0x80, 0], &[0xF2, 0, 0xFF], &[0xF2, 1, 0, 0]] {
        assert_eq!(after("in-1", &[bad]), (false, 768.0), "{bad:x?}");
    }
    assert_eq!(after("in-1", &[&[0xFB]]), (false, 768.0), "Continue waits for its clock");
    assert_eq!(after("in-1", &[&[0xF8]]), (true, 768.0));
    assert!(after("in-2", &[&[0xFC]]).0, "nor does the ignored input's Stop stop it");
    assert!(!after("in-1", &[&[0xFC]]).0);
    Ok(())
}

#[test]
fn midi_comes_in_goes_out_when_due_and_ports_keep_their_numbers() -> Result<(), String> {
    let _home = Home::new();
    let backend = NullBackend::new(vec![fake("Studio")], Vec::new(), false);
    backend.set_midi(vec![port("in-1", "Keys")], vec![port("out-1", "Module")]);
    let mut e = engine(config(&[]), Some(&backend))?;
    e.with_session(|s| s.add_part("Keys", Default::default(), None).and_then(|_| s.commit()))?;
    let source = inputs(&mut e)[0].0;
    assert_eq!((inputs(&mut e), status(&mut e).midi_outputs[0].name.as_str()), (vec![(source, "Keys".into())], "Module"));
    let listed = e.with_session(|s| s.midi_ports()).map_err(|e| e.to_string())?;
    assert!(listed.len() == 1 && listed[0].name == "Keys", "the controller host lists the input");

    backend.feed("in-1", &[0x90, 60, 100]);
    render(&backend, 10);
    pump(&mut e, 20);
    assert_eq!(status(&mut e).held_notes, [(source, vec![60])], "held, on the input's source");
    backend.feed("in-1", &[0x80, 60, 0]);
    render(&backend, 10);
    pump(&mut e, 20);
    assert!(status(&mut e).held_notes.is_empty());

    // Clock out: Start, then 24 a beat at 120 bpm, none before it is due.
    request(&mut e, "transport.set", "{\"tempo\":120,\"clockOutputs\":[{\"kind\":\"all\"}]}");
    request(&mut e, "transport.set", "{\"playing\":true}");
    pump(&mut e, 20);
    let began = Instant::now();
    render(&backend, 375); // a second of 128 frames, at once
    pump(&mut e, 200);
    let sent = backend.sent();
    assert!(sent.iter().all(|m| m.identifier == "out-1" && m.at > began), "to the output");
    let bytes: Vec<u8> = sent.iter().map(|m| m.bytes[0]).collect();
    let clocks = bytes.iter().filter(|&&b| b == 0xF8).count();
    assert!(bytes.first() == Some(&0xFA) && (40..=56).contains(&clocks), "Start first, then {clocks} clocks in a second");
    let latency = Duration::from_secs_f64(2.0 * 128.0 / 48000.0); // a block and one more, until the device says
    assert!(sent[0].at - began >= latency, "{:?}", sent[0].at - began);
    request(&mut e, "transport.set", "{\"playing\":false}");
    render(&backend, 10);
    pump(&mut e, 50);

    // One input out and another in, then the first back.
    let listed = status(&mut e).midi_port_list;
    backend.set_midi(vec![port("in-2", "Pads")], vec![port("out-1", "Module")]);
    pump(&mut e, 50);
    let pads = inputs(&mut e);
    assert!(status(&mut e).midi_port_list > listed, "clients see the ports changed");
    assert!(pads.len() == 1 && pads[0].1 == "Pads" && pads[0].0 != source, "{pads:?}");
    backend.feed("in-1", &[0x90, 62, 100]);
    render(&backend, 10);
    pump(&mut e, 20);
    assert!(status(&mut e).held_notes.is_empty(), "the unplugged input is not heard");
    backend.set_midi(vec![port("in-2", "Pads"), port("in-1", "Keys")], Vec::new());
    pump(&mut e, 50);
    assert_eq!(inputs(&mut e), [pads[0].clone(), (source, "Keys".into())], "the first keeps its number");
    assert!(status(&mut e).midi_outputs.is_empty());
    Ok(())
}

/// Two controllers and two modules, a part that plays the first and the clock out to both.
fn stage() -> Result<(Home, NullBackend, AudioEngine), String> {
    let home = Home::new();
    let backend = NullBackend::new(vec![fake("Studio")], Vec::new(), false);
    backend.set_midi(vec![port("in-1", "Keys"), port("in-2", "Pads")], vec![port("out-1", "Module"), port("out-2", "Rack")]);
    let mut e = engine(config(&[]), Some(&backend))?;
    e.with_session(|s| s.add_part("Keys", Default::default(), None).and_then(|_| s.commit()))?;
    request(&mut e, "transport.set", "{\"playing\":true,\"clockOutputs\":[{\"kind\":\"all\"}]}");
    Ok((home, backend, e))
}
fn opened(backend: &NullBackend, identifier: &str) -> usize {
    backend.midi_opened().iter().filter(|id| *id == identifier).count()
}

/// A port closed and opened again loses what comes meanwhile, so one unplugged or plugged in leaves the others open (#863).
#[test]
fn a_port_that_goes_or_comes_leaves_the_others_open() -> Result<(), String> {
    let (_home, backend, mut e) = stage()?;
    let keys = inputs(&mut e)[0].clone();
    backend.feed("in-1", &[0x90, 60, 100]);
    render(&backend, 10);
    backend.set_midi(vec![port("in-1", "Keys")], vec![port("out-1", "Module")]);
    pump(&mut e, 50);
    assert_eq!((inputs(&mut e), status(&mut e).midi_outputs.len()), (vec![keys.clone()], 1));
    backend.set_midi(vec![port("in-3", "Drums"), port("in-2", "Pads"), port("in-1", "Keys")], vec![port("out-2", "Rack"), port("out-1", "Module")]);
    pump(&mut e, 50);
    let names: Vec<_> = inputs(&mut e).into_iter().map(|(_, name)| name).collect();
    assert_eq!(names, ["Drums", "Pads", "Keys"], "in the system's order");
    let outputs: Vec<_> = status(&mut e).midi_outputs.into_iter().map(|o| o.name).collect();
    assert_eq!(outputs, ["Rack", "Module"]);
    assert_eq!(["in-1", "out-1", "in-2", "out-2", "in-3"].map(|id| opened(&backend, id)), [1, 1, 2, 2, 1], "only what came was opened");
    backend.feed("in-1", &[0x80, 60, 0]);
    backend.feed("in-2", &[0x90, 40, 100]);
    render(&backend, 10);
    pump(&mut e, 20);
    let pads = inputs(&mut e)[1].0;
    assert_eq!(status(&mut e).held_notes, [(pads, vec![40])], "each is heard, on its own number");
    Ok(())
}

/// A controller pulled out and put back between two looks at the ports: listed as before, but its connection is gone (#863).
#[test]
fn a_port_replugged_between_two_looks_plays_again() -> Result<(), String> {
    let (_home, backend, mut e) = stage()?;
    let before = inputs(&mut e);
    backend.replug_midi(&["in-1", "out-1"]);
    pump(&mut e, 50);
    assert_eq!(inputs(&mut e), before, "the same ports, with their numbers");
    backend.feed("in-1", &[0x90, 60, 100]);
    let sent = backend.sent().len();
    render(&backend, 100);
    pump(&mut e, 100);
    assert_eq!(status(&mut e).held_notes, [(before[0].0, vec![60])], "it is heard");
    assert!(backend.sent()[sent..].iter().any(|m| m.identifier == "out-1"), "and played to");
    assert_eq!(["in-1", "out-1", "in-2", "out-2"].map(|id| opened(&backend, id)), [2, 2, 1, 1], "the others were left open");
    Ok(())
}

#[test]
fn more_midi_than_a_block_takes_is_dropped_whole_and_counted() -> Result<(), String> {
    let _home = Home::new();
    let backend = NullBackend::new(vec![fake("Studio")], Vec::new(), false);
    backend.set_midi(vec![port("in-1", "Keys")], Vec::new());
    let mut e = engine(config(&[]), Some(&backend))?;
    e.with_session(|s| s.add_part("Keys", Default::default(), None).and_then(|_| s.commit()))?;
    backend.feed("in-1", &[0x90, 60, 100]);
    render(&backend, 10);
    pump(&mut e, 20);
    assert_eq!(status(&mut e).held_notes.len(), 1);
    let drops = status(&mut e).midi_event_drops;

    for hostile in [&[][..], &[0x90], &[0x90, 200, 200], &[0xF0, 1, 2, 3, 0xF7], &[0xFF], &[0x3C, 0x40]] {
        backend.feed("in-1", hostile); // not messages the engine takes: not dropped, nor in the way
    }
    render(&backend, 1);
    pump(&mut e, 10);
    assert_eq!((status(&mut e).midi_event_drops, status(&mut e).held_notes.len()), (drops, 1));

    for key in 0..3000u32 {
        backend.feed("in-1", &[0x90, (key % 100) as u8, 100]);
    }
    render(&backend, 10);
    pump(&mut e, 20);
    let s = status(&mut e);
    assert_eq!(s.held_notes, [(1, vec![60])], "none of them played");
    assert!(s.midi_event_drops >= drops + 3000, "{} of 3000", s.midi_event_drops - drops);
    backend.feed("in-1", &[0x90, 64, 100]);
    render(&backend, 10);
    pump(&mut e, 20);
    assert_eq!(status(&mut e).held_notes, [(1, vec![60, 64])], "and the next one does");
    Ok(())
}

#[test]
fn a_mackie_port_plays_the_first_strip_and_is_shown_it() -> Result<(), String> {
    let _home = Home::new();
    let backend = NullBackend::new(vec![fake("Studio")], Vec::new(), false);
    let mcp = "SMK-37 Elite -MCP"; // the smk37-elite profile's Mackie port
    backend.set_midi(vec![port("in-1", mcp)], vec![port("out-1", mcp), port("out-2", "Module")]);
    let mut e = engine(config(&[]), Some(&backend))?;
    e.with_session(|s| s.add_part("Keys", Default::default(), None).and_then(|_| s.commit()))?;
    let muted = |e: &mut AudioEngine| e.with_session(|s| s.parts().iter().map(|p| p.mute).collect::<Vec<_>>());
    pump(&mut e, 50);
    assert_eq!(muted(&mut e), [false]);
    assert!(!backend.sent().is_empty() && backend.sent().iter().all(|m| m.identifier == "out-1"), "the strip is shown on its own output only");
    let shown = backend.sent().len();
    backend.feed("in-1", &[0x90, 0x10, 127]);
    pump(&mut e, 50);
    assert_eq!(muted(&mut e), [true], "Mute on the first strip");
    assert!(backend.sent().iter().skip(shown).any(|m| m.bytes == [0x90, 0x10, 127]), "and its light goes on");
    render(&backend, 10);
    pump(&mut e, 20);
    assert!(status(&mut e).held_notes.is_empty(), "a surface's button is not a note");
    Ok(())
}

/// The first output's loudest sample over some blocks.
fn peak(backend: &NullBackend, blocks: u32) -> f32 {
    let mut stream = playing(backend);
    (0..blocks).map(|_| stream.render().iter().fold(0.0f32, |most, x| most.max(x.abs()))).fold(0.0, f32::max)
}

/// With the synth of a build: `OSCAIRN_TEST_PLUGINS=build/plugins cargo test --test audio_host -- --ignored`.
#[test]
#[ignore = "needs OSCAIRN_TEST_PLUGINS, a build's plugins folder"]
fn a_synth_sounds_through_a_rate_change_and_is_let_go_when_midi_overflows() -> Result<(), String> {
    let _home = Home::new();
    let synth = PathBuf::from(std::env::var_os("OSCAIRN_TEST_PLUGINS").ok_or("OSCAIRN_TEST_PLUGINS is not set")?).join("oscairn-basic-synth.clap");
    let backend = NullBackend::new(vec![fake("Studio")], Vec::new(), false);
    backend.set_midi(vec![port("in-1", "Keys")], Vec::new());
    let mut e = engine(config(&[]), Some(&backend))?;
    e.with_session(|s| -> Result<(), String> {
        let node = s.add("synth", &synth.to_string_lossy(), "")?;
        let part = s.add_part("Synth", Default::default(), None)?;
        s.insert_into_part(part, 0, node, Default::default())?;
        s.commit()
    })?;
    assert_eq!(peak(&backend, 50), 0.0);
    backend.feed("in-1", &[0x90, 60, 100]);
    assert!(peak(&backend, 50) > 0.01, "a key is heard");
    set(&mut e, rate(96000.0))?;
    backend.feed("in-1", &[0x90, 62, 100]);
    assert!(peak(&backend, 50) > 0.01, "at another rate too");
    for _ in 0..2000 {
        backend.feed("in-1", &[0x90, 64, 100]);
    }
    render(&backend, 3000); // four seconds
    assert!(peak(&backend, 10) < 1e-4, "every key let go: {}", peak(&backend, 10));
    Ok(())
}

/// controller_ports_test's refusals and what the Session plays, through the engine's own wiring of the controller ports.
#[test]
fn controller_choices_are_refused_by_the_rules_and_the_groups_they_join_are_played() -> Result<(), String> {
    let home = Home::new();
    let stock = include_str!("../../../common/profiles/smk37-elite.json");
    let custom = home.0.join("smk37-custom.json");
    std::fs::write(&custom, stock.replace("\"smk37-elite\"", "\"smk37-elite-custom\"").replace("(stock firmware)", "(custom firmware)").replace("\"ignore\": true", "\"ignore\": false"))
        .map_err(|e| e.to_string())?;
    let backend = NullBackend::new(vec![fake("Studio")], Vec::new(), false);
    let inputs = ["IAC Bus 1", "SMK-37 Elite -Private", "SMK-37 Elite -Master", "SMK-37 Elite -MCP"];
    backend.set_midi(inputs.iter().map(|n| port(n, n)).collect(), Vec::new());
    let mut e = engine(config(&[("--controller", &custom.to_string_lossy())]), Some(&backend))?;
    pump(&mut e, 50);
    let stock_groups = oscairn_audio_host::controller_ports::control_groups(&oscairn_audio_host::controller_ports::read_profile("smk37-elite").map_err(|e| e.to_string())?).len();
    let positions = |e: &mut AudioEngine| {
        let reply = request(e, "controllers.get", "{}");
        let list = reply.split("\"positions\":[").nth(1).and_then(|r| r.split(']').next()).unwrap_or_default();
        if list.is_empty() { 0 } else { list.split(',').count() }
    };
    let chosen = request(&mut e, "controllers.choose", r#"{"input":"SMK-37 Elite -Master","profiles":["smk37-elite","smk37-elite-custom"]}"#);
    assert!(chosen.contains("smk37-elite,smk37-elite-custom") || chosen.contains(r#""playing":["smk37-elite","smk37-elite-custom"]"#), "{chosen}");
    pump(&mut e, 50);
    assert_eq!(positions(&mut e), 2 * stock_groups, "the session plays both profiles' groups");

    let raw = |e: &mut AudioEngine, method: &str, params: &str| {
        let request = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"{method}\",\"params\":{params}}}");
        e.with_session(|s| JsonRpc::new().dispatch(s, request.as_bytes())).unwrap_or_default()
    };
    let unknown = raw(&mut e, "controllers.choose", r#"{"input":"SMK-37 Elite -Master","profiles":["nonesuch"]}"#);
    assert!(unknown.contains("\"code\":-32602") && unknown.contains("nonesuch"), "an unknown profile refused: {unknown}");
    let both = raw(&mut e, "controllers.choose", r#"{"input":"SMK-37 Elite -Master","profiles":["smk37-elite"],"automatic":true}"#);
    assert!(both.contains("\"code\":-32602"), "profiles and automatic together refused: {both}");

    // An app's connection: `system` lists and changes; play, edit and library are refused.
    let before = request(&mut e, "controllers.inputs", "{}");
    let mut app = JsonRpc::new();
    app.restrict(1 | 2 | 4);
    for (method, params) in [("controllers.inputs", "{}"), ("controllers.choose", r#"{"input":"IAC Bus 1","automatic":true}"#), ("controllers.ignore", r#"{"input":"IAC Bus 1","ignored":true}"#)] {
        let request = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"{method}\",\"params\":{params}}}");
        let reply = e.with_session(|s| app.dispatch(s, request.as_bytes())).unwrap_or_default();
        assert!(reply.contains("\"code\":-32008") && reply.contains("system"), "{method} refused to an app without system: {reply}");
    }
    assert_eq!(request(&mut e, "controllers.inputs", "{}"), before, "and nothing changed");
    let mut settings = JsonRpc::new();
    settings.restrict(8);
    let listed = e.with_session(|s| settings.dispatch(s, br#"{"jsonrpc":"2.0","id":1,"method":"controllers.inputs","params":{}}"#)).unwrap_or_default();
    assert_eq!(listed.matches("\"profiles\"").count(), 4, "an app granted system lists them: {listed}");
    Ok(())
}

// The panel's lamps the link lost are sent again by a call that names none, which no client makes: the tick does.
#[test]
fn the_tick_gives_the_lamps_the_link_lost_their_chance() -> Result<(), String> {
    let _home = Home::new();
    let backend = fakes(&["Studio"]);
    let mut e = engine(config(&[]), Some(&backend))?;
    let calls = Arc::new(AtomicU32::new(0));
    let seen = calls.clone();
    e.with_session(|s| {
        s.set_lamp_host(Some(Box::new(move |lamps: &[Lamp]| {
            seen.fetch_add(u32::from(lamps.is_empty()), SeqCst);
            Ok(Lamps { supported: true, ..Lamps::default() })
        })))
    });
    assert!(wait(&mut e, 5, |_| calls.load(SeqCst) > 1), "asked again on each tick");
    Ok(())
}

// #1017: Desktop audio input selection in Settings -> Audio (`Off` + OS input devices) exposing a live
// `Audio in` port on the Routing screen without restarting the engine.
#[test]
fn desktop_audio_input_toggles_capture_graph_port_and_persists() -> Result<(), String> {
    let home = Home::new();
    let mic = |name: &str, channels: u32| device(name, &[48000.0], &[128], channels);
    let backend = NullBackend::new(vec![fake("Studio")], vec![mic("Mic", 2), mic("MonoMic", 1)], false);
    let mut e = engine(config(&[]), Some(&backend))?;

    // First launch on desktop (!fixed, no --audio-inputs): OS inputs are listed, input is Off, no capture stream opened.
    let d = devices(&mut e);
    assert!(!d.fixed);
    assert_eq!(d.inputs.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["Mic", "MonoMic"]);
    assert_eq!(d.input, "");
    assert_eq!(playing(&backend).info().input_channels, 0, "no capture stream opened while Off");
    let graph = request(&mut e, "graph.get", "{}");
    assert!(graph.contains(r#""audioInputs":[]"#), "no hardware input port while Off: {graph}");

    // Register a virtual App audio port so we prove toggling hardware input preserves App audio ports.
    let app_port = e.with_session(|s| s.register_app_audio("Groovebox Audio", 2, 1024))?;
    assert!(request(&mut e, "graph.get", "{}").contains("Groovebox Audio"));

    // Subscribe to graph.changed so we verify live Routing updates.
    let mut sub = JsonRpc::new();
    let sub_reply = e.with_session(|s| sub.dispatch(s, br#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"topics":["graph.changed"]}}"#)).unwrap_or_default();
    assert!(!sub_reply.contains("\"error\""), "{sub_reply}");

    // Enable stereo OS input "Mic".
    let d = set(&mut e, AudioSetting { input: Some("Mic".into()), ..AudioSetting::default() })?;
    assert_eq!(d.input, "Mic");
    assert_eq!(playing(&backend).info().input_channels, 2, "stereo capture stream opened");
    let saved = std::fs::read_to_string(home.choice()).map_err(|err| err.to_string())?;
    assert!(saved.contains(r#""input":"Mic""#), "persisted in audio.json: {saved}");
    let graph = request(&mut e, "graph.get", "{}");
    assert!(graph.contains(r#""id":0,"name":"Device inputs","channels":2"#), "port 0 exposed in graph.get: {graph}");
    assert!(graph.contains("Groovebox Audio"), "app audio port preserved: {graph}");
    let notices = e.with_session(|s| sub.notifications(s, 1000));
    assert!(notices.iter().any(|n| n.contains(r#""method":"graph.changed""#)), "graph.changed emitted on enable: {notices:?}");

    // Switch to mono 1-channel input "MonoMic": adapts to 1 channel without failing.
    let d = set(&mut e, AudioSetting { input: Some("MonoMic".into()), ..AudioSetting::default() })?;
    assert_eq!(d.input, "MonoMic");
    assert_eq!(playing(&backend).info().input_channels, 1, "mono capture stream opened");
    let graph = request(&mut e, "graph.get", "{}");
    assert!(graph.contains(r#""id":0,"name":"Device inputs","channels":1"#), "port 0 resized to 1 channel: {graph}");

    // Switch back to "Mic" then restart engine to verify audio.json restores capture automatically.
    let d = set(&mut e, AudioSetting { input: Some("Mic".into()), ..AudioSetting::default() })?;
    assert_eq!(d.input, "Mic");
    drop(e);

    let mut restarted = engine(config(&[]), Some(&backend))?;
    let d = devices(&mut restarted);
    assert_eq!(d.input, "Mic", "saved input restored on startup");
    assert_eq!(playing(&backend).info().input_channels, 2, "capture stream reopened on startup");
    let graph = request(&mut restarted, "graph.get", "{}");
    assert!(graph.contains(r#""id":0"#) && graph.contains(r#""channels":2"#), "port 0 present on startup: {graph}");

    // Register an App audio port again, then turn desktop input Off (`input: ""`).
    let _app2 = restarted.with_session(|s| s.register_app_audio("Synth App", 2, 1024))?;
    let mut sub2 = JsonRpc::new();
    let _ = restarted.with_session(|s| sub2.dispatch(s, br#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"topics":["graph.changed"]}}"#));
    let d = set(&mut restarted, AudioSetting { input: Some(String::new()), ..AudioSetting::default() })?;
    assert_eq!(d.input, "");
    assert_eq!(d.inputs.len(), 2, "OS input devices stay listed so user can re-enable");
    assert_eq!(playing(&backend).info().input_channels, 0, "capture stream closed when Off");
    let saved = std::fs::read_to_string(home.choice()).map_err(|err| err.to_string())?;
    assert!(!saved.contains(r#""input""#), "cleared input from audio.json: {saved}");
    let graph = request(&mut restarted, "graph.get", "{}");
    let inputs_section = graph.split(r#""audioOutputs""#).next().unwrap_or("");
    assert!(!inputs_section.contains(r#""id":0"#), "hardware port 0 removed: {graph}");
    assert!(graph.contains("Synth App"), "app audio port kept intact: {graph}");
    let notices = restarted.with_session(|s| sub2.notifications(s, 1000));
    assert!(notices.iter().any(|n| n.contains(r#""method":"graph.changed""#)), "graph.changed emitted on disable: {notices:?}");

    // Explicit `--audio-inputs 0,1` on desktop: can be turned Off and re-enabled without locking out inputs.
    drop(restarted);
    let _ = std::fs::remove_file(home.choice());
    let mut cli_in = engine(config(&[("--audio-inputs", "0,1")]), Some(&backend))?;
    assert_eq!(devices(&mut cli_in).input, "Mic");
    let d = set(&mut cli_in, AudioSetting { input: Some(String::new()), ..AudioSetting::default() })?;
    assert_eq!(d.input, "");
    assert_eq!(d.inputs.len(), 2, "turning Off after --audio-inputs 0,1 keeps OS inputs listed");
    assert_eq!(playing(&backend).info().input_channels, 0);
    let d = set(&mut cli_in, AudioSetting { input: Some("Mic".into()), ..AudioSetting::default() })?;
    assert_eq!(d.input, "Mic");
    assert_eq!(playing(&backend).info().input_channels, 2, "re-enabled after Off");

    // Explicit `--audio-inputs none` disables dynamic input even when OS input devices exist.
    drop(cli_in);
    std::fs::write(home.choice(), r#"{"format":"oscairn.audio","version":1,"input":"Mic"}"#).map_err(|err| err.to_string())?;
    let mut disabled = engine(config(&[("--audio-inputs", "none")]), Some(&backend))?;
    let d = devices(&mut disabled);
    assert!(d.inputs.is_empty(), "--audio-inputs none lists no inputs");
    assert_eq!(d.input, "");
    assert_eq!(playing(&backend).info().input_channels, 0);
    assert!(set(&mut disabled, AudioSetting { input: Some("Mic".into()), ..AudioSetting::default() }).is_err());
    let _ = app_port;
    Ok(())
}
