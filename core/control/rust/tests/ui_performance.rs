// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn.performance (RFC 0048 step 7a) through the control protocol: a UI reading `ui.performance` is given the notes,
//! held keys, wheels, pedals, controls and transport its part is played, the audio allocating nothing; a flood read as fast
//! as a UI can loses only old notes, each counted, and never holds a block back; and the request has no way to change
//! anything.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{ask, fixtures, forbid_allocation, result, session, Home, Res};
use oscairn_control::json::Value;
use oscairn_control::session::{NoteZone, PartInput, SessionAudio};
use oscairn_control::JsonRpc;
use oscairn_engine_core::Event;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::Arc;

const FRAMES: usize = 64;

fn num(v: &Value, path: &[&str]) -> f64 {
    let mut v = v;
    for p in path {
        v = v.member(p).unwrap_or_else(|| panic!("no {p}"));
    }
    match v {
        Value::Number(n) => n.parse().unwrap(),
        _ => panic!("{path:?} is no number"),
    }
}
fn keys(v: &Value, name: &str) -> Vec<(u8, bool)> {
    let Some(Value::Array(notes)) = v.member(name) else { panic!("no {name}") };
    notes.iter().map(|n| (num(n, &["key"]) as u8, matches!(n.member("on"), Some(Value::Bool(true))))).collect()
}

/// One block of `events` from input 1, allocating nothing.
fn render(audio: &mut SessionAudio, events: &[Event]) {
    let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
    let sources = vec![1u8; events.len()];
    assert!(forbid_allocation(|| audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, events, &[], &sources)));
}

