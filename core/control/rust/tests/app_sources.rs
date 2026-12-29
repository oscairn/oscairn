// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! An app's own MIDI source and part-targeted notes (#985): `apps.registerSource` lists a source of the app's own among
//! the MIDI inputs, its notes play the Performance as wired, `notes.send`'s `part` plays one part only, and the app gone
//! lets go of all its source held. Its own test binary: the environment and the data folder are the process's.
mod common;
use common::*;
use oscairn_control::json::Value;
use oscairn_control::session::{ChainPlace, DeviceRule, DEVICE_RULE_KINDS, EndpointKind, MidiEndpoint, PartInput};
use oscairn_control::JsonRpc;

const GAIN: u32 = 7;
const MIDI: &str = "org.kick.test.midi";

/// Two parts of the fixture, 0.5 and 0.25 loud: what is heard says which played.
fn two_parts(s: &mut Rig, fixture: &str, input: PartInput) -> Res<(u32, u32)> {
    let (a, b) = (s.add("a", fixture, MIDI)?, s.add("b", fixture, MIDI)?);
    s.set_parameter(a, GAIN, 0.5)?;
    s.set_parameter(b, GAIN, 0.25)?;
    let bass = s.add_part("Bass", input, None)?;
    s.insert_into_part(bass, 0, a, ChainPlace::default())?;
    let pad = s.add_part("Pad", PartInput::default(), None)?;
    s.insert_into_part(pad, 0, b, ChainPlace::default())?;
    s.commit()?;
    Ok((bass, pad))
}
fn heard(s: &mut Rig) -> Res<f64> {
    block(s, FRAMES)?;
    let (l, _) = block(s, FRAMES)?;
    Ok(f64::from(l[FRAMES - 1]))
}
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}
fn call(rpc: &mut JsonRpc, s: &mut Rig, method: &str, params: &str) -> Res<Value> {
    let reply = ask(rpc, s, method, params);
    result(method, &reply)
}
fn refused(rpc: &mut JsonRpc, s: &mut Rig, method: &str, params: &str) -> Option<String> {
    let reply = ask(rpc, s, method, params);
    oscairn_control::json::parse(reply.as_bytes()).and_then(|r| r.member("error").and_then(|e| e.member("code")).map(|c| format!("{c:?}")))
}
fn app_inputs(s: &Rig) -> Vec<(u8, String)> {
    s.session_status().midi_inputs.iter().filter(|e| e.kind == EndpointKind::App).map(|e| (e.source, e.name.clone())).collect()
}

