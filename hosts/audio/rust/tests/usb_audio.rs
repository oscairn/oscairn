// SPDX-License-Identifier: AGPL-3.0-or-later
// The computer's USB audio (#438) through AudioEngine on null devices: straight to the main outputs, through the graph while a
// Performance routes it, and straight again after; its input gone and back; a file naming a port there is not, or none; and a
// callback that allocates nothing. And the other way (#435): what the device plays, to the computer.
#![cfg(feature = "usb-gadget")]

use oscairn_audio_host::audio_host::{AudioEngine, Backend};
use oscairn_audio_host::channel_map::{AudioConfiguration, AudioPort, USB_PORT};
use oscairn_audio_host::null_backend::{Device, NullBackend};
use oscairn_control::session::{InputKind, PartInput, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::{JsonRpc, Session};
use oscairn_engine_core::graph::Port;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

struct Counting;
thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static CALLS: Cell<u64> = const { Cell::new(0) };
}
fn count() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        let _ = CALLS.try_with(|c| c.set(c.get() + 1));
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

const GADGET: &str = "UAC2Gadget";
/// What the computer plays: steady, so a level is a gain.
const LEVEL: [f32; 2] = [0.5, -0.25];

/// The engine on "Studio", 48 kHz in blocks of 128, in a data folder of the test's own; the environment is the process's, so one
/// test at a time.
struct Rig {
    engine: AudioEngine,
    backend: NullBackend,
    home: PathBuf,
    last: Option<[f32; 2]>,
    _one: MutexGuard<'static, ()>,
}
impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn device(name: &str) -> Device {
    Device { name: name.into(), ..Device::default() }
}

impl Rig {
    fn new(inputs: &str, devices: Vec<Device>) -> Result<Self, String> {
        Self::with(&[("--usb-audio", GADGET), ("--audio-inputs", inputs)], devices, vec![device("Studio")])
    }

