// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! control_flow.cpp on the Rust Session: a drag's gestures coalesced to begin, final value and end, per-subscriber rate
//! limits and history loss, two gestures before a tick, backpressure on the plugin's event queue, a plugin's output
//! overflow, staged graph edits and a refused cycle, removal, and a loaded Performance notifying graph.changed.
//! Its own test binary: the placement policy and the data folder are the process's.
mod common;
use common::*;
use oscairn_control::session::{ChangeKind, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::JsonRpc;
use oscairn_engine_core::Event;

const FRAMES64: usize = 64;
const PARAM_VALUE: u16 = 5; // CLAP_EVENT_PARAM_VALUE
const MAX_EVENTS: usize = 2048; // the plugin host's queue

/// A block of `events`, with no tick before it; the first sample of its left channel.
fn render(s: &mut Rig, events: &[Event]) -> f32 {
    let (mut l, mut r) = (vec![0f32; FRAMES64], vec![0f32; FRAMES64]);
    let ok = forbid_allocation(|| s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES64 as u32, events, &[], &[]));
    assert!(ok, "render");
    l[0]
}
fn subscribe(rpc: &mut JsonRpc, s: &mut Rig, method: &str, topic: &str, all: bool) {
    let reply = ask(rpc, s, method, &format!(r#"{{"topics":["{topic}"],"allChanges":{all}}}"#));
    assert!(reply.contains("accepted"), "{method} {topic}: {reply}");
}
fn contains(messages: &[String], what: &str) -> bool {
    messages.iter().any(|m| m.contains(what))
}
#[test]
fn control_flow() -> Res {
    let Some([plugin]) = fixtures(["OSCAIRN_TEST_CONTROL"]) else { return Ok(()) };
    let home = Home::new("control-flow")?;
    place("", 0);
    let mut s = session(FRAMES64)?;
    let a = s.add("a", &plugin, "")?;
    s.connect_notes(GRAPH_INPUT, a)?;
    s.connect_audio(a, GRAPH_OUTPUT)?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    assert_eq!(render(&mut s, &[]), 0.5, "held note before edits");
    let (mut one, mut two) = (JsonRpc::new(), JsonRpc::new());
    subscribe(&mut one, &mut s, "subscribe", "params.changed", false);
    subscribe(&mut two, &mut s, "subscribe", "params.changed", true);

    // A long drag reaches the plugin as begin, the final value and end.
    s.parameter_gesture(a, 1, true)?;
    for i in 0..10000 {
        assert!(s.set_parameter(a, 1, f64::from(i % 100) / 100.0)?, "coalescing accepts a long drag");
    }
    assert!(s.set_parameter(a, 1, 0.75)? && s.parameter_gesture(a, 1, false)?, "final value and end accepted");
    s.service()?;
    assert_eq!(render(&mut s, &[]), 0.75, "coalesced final value rendered");
    let before_echo = s.change_sequence();
    s.service()?;
    let received = s.changes_after(before_echo).events;
    assert_eq!(received.len(), 3, "plugin received only begin, final value, end: {received:?}");
    assert!(
        received[0].kind == ChangeKind::GestureBegin && received[1].kind == ChangeKind::Value && received[1].value == 0.75 && received[2].kind == ChangeKind::GestureEnd,
        "gesture delivery ordering"
    );
    assert!(received[0].plugin, "plugin-originated gestures collected");
    assert!(contains(&two.notifications(&mut s, 0), "session.resync"), "slow all-change subscriber is told history was lost");
    one.notifications(&mut s, 0);

    // A client that dies with a knob held (a UI that crashed): its connection's end ends the gesture it began (#861), not
    // one it ended itself.
    let mut gone = JsonRpc::new();
    for (param, begin) in [(1, true), (1, false), (1, true)] {
        let reply = ask(&mut gone, &mut s, "params.gesture", &format!(r#"{{"node":{a},"param":{param},"begin":{begin}}}"#));
        assert!(reply.contains("accepted"), "{reply}");
    }
    let held = s.change_sequence();
    for _ in 0..2 {
        gone.let_go(&mut s); // the second has nothing left to end
    }
    let ended: Vec<_> = s.changes_after(held).events.iter().map(|e| (e.kind, e.node, e.param)).collect();
    assert_eq!(ended, [(ChangeKind::GestureEnd, a, 1)]);
    s.service()?;
    render(&mut s, &[]);
    s.service()?;
    one.notifications(&mut s, 0);
    two.notifications(&mut s, 0);

    // Each subscriber's own rate: the default one is limited and takes the latest, the all-changes one has every.
    s.set_parameter(a, 1, 0.2)?;
    s.set_parameter(a, 1, 0.3)?;
    assert!(one.notifications(&mut s, 1).is_empty(), "default notification rate limited");
    let all = two.notifications(&mut s, 1);
    assert!(contains(&all, r#""value":0.2"#) && contains(&all, r#""value":0.3"#), "all changes retained per subscriber: {all:?}");
    let coalesced = one.notifications(&mut s, 16_666_667);
    assert!(!contains(&coalesced, r#""value":0.2"#) && contains(&coalesced, r#""value":0.3"#), "default notification uses latest value: {coalesced:?}");
    subscribe(&mut one, &mut s, "unsubscribe", "params.changed", false);
    assert!(one.notifications(&mut s, 33_333_334).is_empty(), "unsubscribe stops delivery");
    s.service()?;
    render(&mut s, &[]);
    s.service()?;

    // Two complete gestures before a tick keep both final values.
    for value in [0.45, 0.55] {
        s.parameter_gesture(a, 1, true)?;
        s.set_parameter(a, 1, value)?;
        s.parameter_gesture(a, 1, false)?;
    }
    s.service()?;
    assert_eq!(render(&mut s, &[]), 0.45, "first gesture final value retained");
    s.service()?;
    assert_eq!(render(&mut s, &[]), 0.55, "second gesture final value retained");
    s.service()?;

    // The plugin's event queue full by ticking without rendering: the refused last value and end survive, and a held note is never reset.
    s.parameter_gesture(a, 1, true)?;
    s.service()?;
    for _ in 0..MAX_EVENTS + 20 {
        s.set_parameter(a, 1, 0.4)?;
        s.service()?;
    }
    assert!(s.set_parameter(a, 1, 0.81)? && s.parameter_gesture(a, 1, false)?, "pending final drag is accepted under backpressure");
    s.service()?;
    for _ in 0..12 {
        assert!(render(&mut s, &[]) > 0.0, "queue refusal never resets held note");
        s.service()?;
    }
    assert!((render(&mut s, &[]) - 0.81).abs() < 1e-6, "retained final value eventually arrives without resending");
    let changes = s.changes_after(0);
    assert!(changes.events.iter().any(|c| c.plugin && c.kind == ChangeKind::GestureEnd), "gesture end eventually reaches plugin");

    // A plugin emitting faster than the control thread drains its output is a loss apart from the history wrapping.
    let before_overflow = s.change_sequence();
    let mut event = Event::header(56, 0, 0, PARAM_VALUE, 0);
    event.set_u32(16, 1);
    event.set_address(32, -1, -1, -1, -1);
    event.set_f64(48, 0.81);
    for _ in 0..9 {
        render(&mut s, &[event; 256]);
    }
    s.service()?;
    assert!(s.changes_after(before_overflow).events.iter().any(|c| c.kind == ChangeKind::Resync), "plugin output overflow explicitly requests resynchronization");

    // Staged topology and a rejected cycle leave the active plan playing.
    subscribe(&mut one, &mut s, "subscribe", "graph.changed", false);
    let revision = s.revision();
    let b = s.add("", &plugin, "")?;
    s.disconnect(oscairn_control::session::WireKind::Audio, a, GRAPH_OUTPUT)?;
    s.connect_audio(a, b)?;
    s.connect_audio(b, GRAPH_OUTPUT)?;
    assert!(s.staged() && s.node_name(b) == Some(""), "unnamed staged node supported");
    assert!((render(&mut s, &[]) - 0.81).abs() < 1e-6, "staged edits not audible");
    s.connect_audio(b, a)?;
    assert!(s.commit().is_err() && s.revision() == revision, "cycle preserves revision");
    assert!(one.notifications(&mut s, 0).is_empty(), "failed commit does not notify");
    assert!((render(&mut s, &[]) - 0.81).abs() < 1e-6, "failed commit preserves audio");
    s.disconnect(oscairn_control::session::WireKind::Audio, b, a)?;
    s.commit()?;
    let level = render(&mut s, &[]);
    assert!((level - 0.81).abs() < 1e-6 && contains(&one.notifications(&mut s, 0), "graph.changed"), "repaired graph commits and notifies: {level}");
    s.remove(b, false)?;
    s.connect_audio(a, GRAPH_OUTPUT)?;
    s.commit()?;
    assert!(s.node_name(b).is_none() && (render(&mut s, &[]) - 0.81).abs() < 1e-6, "remove prunes connections without losing survivor state");

    // Removal cancels pending commands and forgets the name; IDs are not reused.
    s.set_parameter(a, 1, 0.1)?;
    s.remove(a, false)?;
    s.commit()?;
    assert_eq!(render(&mut s, &[]), 0.0, "removing instrument silences graph");
    let next = s.add("a", &plugin, "")?;
    assert!(next > b, "node IDs not reused");
    s.service()?;

    // A Performance loaded (by any client) is a graph resync: a graph.changed subscriber hears it.
    s.connect_notes(GRAPH_INPUT, next)?;
    s.connect_audio(next, GRAPH_OUTPUT)?;
    s.commit()?;
    let saved = home.path("saved");
    s.save_performance(&saved)?;
    one.notifications(&mut s, 100_000_000);
    s.load_performance(&saved, false)?;
    s.service()?;
    assert!(contains(&one.notifications(&mut s, 200_000_000), "graph.changed"), "a loaded Performance notifies graph.changed subscribers");
    Ok(())
}

/// json_rpc.cpp's equivalence: the transport, a note and two parameters set by JSON-RPC on one Session and by the typed
/// calls on another render the same audio, sample for sample, over uneven blocks, the audio half allocating nothing.
#[test]
fn json_and_typed_controls_render_the_same_audio() -> Res {
    let Some([plugin]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("json-audio")?;
    place("", 0);
    let rig = || -> Res<(Rig, u32)> {
        let mut s = session(512)?;
        let synth = s.add("synth", &plugin, "")?;
        s.connect_notes(GRAPH_INPUT, synth)?;
        s.connect_audio(synth, GRAPH_OUTPUT)?;
        s.commit()?;
        Ok((s, synth))
    };
    let ((mut wire, wire_synth), (mut direct, synth)) = (rig()?, rig()?);
    let mut rpc = JsonRpc::new();
    let mut call = |wire: &mut Rig, method: &str, params: &str| {
        let reply = ask(&mut rpc, wire, method, params);
        assert!(!reply.contains(r#""error""#), "{method}: {reply}");
    };
    let (mut energy, mut last) = (0f64, 1f32);
    for i in 0..500 {
        match i {
            0 => {
                call(&mut wire, "transport.set", r#"{"playing":true,"tempo":137}"#);
                direct.set_playing(true);
                direct.set_tempo(137.0)?;
            }
            1 => {
                call(&mut wire, "notes.send", r#"{"on":true,"key":57,"velocity":0.73,"channel":2}"#);
                direct.note(true, 57, 0.73, 2)?;
            }
            20 => {
                call(&mut wire, "params.set", &format!(r#"{{"values":[{{"node":"synth","param":1,"value":0.82}},{{"node":{wire_synth},"param":2,"value":0.4}}]}}"#));
                direct.set_parameter(synth, 1, 0.82)?;
                direct.set_parameter(synth, 2, 0.4)?;
            }
            45 => {
                call(&mut wire, "notes.send", r#"{"on":false,"key":57,"channel":2}"#);
                direct.note(false, 57, 0.0, 2)?;
            }
            _ => {}
        }
        let frames = if i % 2 == 1 { 37 } else { 512 };
        let render = |s: &mut Rig| -> Res<(Vec<f32>, Vec<f32>)> {
            s.service()?;
            let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
            assert!(forbid_allocation(|| s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32, &[], &[], &[])), "render");
            Ok((l, r))
        };
        let (by_json, typed) = (render(&mut wire)?, render(&mut direct)?);
        assert!(by_json == typed, "JSON and typed controls render the same audio (block {i})");
        energy += by_json.0.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>();
        last = by_json.0[36].abs();
    }
    assert!(energy >= 1.0 && last <= 1e-6, "the note sounded ({energy}) and was released ({last})");
    Ok(())
}