#[test]
fn an_apps_source_is_listed_and_plays_the_performance_as_wired() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("app-source-plays")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    two_parts(&mut s, &fixture, PartInput::default())?;
    let wires = s.wires().len();
    let mut app = JsonRpc::new();
    let answer = call(&mut app, &mut s, "apps.registerSource", r#"{"name":"Groovebox"}"#)?;
    assert_eq!(number(&answer, "source")?, 63.0, "an app's source is numbered down from 63");
    assert_eq!(app_inputs(&s), vec![(63, "Groovebox".to_owned())]);
    let status = format!("{:?}", call(&mut app, &mut s, "session.status", "{}")?);
    assert!(status.contains("Groovebox") && status.contains("app"), "session.status lists it as kind app: {status}");
    // The host's inputs change: the app's source is kept beside them.
    s.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 1, name: "KeyLab".into(), port: 0 }]);
    assert_eq!(app_inputs(&s), vec![(63, "Groovebox".to_owned())], "a host's new input list keeps the app's source");
    assert!(refused(&mut app, &mut s, "apps.registerSource", r#"{"name":"KeyLab"}"#).is_some(), "a name already an input is refused");
    assert!(refused(&mut app, &mut s, "apps.registerSource", r#"{"name":""}"#).is_some(), "an empty name is refused");
    let mut drums = JsonRpc::new();
    let answer = call(&mut drums, &mut s, "apps.registerSource", r#"{"name":"Drum Machine"}"#)?;
    assert_eq!(number(&answer, "source")?, 62.0, "a second app takes the next number down, a name with a space too");
    drums.let_go(&mut s);
    assert_eq!(app_inputs(&s), vec![(63, "Groovebox".to_owned())], "only the app gone loses its source");
    call(&mut app, &mut s, "notes.send", r#"{"on":true,"key":48,"input":"Groovebox"}"#)?;
    assert!(near(heard(&mut s)?, 0.75), "the app's note plays both parts as wired");
    assert_eq!(s.session_status().held_notes, vec![(63, vec![48])], "held on the app's source");
    call(&mut app, &mut s, "notes.send", r#"{"on":false,"key":48,"input":"Groovebox"}"#)?;
    assert!(near(heard(&mut s)?, 0.0), "released");
    assert_eq!(s.wires().len(), wires, "no wire was edited");
    Ok(())
}

#[test]
fn a_part_whose_devices_name_the_app_hears_only_it() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("app-source-rule")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let mut rule = DeviceRule::default();
    (rule.kind, rule.pattern) = (DEVICE_RULE_KINDS.iter().position(|k| *k == "app").ok_or("no app kind")?, "Groovebox".into());
    let mut app = JsonRpc::new();
    call(&mut app, &mut s, "apps.registerSource", r#"{"name":"Groovebox"}"#)?;
    two_parts(&mut s, &fixture, PartInput { devices: vec![rule], ..PartInput::default() })?;
    s.note(true, 48, 1.0, 0)?;
    assert!(near(heard(&mut s)?, 0.25), "the keys play the other part only");
    s.note(false, 48, 0.0, 0)?;
    heard(&mut s)?;
    call(&mut app, &mut s, "notes.send", r#"{"on":true,"key":50,"input":"Groovebox"}"#)?;
    assert!(near(heard(&mut s)?, 0.75), "the app plays both");
    Ok(())
}

#[test]
fn a_note_sent_to_a_part_plays_that_part_only() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("app-source-part")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (bass, pad) = two_parts(&mut s, &fixture, PartInput::default())?;
    let mut app = JsonRpc::new();
    call(&mut app, &mut s, "apps.registerSource", r#"{"name":"Groovebox"}"#)?;
    call(&mut app, &mut s, "notes.send", &format!(r#"{{"on":true,"key":48,"input":"Groovebox","part":{bass}}}"#))?;
    let x = heard(&mut s)?;
    assert!(near(x, 0.5), "only the bass part plays: {x}");
    call(&mut app, &mut s, "notes.send", &format!(r#"{{"on":false,"key":48,"input":"Groovebox","part":{bass}}}"#))?;
    assert!(near(heard(&mut s)?, 0.0), "released");
    call(&mut app, &mut s, "notes.send", &format!(r#"{{"on":true,"key":50,"part":{pad}}}"#))?;
    assert!(near(heard(&mut s)?, 0.25), "only the pad part plays, from the built-in source too");
    call(&mut app, &mut s, "notes.send", &format!(r#"{{"on":false,"key":50,"part":{pad}}}"#))?;
    assert!(near(heard(&mut s)?, 0.0), "released");
    for bad in [r#"{"on":true,"key":48,"part":0}"#.to_owned(), format!(r#"{{"on":true,"key":48,"part":{}}}"#, bass + pad + 1)] {
        assert_eq!(refused(&mut app, &mut s, "notes.send", &bad).as_deref(), Some(r#"Number("-32602")"#), "{bad}");
    }
    Ok(())
}

#[test]
fn an_app_gone_with_a_key_and_pedal_held_lets_go_and_its_source_goes() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("app-source-gone")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (bass, _) = two_parts(&mut s, &fixture, PartInput::default())?;
    let mut app = JsonRpc::new();
    call(&mut app, &mut s, "apps.registerSource", r#"{"name":"Groovebox"}"#)?;
    // The pedal down, a key played and released under it, and another held to one part: only the app's source holds them.
    call(&mut app, &mut s, "notes.controller", r#"{"controller":64,"value":127,"input":"Groovebox"}"#)?;
    call(&mut app, &mut s, "notes.send", r#"{"on":true,"key":48,"input":"Groovebox"}"#)?;
    call(&mut app, &mut s, "notes.send", r#"{"on":false,"key":48,"input":"Groovebox"}"#)?;
    call(&mut app, &mut s, "notes.send", &format!(r#"{{"on":true,"key":52,"input":"Groovebox","part":{bass}}}"#))?;
    assert!(near(heard(&mut s)?, 0.75), "the pedal holds both parts");
    app.let_go(&mut s); // the app's connection ended
    assert!(near(heard(&mut s)?, 0.0), "the app gone, nothing it held still sounds");
    assert!(s.session_status().held_notes.is_empty(), "no key held: {:?}", s.session_status().held_notes);
    assert!(app_inputs(&s).is_empty(), "its source is gone from the inputs");
    let mut again = JsonRpc::new();
    assert_eq!(number(&call(&mut again, &mut s, "apps.registerSource", r#"{"name":"Groovebox"}"#)?, "source")?, 63.0, "its name and number are free again");
    Ok(())
}