#[test]
fn a_ui_sees_what_its_part_is_played_and_a_flood_never_holds_the_audio_back() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("ui-performance")?;
    let common::Rig { mut audio, mut s } = session(FRAMES)?;
    let a = s.add("synth", &synth, "")?;
    // The part hears keys up to 71 on channel 1 alone.
    let zone = NoteZone { high_key: 71, channels: 1, ..NoteZone::default() };
    let part = s.add_part("Keys", PartInput { zones: vec![zone], ..PartInput::default() }, None)?;
    s.insert_into_part(part, 0, a, Default::default())?;
    s.commit()?;
    let mut rpc = JsonRpc::new();
    let all = r#""inputs":["notes","pedals","wheels","controls","transport"]"#;
    let mut read = |s: &mut oscairn_control::session::Session, since: Option<f64>| -> Res<Value> {
        let since = since.map(|c| format!(r#","since":{c}"#)).unwrap_or_default();
        result("ui.performance", &ask(&mut rpc, s, "ui.performance", &format!(r#"{{"node":{a},{all}{since}}}"#)))
    };

    let knob = ask(&mut JsonRpc::new(), &mut s, "controls.add", &format!(r#"{{"name":"Brightness","part":{part}}}"#));
    let knob = num(&result("controls.add", &knob)?, &["control"]);
    let other = num(&result("controls.add", &ask(&mut JsonRpc::new(), &mut s, "controls.add", r#"{"name":"Elsewhere"}"#))?, &["control"]);
    assert!(ask(&mut JsonRpc::new(), &mut s, "controls.set", &format!(r#"{{"control":{knob},"value":0.25}}"#)).contains("result"));
    let first = read(&mut s, None)?;
    assert!(keys(&first, "notes").is_empty() && keys(&first, "held").is_empty(), "nothing played yet: {first:?}");
    let cursor = num(&first, &["cursor"]);
    let reply = ask(&mut JsonRpc::new(), &mut s, "transport.set", r#"{"playing":true}"#);
    assert!(reply.contains("result"), "{reply}");
    let played = [
        Event::midi(0x90, 60, 100, 0),
        Event::midi(0x90, 80, 100, 0), // above the zone
        Event::midi(0x91, 62, 100, 0), // another channel
        Event::midi(0xb0, 64, 127, 0),
        Event::midi(0xb0, 1, 50, 0),
        Event::midi(0xe0, 0, 0x60, 0),
        Event::midi(0xb1, 11, 9, 0), // expression on a channel the part does not hear
    ];
    render(&mut audio, &played);
    let got = read(&mut s, Some(cursor))?;
    assert_eq!(keys(&got, "notes"), [(60, true)], "{got:?}");
    let Some(Value::Array(held)) = got.member("held") else { panic!("{got:?}") };
    assert_eq!(held.iter().map(|k| num(k, &[]) as u8).collect::<Vec<_>>(), [60, 62], "held keys in its range, on any channel (they carry none): {got:?}");
    assert_eq!((num(&got, &["dropped"]), num(&got, &["wheels", "modWheel"]), num(&got, &["wheels", "pitchBend"])), (0.0, 50.0, f64::from(0x60 << 7)));
    assert_eq!(num(&got, &["pedals", "sustain"]), 127.0);
    assert!(got.member("pedals").and_then(|p| p.member("expression")).is_none(), "channel 2's expression is not this part's: {got:?}");
    assert!(matches!(got.member("transport").and_then(|t| t.member("playing")), Some(Value::Bool(true))), "{got:?}");
    let Some(Value::Array(controls)) = got.member("controls") else { panic!("{got:?}") };
    let controls: Vec<(f64, f64)> = controls.iter().map(|c| (num(c, &["control"]), num(c, &["value"]))).collect();
    assert_eq!(controls, [(knob, 0.25)], "its part's control, not the Performance's {other}: {got:?}");
    let only = result("ui.performance", &ask(&mut JsonRpc::new(), &mut s, "ui.performance", &format!(r#"{{"node":{a},"inputs":["wheels"]}}"#)))?;
    assert!(only.member("wheels").is_some() && only.member("notes").is_none() && only.member("transport").is_none(), "only what is asked: {only:?}");

    // A flood on the audio thread while a UI reads as fast as it can: every block renders allocating nothing (the writer
    // touches only atomics, so it waits for nothing), and each note is either given or counted lost.
    let cursor = num(&got, &["cursor"]);
    const BLOCKS: usize = 400;
    const PER_BLOCK: usize = 200;
    const UNREAD: usize = 3; // blocks played before the UI reads again: more notes than the ring keeps
    let flood: Vec<Event> = (0..PER_BLOCK).map(|i| Event::midi(if i % 2 == 0 { 0x90 } else { 0x80 }, (i % 60) as u8, 90, 0)).collect();
    for _ in 0..UNREAD {
        render(&mut audio, &flood);
    }
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let player = std::thread::spawn(move || {
        for _ in 0..BLOCKS {
            render(&mut audio, &flood);
        }
        flag.store(true, Release);
    });
    let (mut cursor, mut given, mut lost, mut reads) = (cursor, 0usize, 0.0, 0);
    loop {
        let finished = done.load(Acquire);
        let got = read(&mut s, Some(cursor))?;
        given += keys(&got, "notes").len();
        lost += num(&got, &["dropped"]);
        cursor = num(&got, &["cursor"]);
        reads += 1;
        if finished {
            break;
        }
    }
    player.join().unwrap();
    assert_eq!(given as f64 + lost, ((BLOCKS + UNREAD) * PER_BLOCK) as f64, "each note given or counted ({reads} reads, {lost} lost)");
    assert!(lost >= (UNREAD * PER_BLOCK - oscairn_control::session::LIVE_NOTES) as f64, "a UI behind loses the oldest: {given} given");
    Ok(())
}

#[test]
fn the_request_is_read_only_and_bounded() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("ui-performance-hostile")?;
    let mut s = session(FRAMES)?;
    let a = s.add("synth", &synth, "")?;
    s.commit()?;
    let mut rpc = JsonRpc::new();
    for (params, why) in [
        (format!(r#"{{"node":{a},"inputs":["notes"],"notes":[{{"key":60,"on":true}}]}}"#), "Unknown or duplicate parameter"),
        (format!(r#"{{"node":{a},"inputs":["wheels"],"wheels":{{"pitchBend":0}}}}"#), "Unknown or duplicate parameter"),
        (format!(r#"{{"node":{a},"inputs":["audio"]}}"#), "Expected each of"),
        (format!(r#"{{"node":{a},"inputs":["notes","notes"]}}"#), "Expected each of"),
        (format!(r#"{{"node":{a},"inputs":[]}}"#), "Array size"),
        (format!(r#"{{"node":{a},"inputs":["notes","pedals","wheels","controls","transport","notes"]}}"#), "Array size"),
        (format!(r#"{{"node":{a},"inputs":["notes"],"since":-1}}"#), "Integer outside"),
        (format!(r#"{{"node":{a},"inputs":["notes"],"since":1.5}}"#), "Integer outside"),
        (format!(r#"{{"node":{a}}}"#), "Expected an array"),
        (r#"{"node":999,"inputs":["notes"]}"#.to_owned(), "node"),
    ] {
        let reply = ask(&mut rpc, &mut s, "ui.performance", &params);
        assert!(reply.contains(r#""error""#) && reply.contains(why), "{params}: {reply}");
    }
    // A cursor from the future (another engine run, or made up) reads from now, not past the ring.
    let far = ask(&mut rpc, &mut s, "ui.performance", &format!(r#"{{"node":{a},"inputs":["notes"],"since":9007199254740992}}"#));
    assert!(far.contains(r#""notes":[],"dropped":0"#), "{far}");
    Ok(())
}
