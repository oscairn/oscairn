// SPDX-License-Identifier: AGPL-3.0-or-later
//! An effect's side input (#830): a CLAP effect with a second audio input plays what a wire brings there, from the device's
//! audio input or from another part before its fader, in the engine and in workers, with nothing allocated on the audio
//! thread. The choice is saved with the Performance, which opens on a device without that input and keeps it.
//! The effect is audio_fixture.cpp's vocoder, its main input times the level of its side input (port 20), after a generator
//! that always plays 7.
mod common;
use common::*;
use oscairn_control::session::{InputKind, PartInput, SessionAudio, GRAPH_INPUT};
use oscairn_control::{json, JsonRpc, Session};
use oscairn_engine_core::graph::Port;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// Counts what a thread allocates and frees while COUNTING is set.
struct Counting;
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
thread_local!(static COUNTING: Cell<bool> = const { Cell::new(false) });
fn count() {
    if COUNTING.with(Cell::get) {
        ALLOCATIONS.fetch_add(1, SeqCst);
    }
}
#[allow(unsafe_code)] // an allocator is unsafe to write; the crate denies it elsewhere
// SAFETY: System's allocator, unchanged; only counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's layout, passed on.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        count();
        // SAFETY: memory System.alloc gave, with its layout.
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A Session with the device's audio inputs, `channels` of them in one port (0: no input).
fn rig(channels: u32) -> Res<Rig> {
    let inputs = if channels > 0 { vec![Port { id: 0, channels }] } else { vec![] };
    let mut s = Session::with_layout(48000.0, FRAMES as u32, inputs, vec![Port { id: 0, channels: 2 }])?;
    s.set_bundled_plugins(session(FRAMES)?.s.bundled_plugins().to_vec());
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
/// A block with a constant on each input channel; the last sample of each side.
fn play(audio: &mut SessionAudio, input: &[f32]) -> (f32, f32) {
    let given: Vec<[f32; FRAMES]> = input.iter().map(|v| [*v; FRAMES]).collect();
    let inputs: Vec<*const f32> = given.iter().map(|c| c.as_ptr()).collect();
    let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
    let outputs = [l.as_mut_ptr(), r.as_mut_ptr()];
    COUNTING.with(|c| c.set(true));
    let ok = audio.process_with(&inputs, &outputs, FRAMES as u32, &[], &[], &[]);
    COUNTING.with(|c| c.set(false));
    assert!(ok, "the block is played");
    (l[FRAMES - 1], r[FRAMES - 1])
}
/// Blocks until the sound is `wanted` for eight in a row (the graph's ramps, a worker's first blocks), for ten seconds at most.
fn sounds(s: &mut Rig, input: &[f32], wanted: (f32, f32), what: &str) -> Res {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let (mut held, mut last) = (0, (0.0, 0.0));
    while held < 8 {
        s.s.service()?;
        last = play(&mut s.audio, input);
        held = if (last.0 - wanted.0).abs() < 1e-3 && (last.1 - wanted.1).abs() < 1e-3 { held + 1 } else { 0 };
        if std::time::Instant::now() > end {
            return Err(format!("{what}: plays {last:?}, not {wanted:?}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let _ = last;
    Ok(())
}
/// The generator and the vocoder in one part; the vocoder's node.
fn vocoder(s: &mut Session, fixture: &str) -> Res<u32> {
    let carrier = s.add("carrier", fixture, "org.oscairn.test.element-ports")?;
    let effect = s.add("vocoder", fixture, "org.oscairn.test.vocoder")?;
    let part = s.add_part("Voice", PartInput::default(), None)?;
    s.insert_into_part(part, 0, carrier, Default::default())?;
    s.insert_into_part(part, 1, effect, Default::default())?;
    s.commit()?;
    Ok(effect)
}
fn done(rpc: &mut JsonRpc, s: &mut Session, method: &str, params: &str) -> Res<json::Value> {
    result(method, &ask(rpc, s, method, params))
}

/// The requests Part Edit's Sidechain sends: a wire into the vocoder's side input, then the commit.
fn wire(rpc: &mut JsonRpc, s: &mut Session, from: u32, to: u32, more: &str) -> Res<f64> {
    let made = done(rpc, s, "wires.connect", &format!(r#"{{"kind":"audio","from":{from},"to":{to},"fromPort":{},"toPort":20{more}}}"#, if from == GRAPH_INPUT { 0 } else { 30 }))?;
    done(rpc, s, "graph.commit", "{}")?;
    number(&made, "wire")
}

#[test]
fn a_side_input_plays_the_device_input_or_another_part_without_allocating() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO_PORTS"]) else { return Ok(()) };
    let _home = Home::new("sidechain")?;
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut s = rig(2)?;
        let effect = vocoder(&mut s, &fixture)?;
        let mut rpc = JsonRpc::new();
        let say = |what: &str| format!("{name}: {what}");
        sounds(&mut s, &[0.2, 0.5], (0.0, 0.0), &say("nothing on the side input"))?;
        ALLOCATIONS.store(0, SeqCst);
        let from_device = wire(&mut rpc, &mut s, GRAPH_INPUT, effect, "")?;
        sounds(&mut s, &[0.2, 0.5], (1.4, 3.5), &say("the device's inputs"))?;
        sounds(&mut s, &[], (0.0, 0.0), &say("the device gives no input: silence, not a fault"))?;
        // One jack to both sides.
        done(&mut rpc, &mut s, "wires.disconnect", &format!(r#"{{"wire":{from_device}}}"#))?;
        let jack = wire(&mut rpc, &mut s, GRAPH_INPUT, effect, r#","channels":[[1,0],[1,1]]"#)?;
        sounds(&mut s, &[0.2, 0.5], (3.5, 3.5), &say("one jack"))?;
        // Another part: where graph.get says it leaves its chain, before its fader, so it keys while it is muted.
        let key = s.add("key", &fixture, "org.oscairn.test.audio-ports")?;
        let part = s.add_part("Key", PartInput { kind: InputKind::Audio, ..Default::default() }, None)?;
        s.insert_into_part(part, 0, key, Default::default())?;
        s.commit()?;
        done(&mut rpc, &mut s, "parts.level", &format!(r#"{{"part":{part},"level":1,"mute":true}}"#))?;
        done(&mut rpc, &mut s, "wires.disconnect", &format!(r#"{{"wire":{jack}}}"#))?;
        let graph = ask(&mut rpc, &mut s, "graph.get", "{}");
        let ends = result("graph.get", &graph)?;
        let Some(json::Value::Array(wires)) = ends.member("wires") else { return Err(graph) };
        let of_part = |w: &&json::Value| number(w, "part") == Ok(f64::from(part)) && matches!(w.member("fader"), Some(json::Value::Bool(true)));
        let end = wires.iter().find(of_part).ok_or_else(|| say("the part's end"))?;
        assert_eq!((number(end, "from")?, number(end, "fromPort")?), (f64::from(key), 30.0), "{name}");
        wire(&mut rpc, &mut s, key, effect, "")?;
        sounds(&mut s, &[0.2, 0.5], (1.4, 3.5), &say("another part, muted"))?;
        assert_eq!(ALLOCATIONS.load(SeqCst), 0, "{name}: the audio thread allocates and frees nothing");
        // A loop is refused.
        let back = ask(&mut rpc, &mut s, "wires.connect", &format!(r#"{{"kind":"audio","from":{effect},"to":{key},"fromPort":30,"toPort":10}}"#));
        let commit = ask(&mut rpc, &mut s, "graph.commit", "{}");
        assert!(back.contains("\"error\"") || commit.contains("\"error\""), "{name}: {back} {commit}");
    }
    place("", 0);
    Ok(())
}

#[test]
fn a_sidechain_is_saved_and_kept_where_its_input_is_missing() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO_PORTS"]) else { return Ok(()) };
    let home = Home::new("sidechain-saved")?;
    place("", 0);
    let mut rpc = JsonRpc::new();
    let (saved, again) = (home.path("saved"), home.path("again"));
    {
        let mut s = rig(2)?;
        let effect = vocoder(&mut s, &fixture)?;
        wire(&mut rpc, &mut s, GRAPH_INPUT, effect, "")?;
        s.save_performance(&saved)?;
    }
    let connected = |rpc: &mut JsonRpc, s: &mut Session| ask(rpc, s, "graph.get", "{}").contains(r#""toPort":20,"channels":[],"level":1,"pan":0,"mute":false,"solo":false,"zones":[],"send":0,"split":0,"lane":0,"fader":false,"connected":true"#);
    {
        let mut s = rig(2)?;
        s.load_performance(&saved, true)?;
        assert_eq!(failures(&s), "");
        assert!(connected(&mut rpc, &mut s));
        sounds(&mut s, &[0.2, 0.5], (1.4, 3.5), "opened again")?;
    }
    {
        // No audio input here: it opens, the side input silent, and is saved with its wire.
        let mut s = rig(0)?;
        s.load_performance(&saved, true)?;
        assert_eq!(failures(&s), "");
        assert!(!connected(&mut rpc, &mut s));
        sounds(&mut s, &[], (0.0, 0.0), "without the input")?;
        s.save_performance(&again)?;
    }
    let mut s = rig(2)?;
    s.load_performance(&again, true)?;
    assert!(connected(&mut rpc, &mut s));
    sounds(&mut s, &[0.2, 0.5], (1.4, 3.5), "back where the input is")?;
    // The port list is still checked for what it is.
    let file = std::path::Path::new(&saved).join("performance.json");
    let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    let at = text.find("\"audioInputs\"").ok_or("audioInputs")?;
    let end = at + text[at..].find(']').ok_or("its end")? + 1;
    for bad in ["7".to_owned(), "[{\"id\":-1,\"channels\":2,\"flags\":0}]".into(), "[{\"id\":0}]".into(), format!("[{}]", vec!["{\"id\":0,\"channels\":2,\"flags\":0}"; 1000].join(","))] {
        std::fs::write(&file, format!("{}\"audioInputs\":{bad}{}", &text[..at], &text[end..])).map_err(|e| e.to_string())?;
        assert!(s.load_performance(&saved, true).is_err(), "{:.60}", bad);
    }
    Ok(())
}

#[test]
fn an_imported_part_listens_to_an_audio_input_that_is_here() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO_PORTS"]) else { return Ok(()) };
    let home = Home::new("sidechain-import")?;
    place("", 0);
    let saved = home.path("saved");
    {
        let mut s = rig(2)?;
        s.s = Session::with_layout(48000.0, FRAMES as u32, vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }], vec![Port { id: 0, channels: 2 }])?;
        let through = s.add("through", &fixture, "org.oscairn.test.audio-ports")?;
        let part = s.add_part("Guitar", PartInput { kind: InputKind::Audio, port: 1, ..Default::default() }, None)?;
        s.insert_into_part(part, 0, through, Default::default())?;
        s.commit()?;
        s.save_performance(&saved)?;
    }
    let mut s = rig(2)?;
    let done = s.import_performance(&saved, &[], &[])?;
    assert_eq!(done.notes, ["Guitar listens to the first audio input: this device has no input 1"]);
    s.commit()?;
    sounds(&mut s, &[0.2, 0.5], (0.2, 0.5), "the first input")?;
    let refused = rig(0)?.import_performance(&saved, &[], &[]).err().unwrap_or_default();
    assert!(refused.contains("Guitar listens to an audio input this device does not have"), "{refused}");
    Ok(())
}
