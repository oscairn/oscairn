// SPDX-License-Identifier: AGPL-3.0-or-later
//! The on-screen playing keyboard's tests (src/piano.rs): what the JUCE KeyboardWindow offers (notes as
//! an input's, the computer's keys, octaves, Fixed and Sustain, bands, the input's held keys lit, closing
//! when the input goes), the knobs and cursor added for use without touch, and the shell opening it.

use super::*;
use crate::piano::{Outcome, Piano};
use crate::PianoState;

fn keys(ui: &Shell) -> Vec<crate::PianoKey> {
    ui.global::<PianoState>().get_keys().iter().collect()
}

/// What it sent as (method, on, key, velocity, input) after the last call.
fn sent(p: &mut Piano) -> Vec<(bool, u64, Option<f64>, Option<String>)> {
    std::mem::take(&mut p.out).into_iter().map(|(m, v)| {
        assert_eq!(m, "notes.send");
        (v["on"].as_bool().unwrap(), v["key"].as_u64().unwrap(), v["velocity"].as_f64(), v["input"].as_str().map(String::from))
    }).collect()
}

fn open(s: &Screen, input: &str) -> Piano {
    Piano::open(&s.ui, input, &json!({"midiInputs": [{"source": 3, "name": "Roland", "kind": "usb", "port": 0}], "heldNotes": []}), &super::part::part_graph(), false)
}

#[test]
fn touch_plays_as_the_input_with_fixed_velocity_and_sustain() {
    let s = Screen::new();
    let mut p = open(&s, "Roland");
    assert_eq!(keys(&s.ui).len(), 30, "the drawer's two and a half octaves");
    assert_eq!(s.ui.global::<PianoState>().get_range().as_str(), "C3–F5");
    assert_eq!(s.ui.global::<PianoState>().get_whites(), 18.);
    p.touch(0, true, 0.5);
    p.touch(0, false, 0.);
    assert_eq!(sent(&mut p), vec![(true, 48, Some(0.5), Some("Roland".into())), (false, 48, None, Some("Roland".into()))]);
    // Fixed: every note at 100/127, wherever the finger is.
    p.tap_control(2);
    p.touch(4, true, 0.2);
    assert_eq!(sent(&mut p)[0].2.map(|v| (v * 127.).round()), Some(100.));
    // Sustain: let go keys keep sounding until it is off.
    p.tap_control(3);
    p.touch(4, false, 0.);
    assert!(sent(&mut p).is_empty());
    assert!(keys(&s.ui)[4].held, "still shown sounding");
    p.tap_control(3);
    assert_eq!(sent(&mut p), vec![(false, 52, None, Some("Roland".into()))]);
    // The built-in keys send no input.
    let mut b = open(&s, "");
    b.touch(1, true, 1.);
    assert_eq!(sent(&mut b), vec![(true, 49, Some(1.0), None)]);
}

#[test]
fn computers_keys_and_octaves() {
    let s = Screen::new();
    let mut p = open(&s, "");
    assert!(p.typed("a", true) && p.typed("A", true), "its repeats pass: one note");
    assert!(p.typed(";", true));
    assert_eq!(sent(&mut p).iter().map(|n| (n.0, n.1, n.2)).collect::<Vec<_>>(), vec![(true, 60, Some(0.8)), (true, 76, Some(0.8))]);
    assert!(p.typed("a", false) && p.typed(";", false));
    assert_eq!(sent(&mut p).iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), vec![(false, 60), (false, 76)]);
    assert!(!p.typed("q", true), "not the keyboard's key");
    // Z and X: an octave down and up; a key held goes off where it began.
    p.typed("k", true);
    p.typed("x", true);
    assert_eq!(p.lowest(), 60);
    assert_eq!(sent(&mut p).iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), vec![(true, 72), (false, 72)]);
    for _ in 0..8 {
        p.typed("z", true);
    }
    assert_eq!(p.lowest(), 0, "four octaves down at most");
    p.typed("a", true);
    assert_eq!(sent(&mut p)[0].1, 12);
}