    fn with(options: &[(&str, &str)], devices: Vec<Device>, outputs: Vec<Device>) -> Result<Self, String> {
        static ONE: Mutex<()> = Mutex::new(());
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let home = std::env::temp_dir().join(format!("oscairn-usb-audio-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
        std::env::set_var("OSCAIRN_DATA_HOME", &home);
        std::env::set_var("OSCAIRN_CONFIG_HOME", &home);
        let backend = NullBackend::new(outputs, devices, false);
        let mut config = AudioConfiguration::default();
        for &(name, value) in options {
            config.set_option(name, value).map_err(|e| e.message())?;
        }
        let engine = AudioEngine::new(config, None, Some(Backend::Null(backend.clone())), |rate, frames, layout| {
            let ports = |ports: &[AudioPort]| ports.iter().map(|p| Port { id: p.id, channels: p.channels }).collect();
            Session::with_layout(rate, frames, ports(&layout.inputs), ports(&layout.outputs))
        })?;
        Ok(Rig { engine, backend, home, last: None, _one: one })
    }

    /// The main pair over `callbacks`, the computer playing a block before each; first the last sample of the render before, so a
    /// jump between the two shows.
    fn render(&mut self, callbacks: usize) -> [Vec<f32>; 2] {
        let block: Vec<f32> = LEVEL.repeat(128);
        let mut stream = self.backend.playing().expect("a stream plays");
        let mut out: [Vec<f32>; 2] = std::array::from_fn(|c| self.last.iter().map(|last| last[c]).collect());
        for _ in 0..callbacks {
            self.backend.capture(GADGET, &block);
            COUNTING.with(|c| c.set(true));
            stream.render();
            COUNTING.with(|c| c.set(false));
            for (c, out) in out.iter_mut().enumerate() {
                out.extend_from_slice(stream.output(c as u32).expect("a main channel"));
            }
        }
        self.last = Some([0, 1].map(|c: usize| out[c][out[c].len() - 1]));
        out
    }

    fn request(&mut self, method: &str, params: &str) -> String {
        let request = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"{method}\",\"params\":{params}}}");
        let reply = self.engine.with_session(|s| JsonRpc::new().dispatch(s, request.as_bytes())).unwrap_or_default();
        assert!(!reply.contains("\"error\""), "{method}: {reply}");
        reply
    }

    fn usb_available(&mut self) -> Vec<bool> {
        self.engine.service();
        let status = self.engine.with_session(|s| s.session_status());
        status.audio_inputs.iter().filter(|c| c.name.starts_with("USB audio")).map(|c| c.available).collect()
    }
}

fn is(out: &[Vec<f32>; 2], gain: f32, what: &str) {
    for (out, level) in out.iter().zip(LEVEL) {
        let off = out.iter().map(|x| (x - level * gain).abs()).fold(0.0, f32::max);
        assert!(off < 1e-4, "{what}: {off} off {}", level * gain);
    }
}

fn steepest(out: &[Vec<f32>; 2]) -> f32 {
    out.iter().flat_map(|out| out.windows(2)).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn it_plays_directly_until_a_performance_routes_it_and_directly_again_after() -> Result<(), String> {
    let mut rig = Rig::new("none", vec![device(GADGET)])?;
    rig.render(50);
    is(&rig.render(20), 1.0, "directly, with nothing in the Performance");
    let graph = rig.request("graph.get", "{}");
    assert!(graph.contains(r#""audioInputs":[{"id":1,"#), "{graph}");

    // Another Performance's part, at half its level: a gain on the route stands in for an effect.
    let part = rig.engine.with_session(|s| -> Result<u32, String> {
        let part = s.add_part("Voice", PartInput { kind: InputKind::Audio, port: USB_PORT, ..PartInput::default() }, None)?;
        s.commit()?;
        Ok(part)
    })?;
    rig.request("parts.level", &format!(r#"{{"part":{part},"level":0.5,"mute":false}}"#));
    let change = rig.render(50);
    assert!(steepest(&change) < 0.02, "a click of {} on the way in", steepest(&change));
    is(&rig.render(20), 0.5, "through the part, and not directly too");
    rig.request("parts.level", &format!(r#"{{"part":{part},"level":0.5,"mute":true}}"#));
    rig.render(50);
    is(&rig.render(20), 0.0, "muted there, it is silent: the Performance's routing applies");
    rig.request("parts.level", &format!(r#"{{"part":{part},"level":0.5,"mute":false}}"#));
    rig.render(50);
    let saved = rig.home.join("voice").to_string_lossy().into_owned();
    rig.engine.with_session(|s| s.save_performance(&saved))?;

    // Switches: to an empty Performance, back, and away again.
    let empty = rig.home.join("empty").to_string_lossy().into_owned();
    rig.engine.with_session(|s| -> Result<(), String> {
        s.remove_part(part)?;
        s.commit()?;
        s.save_performance(&empty)
    })?;
    rig.render(50);
    is(&rig.render(20), 1.0, "directly once the part is gone");
    for (open, gain) in [(&saved, 0.5), (&empty, 1.0), (&saved, 0.5), (&empty, 1.0)] {
        rig.engine.with_session(|s| s.load_performance(open, true))?;
        let change = rig.render(50);
        let quietest = change[0].iter().fold(1.0f32, |a, x| a.min(*x));
        assert!(steepest(&change) < 0.02 && quietest > 0.2, "{open}: a step of {}, down to {quietest}", steepest(&change));
        is(&rig.render(20), gain, open);
    }
    assert_eq!(CALLS.get(), 0, "allocations and frees in the callback");
    Ok(())
}

#[test]
fn it_is_beside_the_devices_own_inputs_even_where_they_are_missing() -> Result<(), String> {
    for inputs in [vec![device(GADGET), device("Mic")], vec![device(GADGET)]] {
        let mic = inputs.len() == 2;
        let mut rig = Rig::new("1,0", inputs)?;
        // The second port to the outputs, crossed, by plain routes.
        rig.engine.with_session(|s| -> Result<(), String> {
            let wire = |from: u32, to: u32| oscairn_control::session::Wire { from: GRAPH_INPUT, to: GRAPH_OUTPUT, from_port: USB_PORT, channels: vec![(from, to)], ..Default::default() };
            s.connect_ports(wire(0, 1))?;
            s.connect_ports(wire(1, 0))?;
            s.commit()
        })?;
        rig.render(50);
        let [left, right] = rig.render(20);
        is(&[right, left], 1.0, if mic { "with a microphone" } else { "with none" });
    }
    Ok(())
}

#[test]
fn it_opens_when_the_computer_comes_and_again_when_it_comes_back() -> Result<(), String> {
    let mut rig = Rig::new("none", vec![])?;
    assert_eq!(rig.usb_available(), [false, false], "listed, and not there");
    is(&rig.render(50), 0.0, "silent without a computer");
    for _ in 0..2 {
        rig.backend.change_inputs(vec![device(GADGET)]);
        assert_eq!(rig.usb_available(), [true, true]);
        rig.render(50);
        is(&rig.render(20), 1.0, "the computer plays");
        rig.backend.change_inputs(vec![]);
        assert_eq!(rig.usb_available(), [false, false]);
        let end = rig.render(50);
        assert!(steepest(&end) < 0.02, "a click of {}", steepest(&end));
        is(&rig.render(20), 0.0, "unplugged");
    }
    rig.backend.change_inputs(vec![Device { channels: 1, ..device(GADGET) }]);
    assert_eq!(rig.usb_available(), [false, false], "a mono one is refused");
    Ok(())
}

#[test]
fn a_performance_that_routes_it_opens_where_there_is_none() -> Result<(), String> {
    let mut rig = Rig::new("none", vec![device(GADGET)])?;
    let saved = rig.home.join("voice").to_string_lossy().into_owned();
    rig.engine.with_session(|s| -> Result<(), String> {
        s.add_part("Voice", PartInput { kind: InputKind::Audio, port: USB_PORT, ..PartInput::default() }, None)?;
        s.commit()?;
        s.save_performance(&saved)
    })?;
    let mut elsewhere = Session::with_layout(48000.0, 128, vec![], vec![Port { id: 0, channels: 2 }])?;
    elsewhere.load_performance(&saved, true)?;
    assert_eq!(elsewhere.parts().len(), 1);
    Ok(())
}

/// The engine on "Studio", the computer's sound played to its outputs, and the Performance's outputs sent to it.
fn round_trip(outputs: Vec<Device>) -> Result<Rig, String> {
    let options = [("--usb-audio", GADGET), ("--usb-audio-out", GADGET), ("--audio-inputs", "none")];
    Rig::with(&options, vec![device(GADGET)], outputs)
}

fn studio() -> Device {
    device("Studio")
}

/// What the computer records over `callbacks` of the engine's: a block of its own after each.
fn recorded(rig: &mut Rig, callbacks: usize) -> [Vec<f32>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    for _ in 0..callbacks {
        rig.render(1);
        rig.engine.service();
        if let Some(block) = rig.backend.playback(GADGET, 128) {
            out.iter_mut().zip(block).for_each(|(out, block)| out.extend(block));
        }
    }
    out
}

#[test]
fn the_computer_records_the_pair_chosen_of_what_the_performance_plays() -> Result<(), String> {
    let mut rig = round_trip(vec![studio(), device(GADGET)])?;
    assert!(rig.request("settings.usbOutput", "{}").contains(r#""channel":0,"channels":2,"available":true"#));
    recorded(&mut rig, 400);
    is(&recorded(&mut rig, 100), 0.0, "its own sound on the direct path is not sent back to it");
    is(&rig.render(20), 1.0, "though the device plays it");
    // A part of the Performance that takes it in, as one would a synth.
    let part = rig.engine.with_session(|s| -> Result<u32, String> {
        let part = s.add_part("Voice", PartInput { kind: InputKind::Audio, port: USB_PORT, ..PartInput::default() }, None)?;
        s.commit()?;
        Ok(part)
    })?;
    rig.request("parts.level", &format!(r#"{{"part":{part},"level":0.5,"mute":false}}"#));
    recorded(&mut rig, 400);
    is(&recorded(&mut rig, 100), 0.5, "the main pair, as the Performance plays it");
    rig.request("settings.usbOutput", r#"{"channel":1}"#);
    recorded(&mut rig, 400);
    let [left, right] = recorded(&mut rig, 100);
    assert!(left.iter().chain(&right).all(|x| (x - 0.5 * LEVEL[1]).abs() < 1e-4), "the last output by itself, on both sides");
    let refused = rig.engine.with_session(|s| JsonRpc::new().dispatch(s, br#"{"jsonrpc":"2.0","id":1,"method":"settings.usbOutput","params":{"channel":2}}"#));
    assert!(refused.is_some_and(|r| r.contains("error")), "an output the device lacks is refused");
    assert_eq!(CALLS.get(), 0, "allocations and frees in the callback");
    Ok(())
}

#[test]
fn the_output_to_the_computer_opens_when_it_comes_and_again_when_it_comes_back() -> Result<(), String> {
    let mut rig = round_trip(vec![studio()])?;
    assert!(recorded(&mut rig, 50).iter().all(Vec::is_empty), "not there: nothing taken, and the device plays on");
    is(&rig.render(20), 1.0, "the device plays on");
    for _ in 0..2 {
        rig.backend.change(vec![studio(), device(GADGET)]);
        recorded(&mut rig, 400);
        assert!(recorded(&mut rig, 100)[0].len() == 12800, "the computer records");
        rig.backend.change(vec![studio()]);
        rig.engine.service();
        assert!(rig.backend.playback(GADGET, 128).is_none(), "closed once it went away");
        is(&rig.render(20), 1.0, "and the device plays on");
    }
    rig.backend.change(vec![studio(), Device { channels: 1, ..device(GADGET) }]);
    assert!(recorded(&mut rig, 50).iter().all(Vec::is_empty), "a mono one is refused");
    Ok(())
}

#[test]
fn a_device_that_sends_nothing_says_so() -> Result<(), String> {
    let mut rig = Rig::new("none", vec![device(GADGET)])?;
    assert!(rig.request("settings.usbOutput", "{}").contains(r#""available":false"#));
    Ok(())
}

#[test]
fn a_file_naming_an_input_port_there_is_not_leaves_the_direct_path_and_a_broken_one_is_refused() -> Result<(), String> {
    let mut rig = Rig::new("none", vec![device(GADGET)])?;
    let saved = rig.home.join("voice").to_string_lossy().into_owned();
    let part = rig.engine.with_session(|s| -> Result<u32, String> {
        let part = s.add_part("Voice", PartInput { kind: InputKind::Audio, port: USB_PORT, ..PartInput::default() }, None)?;
        s.commit()?;
        Ok(part)
    })?;
    // At half its level, so the part's route and the direct path differ.
    rig.request("parts.level", &format!(r#"{{"part":{part},"level":0.5,"mute":false}}"#));
    rig.engine.with_session(|s| s.save_performance(&saved))?;
    let file = std::path::Path::new(&saved).join("performance.json");
    let good = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    let (part_port, wire_port) = (r#""kind":"audio","port":1"#, r#""fromPort":1"#);
    assert!(good.contains(part_port) && good.contains(wire_port), "{good}");
    let with = |port: &str, part: bool| {
        let wire = good.replace(wire_port, &format!(r#""fromPort":{port}"#));
        if part {
            wire.replace(part_port, &format!(r#""kind":"audio","port":{port}"#))
        } else {
            wire
        }
    };
    let mut load = |text: String| {
        std::fs::write(&file, text).map_err(|e| e.to_string())?;
        let loaded = rig.engine.with_session(|s| s.load_performance(&saved, true));
        rig.render(50);
        Ok::<_, String>((loaded, rig.render(20)))
    };
    // A port this layout lacks, in the part and its wire or the wire alone, opens and routes nothing: the computer plays directly.
    for port in ["2", "99", "4294967295"] {
        for part in [true, false] {
            let (loaded, out) = load(with(port, part))?;
            loaded?;
            is(&out, 1.0, &format!("{port}, the part's too: {part}"));
        }
    }
    // One that is no port is refused, and the Performance playing, which routes it, plays on.
    let (loaded, out) = load(good.clone())?;
    loaded?;
    is(&out, 0.5, "the file as saved");
    for port in ["4294967296", "-1", "1.5", "\"x\"", "null"] {
        let (loaded, out) = load(with(port, true))?;
        assert!(loaded.is_err(), "{port} refused");
        is(&out, 0.5, port);
    }
    assert_eq!(CALLS.get(), 0, "allocations and frees in the callback");
    Ok(())
}