#[test]
fn knobs_and_cursor_without_touch() {
    let s = Screen::new();
    let mut p = open(&s, "");
    // The left knob: the octave.
    assert_eq!(p.act(Action::Move { pane: Some(0), by: 3 }), Outcome::Open);
    assert_eq!(s.ui.global::<PianoState>().get_range().as_str(), "C4–F6");
    p.act(Action::Move { pane: Some(0), by: -1 });
    // The right knob and the dial: the cursor, first on middle C (note 60 of C3..F5).
    p.act(Action::Move { pane: Some(1), by: 1 });
    assert_eq!(keys(&s.ui).iter().position(|k| k.cursor), Some(12));
    p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(keys(&s.ui).iter().position(|k| k.cursor), Some(13));
    p.act(Action::Confirm(None));
    assert_eq!(sent(&mut p).iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), vec![(true, 61)]);
    assert!(p.tapping() && keys(&s.ui)[13].held);
    p.tap_end();
    assert_eq!(sent(&mut p).iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), vec![(false, 61)]);
    // Past the last key: Octave down, Octave up, Fixed, Sustain, Close.
    p.act(Action::End(1));
    let controls = || s.ui.global::<PianoState>().get_controls().iter().map(|c| (c.label.to_string(), c.on, c.cursor)).collect::<Vec<_>>();
    assert_eq!(controls().last().unwrap(), &("Close".to_string(), false, true));
    p.act(Action::Move { pane: None, by: -1 });
    p.act(Action::Confirm(None));
    assert_eq!(controls()[3], ("Sustain".to_string(), true, true));
    // Cancel drops the cursor (sustain is let go with the keyboard), then closes.
    assert_eq!(p.act(Action::Cancel(None)), Outcome::Open);
    assert!(controls().iter().all(|c| !c.2));
    assert_eq!(p.act(Action::Cancel(None)), Outcome::Close);
    p.act(Action::End(1));
    assert_eq!(p.act(Action::Confirm(None)), Outcome::Close);
}

#[test]
fn shows_what_the_input_holds_the_parts_it_plays_and_goes_with_its_input() {
    let s = Screen::new();
    let mut p = open(&s, "Roland");
    let status = json!({"midiInputs": [{"source": 3, "name": "Roland", "kind": "usb", "port": 0}], "heldNotes": [{"source": 3, "keys": [50, 52]}, {"source": 0, "keys": [60]}]});
    assert!(p.status(&status));
    let lit: Vec<usize> = keys(&s.ui).iter().enumerate().filter(|k| k.1.lit).map(|k| k.0).collect();
    assert_eq!(lit, vec![2, 4], "the input's keys, not the built-in's");
    // Both parts of the graph play from any device; the Keys part's zone is 36 to 96, Low's the whole range.
    assert_eq!(p.zone_names().iter().map(|z| (z.0.as_str(), z.1, z.2)).collect::<Vec<_>>(), vec![("Keys", 36, 96), ("Low", 0, 127)]);
    assert_eq!(s.ui.global::<PianoState>().get_bands().row_count(), 2);
    // Unplugged: it says so, and its held keys are let go.
    p.touch(0, true, 1.);
    p.out.clear();
    assert!(!p.status(&json!({"midiInputs": [], "heldNotes": []})));
    p.close();
    assert_eq!(sent(&mut p), vec![(false, 48, None, Some("Roland".into()))]);
    assert!(!s.ui.global::<PianoState>().get_open());
    // The built-in keys stay with no inputs at all.
    let mut b = open(&s, "");
    assert!(b.status(&json!({"midiInputs": [], "heldNotes": [{"source": 0, "keys": [48]}]})));
    assert!(keys(&s.ui)[0].lit);
}

#[test]
fn only_a_named_device_plays_its_own_parts() {
    let s = Screen::new();
    let mut graph = super::part::part_graph();
    graph["parts"][0]["input"]["devices"] = json!([{"kind": "usbNamed", "port": 0, "pattern": "Roland", "match": "contains"}]);
    graph["parts"][1]["input"]["devices"] = json!([{"kind": "builtIn", "port": 0, "pattern": "", "match": "contains"}]);
    let status = json!({"midiInputs": [{"source": 3, "name": "Roland A-88", "kind": "usb", "port": 0}], "heldNotes": []});
    let names = |input: &str| Piano::open(&s.ui, input, &status, &graph, false).zone_names().into_iter().map(|z| z.0).collect::<Vec<_>>();
    assert_eq!(names("Roland A-88"), vec!["Keys"]);
    assert_eq!(names(""), vec!["Low"]);
}

// #992: the PART page no longer has a "Play on the screen keys" button; the top bar's keys icon opens the keyboard,
// and the profile says where it is offered: not on a device with keys of its own (the FANTOM-0).
#[test]
fn the_part_page_has_no_screen_keys_button_and_the_profile_offers_the_keyboard() {
    let graph = super::part::part_graph();
    let part = super::part::part_screen(&graph, 10);
    let (page, values, ..) = part.page();
    assert!(!page.to_string().contains("screen keys"), "no Play on the screen keys");
    assert!(values.iter().all(|v| v.0 != 17 && v.0 != 96), "its action and fact are gone");
    let layout: serde_json::Value = serde_json::from_str(crate::part::PAGE_LAYOUT).unwrap();
    assert!(layout["pages"].as_array().unwrap().iter().flat_map(|p| p["elements"].as_array().unwrap()).all(|e| e["parameter"]["id"] != 17), "the layout draws no such button");
    assert!(!crate::profile::Profile::load(Some("fantom-07")).unwrap().on_screen_keyboard);
    assert!(crate::profile::Profile::load(None).unwrap().on_screen_keyboard);
    assert!(crate::profile::Profile::load(Some("kick")).unwrap().on_screen_keyboard);
    assert!(!crate::profile::Profile::parse(r#"{"format":"oscairn.profile","controls":[{"kind":"keys","role":"notes"}]}"#).unwrap().on_screen_keyboard);
    assert!(crate::profile::Profile::parse(r#"{"format":"oscairn.profile","onScreenKeyboard":true,"controls":[{"kind":"keys","role":"notes"}]}"#).unwrap().on_screen_keyboard);
}

#[test]
fn the_shell_sends_its_notes_and_closes_it() {
    let mut f = Fixture::new("piano");
    f.engine.answer(); // session.hello
    f.pump();
    shell::open_piano("");
    let ui = f.screen.ui.clone_strong();
    assert!(ui.global::<PianoState>().get_open());
    let note = |f: &mut Fixture| loop {
        let r = f.engine.request();
        if r["method"] == "notes.send" {
            return r["params"].clone();
        }
    };
    shell::act(Action::Move { pane: Some(1), by: 1 });
    shell::act(Action::Confirm(None));
    assert_eq!(note(&mut f), json!({"on": true, "key": 60, "velocity": 0.8}));
    // The note ends after its tap.
    std::thread::sleep(crate::piano::TAP + std::time::Duration::from_millis(100));
    slint::platform::update_timers_and_animations();
    assert_eq!(note(&mut f), json!({"on": false, "key": 60}));
    // Z on the computer's keyboard moves the octave; Cancel twice closes it.
    assert!(shell::key("z"));
    assert_eq!(ui.global::<PianoState>().get_range().as_str(), "C2–F4");
    shell::act(Action::Cancel(None));
    shell::act(Action::Cancel(None));
    assert!(!ui.global::<PianoState>().get_open());
}

/// The note number of the keyboard's first key, from the range it shows ("C3–C5": 48).
fn range_low(ui: &Shell) -> i64 {
    let range = ui.global::<PianoState>().get_range().to_string();
    let first = range.split('–').next().unwrap_or("");
    let octave: i64 = first.chars().skip(1).take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(3);
    (octave + 1) * 12
}

fn cursor_key(ui: &Shell) -> Option<usize> {
    ui.global::<PianoState>().get_keys().iter().position(|k| k.cursor)
}

fn cursor_control(ui: &Shell) -> Option<usize> {
    ui.global::<PianoState>().get_controls().iter().position(|c| c.cursor)
}

// The no-touch walk: from Home by panel moves only, through the Performance tile, Play and the top bar's keys icon to
// the playing keyboard's drawer, then every stop its models declare is a dial stop and pressing it has its real
// effect — a key sounds with the part's input (notes.send, the note the range and the position give),
// Octave down/up and the octave knob move the range, Fixed and Sustain light their controls, Close is
// back on Play. The cursor first lands on middle C, so the walk sweeps back to the first
// key and then forward through every key and the header buttons.
#[test]
fn piano_walked_from_home_by_panel_moves_only() {
    let graph = super::part::part_graph();
    let mut f = Fixture::on("piano-walk", None); // the computer's profile offers the playing keyboard
    f.engine.answer(); // session.hello
    f.pump();
    let ui = f.screen.ui.clone_strong();
    let settle = |f: &mut Fixture| {
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(12)) {
            let method = r["method"].as_str().unwrap_or_default().to_string();
            let result = match method.as_str() {
                "graph.get" => graph.clone(),
                "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
                "library.query" => json!({"items": [], "total": 0}),
                "library.libraries" => json!({"libraries": []}),
                "session.status" => json!({"midiInputs": [], "midiOutputs": [], "failures": []}),
                "harmony.get" => json!({"key": {"root": 0, "scale": [0, 2, 4, 5, 7, 9, 11], "name": "Major"}, "parts": [], "scales": ["Major", "Minor"]}),
                "edit.history" | "edit.undo" | "edit.redo" => json!({"undo": "", "redo": ""}),
                "window.info" => json!({"available": false}),
                "presets.list" => json!({"presets": []}),
                "record.get" => json!({"recording": 0, "retro": {"seconds": 30}, "takes": []}),
                "parts.meters" => json!({"meters": []}),
                _ => json!({}),
            };
            f.reply(&r, json!({"result": result}));
        }
    };
    settle(&mut f);
    // Panel moves only, from Home: the cursor onto the Performance tile, confirmed, opens Play.
    let mut total = std::collections::BTreeMap::<String, i64>::new();
    let mut nav = |f: &mut Fixture, key: &str, by: i64| {
        *total.entry(key.into()).or_default() += by;
        f.navigation(json!(total.clone()));
    };
    nav(&mut f, "move", 0); // the first read is only a baseline
    settle(&mut f);
    nav(&mut f, "move", 1); // the cursor onto the Performance tile
    settle(&mut f);
    nav(&mut f, "confirm", 1);
    settle(&mut f);
    assert_eq!(ui.get_screen(), 3, "the Performance tile opens Play");
    // Into the top bar and along it to the keys icon, pressed.
    nav(&mut f, "move:2", 1);
    for _ in 0..12 {
        if ui.global::<crate::Bar>().get_keys_cursor() {
            break;
        }
        nav(&mut f, "move:2", 1);
    }
    assert!(ui.global::<crate::Bar>().get_keys_cursor(), "the keys icon is a stop of the bar");
    nav(&mut f, "confirm", 1);
    settle(&mut f);
    assert!(ui.global::<PianoState>().get_open(), "the keys icon opens the playing keyboard");
    assert!(ui.global::<crate::Bar>().get_keys_open(), "lit while it is open");
    assert!(!ui.global::<crate::Bar>().get_keys_cursor(), "the cursor leaves the bar for the keyboard");
    // What the screen offers, from its own models: the keys and the header buttons.
    let (keys_n, controls_n) = {
        let s = ui.global::<PianoState>();
        (s.get_keys().iter().count(), s.get_controls().iter().count())
    };
    assert!(keys_n > 0 && controls_n > 0, "the keyboard declares keys and controls");
    let declared = keys_n + controls_n;
    // A note as the engine reads it: (on, key, velocity), velocity only on a note on; the built-in keys add no input.
    let notes = |f: &mut Fixture| -> Vec<serde_json::Value> {
        let mut out = vec![];
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(12)) {
            if r["method"] == "notes.send" {
                out.push(r["params"].clone());
            } else {
                f.reply(&r, json!({"result": {}}));
            }
        }
        out
    };
    // The cursor first lands on a key of its own (middle C); sweep back to the first key, pressing each.
    nav(&mut f, "move:1", 1);
    settle(&mut f);
    let mut stop = Vec::new(); // the stops pressed: keys 0..keys_n, then the controls
    let expected = range_low(&ui);
    let mut previous: Option<i64> = None;
    let start = cursor_key(&ui).expect("the first move puts the cursor on a key");
    for k in (0..start).rev() {
        nav(&mut f, "move:1", -1);
        assert_eq!(cursor_key(&ui), Some(k), "the dial reached key {k}");
        nav(&mut f, "confirm", 1);
        let note = notes(&mut f);
        let n = note.last().expect("a key press notes with the key's input");
        assert_eq!(n["on"], json!(true), "key {k}: the press plays a note");
        assert_eq!(n["key"].as_i64(), Some(expected + k as i64), "key {k}: the note is the range's");
        assert_eq!(n["velocity"].as_f64(), Some(0.8), "key {k}: the built-in key, not Fixed, plays at 0.8");
        assert!(n["input"].is_null(), "key {k}: the built-in keys send no input");
        if let Some(p) = previous {
            assert_eq!(note[0]["on"], json!(false), "key {k}: the press lets the previous note {p} go");
            assert_eq!(note[0]["key"].as_i64(), Some(p), "key {k}: the released note is the previous one");
        }
        assert!(keys(&ui)[k].held, "key {k}: the key is shown held");
        previous = Some(expected + k as i64);
        stop.push(("key", k));
    }
    // Forward through every key from the first, pressing each.
    for k in 1..keys_n {
        nav(&mut f, "move:1", 1);
        assert_eq!(cursor_key(&ui), Some(k), "the dial reached key {k}");
        nav(&mut f, "confirm", 1);
        let note = notes(&mut f);
        let n = note.last().expect("a key press notes with the key's input");
        assert_eq!(n["on"], json!(true), "key {k}: the press plays a note");
        assert_eq!(n["key"].as_i64(), Some(expected + k as i64), "key {k}: the note is the range's");
        assert_eq!(n["velocity"].as_f64(), Some(0.8), "key {k}: the built-in key plays at 0.8");
        assert!(n["input"].is_null(), "key {k}: the built-in keys send no input");
        assert_eq!(note[0]["on"], json!(false), "key {k}: the press lets the previous note go");
        assert_eq!(note[0]["key"].as_i64(), Some(expected + (k - 1) as i64), "key {k}: the released note is the previous one");
        assert!(keys(&ui)[k].held, "key {k}: the key is shown held");
        stop.push(("key", k));
    }
    // The octave knob (the left knob, pane 0): a move shifts the range; the cursor stays on the keys.
    nav(&mut f, "move:0", 1);
    assert_eq!(range_low(&ui), expected + 12, "the octave knob moves an octave up");
    nav(&mut f, "move:0", -1);
    assert_eq!(range_low(&ui), expected, "the octave knob moves back down");
    // On to the header buttons and pressing each: Octave down, Octave up, Fixed, Sustain, Close.
    for c in 0..controls_n {
        nav(&mut f, "move:1", 1);
        assert_eq!(cursor_control(&ui), Some(c), "the dial reached the {c}. control");
        let (label, was_on) = {
            let s = ui.global::<PianoState>();
            let ctl = s.get_controls().iter().nth(c).expect("the control is declared");
            (ctl.label.to_string(), ctl.on)
        };
        nav(&mut f, "confirm", 1);
        let _ = notes(&mut f);
        match label.as_str() {
            "−" => assert_eq!(range_low(&ui), expected - 12, "Octave down lowers the range"),
            "+" => assert_eq!(range_low(&ui), expected, "Octave up restores it"),
            "Fixed" | "Sustain" => {
                let on = ui.global::<PianoState>().get_controls().iter().nth(c).unwrap().on;
                assert!(on && !was_on, "{label}: the control turns on");
            }
            _ => {
                assert!(!ui.global::<PianoState>().get_open(), "Close ends the keyboard");
                assert_eq!(ui.get_screen(), 3, "Close is back on Play");
            }
        }
        stop.push(("control", c));
        if label == "Close" {
            break;
        }
    }
    // Every stop the screen declared was reached: the keys then the controls, nothing hard-coded.
    let distinct: std::collections::HashSet<_> = stop.iter().collect();
    assert_eq!(distinct.len(), declared, "the walk reached {stop:?}: the screen declares {declared} stops");
}

#[test]
fn piano_draws_in_every_theme() {
    let mut s = Screen::new();
    let mut p = open(&s, "Roland");
    p.touch(5, true, 0.5);
    p.act(Action::Move { pane: Some(1), by: 1 });
    let loaded = all_themes();
    for t in &loaded {
        theme::apply(&s.ui, t);
        assert!(s.frame().is_some(), "{}: drawn", t.id);
        png(&s, &format!("piano-{}", t.id));
        shot(&s, &format!("piano-{}", t.id));
    }
    at_fantom_scale(&mut s, "piano", || ());
}

// #992: the top bar's keys icon shows where the profile offers the keyboard: a computer and keyless touch hardware (the
// Kick), not a device with keys of its own (the FANTOM-0).
#[test]
fn the_keys_icon_shows_by_the_profile() {
    for (profile, shown) in [(None, true), (Some("kick"), true), (Some("fantom-07"), false)] {
        let mut f = Fixture::on(&format!("keys-icon-{}", profile.unwrap_or("desktop")), profile);
        f.engine.answer(); // session.hello
        f.pump();
        assert_eq!(f.screen.ui.global::<crate::Bar>().get_keys_button(), shown, "{profile:?}");
    }
}

// #992: on one screen (keyless touch hardware) the keys icon toggles a drawer of two and a half octaves along the foot,
// the screen above it in view; closing it lets every note go, the held and the sustained.
#[test]
fn the_keys_icon_toggles_a_drawer_on_one_screen_and_closing_it_lets_every_note_go() {
    let graph = super::part::part_graph();
    let mut f = Fixture::on("keys-drawer", Some("kick"));
    f.engine.answer(); // session.hello
    f.pump();
    let ui = f.screen.ui.clone_strong();
    let mut notes = vec![];
    let mut settle = |f: &mut Fixture| {
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(12)) {
            let result = match r["method"].as_str().unwrap_or_default() {
                "graph.get" => graph.clone(),
                "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
                "session.status" => json!({"midiInputs": [], "midiOutputs": [], "failures": []}),
                "notes.send" => {
                    notes.push((r["params"]["on"].as_bool().unwrap(), r["params"]["key"].as_u64().unwrap()));
                    json!({})
                }
                _ => json!({}),
            };
            f.reply(&r, json!({"result": result}));
        }
        notes.clone()
    };
    shell::goto(shell::Screen::Play);
    settle(&mut f);
    let bar = ui.global::<crate::Bar>();
    bar.invoke_keys_tapped();
    settle(&mut f);
    let state = ui.global::<PianoState>();
    assert!(state.get_open() && bar.get_keys_open());
    assert_eq!((state.get_keys().iter().count(), state.get_range().to_string()), (30, "C3–F5".to_string()));
    assert_eq!(ui.get_piano_y() + ui.get_piano_h(), ui.get_content_bottom(), "along the foot");
    assert!(ui.get_piano_h() < (ui.get_content_bottom() - ui.get_content_top()) / 2.0, "the screen above it in view");
    assert_eq!(ui.get_screen(), 3, "Play stays");
    state.invoke_key_down(12, 0.5); // middle C
    state.invoke_control(3); // Sustain
    state.invoke_key_down(16, 0.5);
    state.invoke_key_up(16);
    assert_eq!(settle(&mut f), vec![(true, 60), (true, 64)]);
    f.screen.frame();
    png(&f.screen, "992-tablet");
    bar.invoke_keys_tapped();
    assert_eq!(settle(&mut f)[2..], [(false, 60), (false, 64)], "closing lets the held and the sustained go");
    assert!(!state.get_open() && !bar.get_keys_open());
}

// #992: the Settings' Start page switch "On-screen keyboard" (on-screen-keyboard.txt), the profile's choice by default. Off,
// the top bar's keys icon goes at once and an open keyboard closes, its held notes let go; on, the icon is back; and a
// shell started with it kept off has no icon.
#[test]
fn the_on_screen_keyboard_switch_hides_the_icon_closes_the_keyboard_and_is_kept() {
    use crate::settings_app::Id;
    let mut s = super::settings_shell::Shelf::on("keys-switch", Some("kick"), super::settings_fake::Settings::new());
    let ui = s.ui();
    let (bar, state) = (ui.global::<crate::Bar>(), ui.global::<PianoState>());
    assert!(bar.get_keys_button(), "the Kick's profile offers it");
    shell::goto(shell::Screen::Settings);
    s.serve();
    let start = shell::settings_pages().iter().position(|p| *p == Id::Start).unwrap();
    ui.global::<crate::SettingsState>().invoke_show_page(start as i32);
    s.serve();
    assert_eq!(super::library::value_of(&ui, "On-screen keyboard"), "On", "the profile's choice");
    bar.invoke_keys_tapped();
    s.serve();
    assert!(state.get_open() && bar.get_keys_open());
    state.invoke_key_down(12, 0.5); // middle C, held
    s.serve();
    s.e.calls.clear();
    ui.global::<crate::PartState>().invoke_tapped(2);
    s.serve();
    assert_eq!(super::library::value_of(&ui, "On-screen keyboard"), "Off");
    assert!(!bar.get_keys_button() && !bar.get_keys_open() && !state.get_open(), "the icon gone, the keyboard closed");
    assert_eq!(s.e.called("notes.send").iter().map(|n| (n["on"].as_bool(), n["key"].as_u64())).collect::<Vec<_>>(), [(Some(false), Some(60))], "its held note let go");
    assert_eq!(std::fs::read_to_string(s.config.join("on-screen-keyboard.txt")).unwrap(), "off\n");
    // The page shown again reads what is kept.
    ui.global::<crate::SettingsState>().invoke_show_page(0);
    s.serve();
    ui.global::<crate::SettingsState>().invoke_show_page(start as i32);
    s.serve();
    assert_eq!(super::library::value_of(&ui, "On-screen keyboard"), "Off", "kept");
    ui.global::<crate::PartState>().invoke_tapped(2);
    s.serve();
    assert!(bar.get_keys_button(), "on again, the icon is back");
    assert_eq!(std::fs::read_to_string(s.config.join("on-screen-keyboard.txt")).unwrap(), "on\n");
    drop(s);
    // A shell started with it kept off (the tests' shared config, held as the popup's test holds it) has no icon.
    let guard = super::ROUTING_FILE.lock().unwrap_or_else(|e| e.into_inner());
    let config = crate::settings::config_dir().unwrap();
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("on-screen-keyboard.txt"), "off\n").unwrap();
    let mut f = Fixture::on_held("keys-switch-start", Some("kick"));
    let _ = std::fs::remove_file(config.join("on-screen-keyboard.txt"));
    drop(guard);
    f.engine.answer(); // session.hello
    f.pump();
    assert!(!f.screen.ui.global::<crate::Bar>().get_keys_button(), "kept off across a start");
}
