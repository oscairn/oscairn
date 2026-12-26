// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the top bar has at its right end (#68): the MIDI mark, the clock, quick settings by the dial alone and by touch, the
//! touch lock, and the banner's way to the Parts list; and that every app is as it was when it is come back to.

use super::setlist_manage::choose;
use super::*;
use crate::shell::Screen as S;
use crate::{Bar, KeyboardState, LibraryState, MenuState, TempoState};
use serde_json::Value;
use slint::platform::{PointerEventButton, WindowEvent};
use std::time::Duration;

fn on(name: &str, profile: Option<&str>) -> Fixture {
    let mut f = Fixture::on(name, profile);
    f.engine.answer(); // session.hello
    f.pump();
    settle(&mut f);
    f.screen.frame();
    f
}

/// Answers everything asked; the methods and what they carried.
fn settle(f: &mut Fixture) -> Vec<(String, Value)> {
    let mut asked = vec![];
    f.drain();
    while let Some(r) = f.engine.try_request(Duration::from_millis(60)) {
        let method = r["method"].as_str().unwrap_or_default().to_string();
        let result = match method.as_str() {
            "transport.get" => json!({"tempo": 96.5, "playing": true, "clockSource": "internal"}),
            "graph.get" => json!({"scene": 0, "scenes": [], "parts": [], "master": {"level": 1.0, "pan": 0.25}}),
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
        asked.push((method, r["params"].clone()));
        f.drain();
    }
    asked
}

fn status(f: &mut Fixture, more: Value) {
    let mut params = json!({"cpuLoad": 0.1, "audioDevice": "null", "failures": [], "heldNotes": []});
    params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": params})));
    f.pump();
}

/// Quick settings opened with the bar's cursor alone: its last stop, and a press.
fn open(f: &mut Fixture) {
    let bar = f.screen.ui.global::<Bar>();
    shell::act(Action::Move { pane: Some(2), by: 1 });
    shell::act(Action::End(1));
    assert!(bar.get_quick_cursor(), "the last stop");
    shell::act(Action::Confirm(None));
    assert!(f.screen.ui.global::<MenuState>().get_open() && !bar.get_quick_cursor());
    f.screen.frame();
    f.screen.frame(); // the menu's height is known, so are its rows
}

fn rows(f: &Fixture) -> Vec<(String, bool)> {
    f.screen.ui.global::<MenuState>().get_rows().iter().map(|r| (r.label.to_string(), r.enabled)).collect()
}

/// The one request `choose` made of the engine besides what the bar reads again.
fn sent(f: &mut Fixture, label: &str) -> (String, Value) {
    choose(f, label);
    settle(f).into_iter().find(|(m, _)| ["notes.panic", "transport.set", "master.set"].contains(&m.as_str())).expect("something asked")
}

#[test]
fn quick_settings_does_each_thing_with_the_dial_alone() {
    let mut f = on("quick", Some("fantom-07"));
    shell::set_text_on_screen(false);
    status(&mut f, json!({}));
    settle(&mut f);
    for screen in [S::Home, S::Play, S::Library] {
        shell::goto(screen);
        settle(&mut f);
        open(&mut f);
        shell::act(Action::Cancel(None));
        assert_eq!(f.screen.ui.get_screen(), screen as i32, "closed over the screen it was opened on");
    }
    open(&mut f);
    assert_eq!(rows(&f).iter().map(|r| r.0.as_str()).take(5).collect::<Vec<_>>(), ["All notes off", "Stop", "Output level: 0.0 dB", "Tempo: 96.5 BPM", "Clock: Internal"]);
    f.screen.save("quick-settings");
    assert_eq!(sent(&mut f, "All notes off"), ("notes.panic".into(), json!({})));
    open(&mut f);
    assert_eq!(sent(&mut f, "Stop"), ("transport.set".into(), json!({"playing": false})));
    open(&mut f);
    choose(&mut f, "Output level: 0.0 dB");
    f.screen.frame();
    let (method, level) = sent(&mut f, "−6.0 dB");
    assert_eq!((method.as_str(), &level["pan"]), ("master.set", &json!(0.25)), "the pan stays");
    assert!((level["level"].as_f64().unwrap() - 0.501).abs() < 0.001, "{level}");
    open(&mut f);
    assert_eq!(rows(&f)[2].0, "Output level: −6.0 dB", "what was just set");
    choose(&mut f, "Tempo: 96.5 BPM");
    assert!(f.screen.ui.global::<TempoState>().get_open(), "the same popup as the bar's tempo");
    settle(&mut f);
    shell::act(Action::Cancel(None));
    open(&mut f);
    choose(&mut f, "Clock: Internal");
    f.screen.frame();
    assert_eq!(sent(&mut f, "MIDI"), ("transport.set".into(), json!({"clockSource": "midi"})));
    // Stopped, and following a MIDI clock: neither Stop nor a tempo of its own has anything to do.
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "transport", "params": {"playing": false, "tempo": 96.5, "clockSource": "midi"}})));
    f.pump();
    open(&mut f);
    assert_eq!((rows(&f)[1].clone(), rows(&f)[3].clone()), (("Stop".into(), false), ("Tempo: 96.5 BPM".into(), false)));
    choose(&mut f, "Theme");
    assert_eq!((f.screen.ui.get_screen(), title(&f.screen.ui)), (S::Settings as i32, "Settings › Appearance".into()));
}

// Locked, a touch reaches no screen and no action of the bar; Back, the dial and quick settings do.
#[test]
fn the_touch_lock_leaves_back_and_quick_settings() {
    let mut f = on("quick-lock", Some("fantom-07"));
    let ui = f.screen.ui.clone_strong();
    let bar = ui.global::<Bar>();
    let tile = |f: &mut Fixture| {
        // The first tile's middle, as a finger touches it.
        let at = slint::LogicalPosition::new(100., 120.);
        for event in [WindowEvent::PointerPressed { position: at, button: PointerEventButton::Left }, WindowEvent::PointerReleased { position: at, button: PointerEventButton::Left }] {
            f.screen.ui.window().dispatch_event(event);
        }
        settle(f);
        f.screen.ui.get_screen()
    };
    open(&mut f);
    choose(&mut f, "Touch lock");
    f.screen.frame();
    assert!(bar.get_locked());
    assert_eq!(tile(&mut f), S::Home as i32, "a tile takes no touch");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    assert_eq!(ui.get_screen(), S::Play as i32, "the dial opens it");
    settle(&mut f);
    let actions = bar.get_actions().row_count() as i32;
    for i in 0..actions {
        bar.invoke_action(i);
    }
    bar.invoke_more_tapped();
    bar.invoke_pill_tapped();
    bar.invoke_apps_tapped();
    bar.invoke_home();
    assert_eq!((ui.get_screen(), ui.global::<MenuState>().get_open(), ui.global::<KeyboardState>().get_open()), (S::Play as i32, false, false));
    assert_eq!(bar.get_notice(), "Touch is locked: quick settings unlocks it");
    bar.invoke_back_tapped();
    assert_eq!(ui.get_screen(), S::Home as i32);
    bar.invoke_quick_tapped();
    f.screen.frame();
    choose(&mut f, "Touch lock");
    f.screen.frame();
    assert!(!bar.get_locked());
    assert_eq!(tile(&mut f), S::Play as i32, "and a touch opens it again");
}

#[test]
fn a_touch_on_the_meters_opens_quick_settings_and_on_the_tempo_its_popup() {
    let mut f = on("quick-touch", Some("fantom-07"));
    let ui = f.screen.ui.clone_strong();
    status(&mut f, json!({}));
    settle(&mut f);
    f.screen.frame();
    for (x, tempo) in [(ui.get_tempo_x() + ui.get_tempo_w() - 20., true), (ui.get_resources_x() + 20., false)] {
        let at = slint::LogicalPosition::new(x, 20.);
        for event in [WindowEvent::PointerPressed { position: at, button: PointerEventButton::Left }, WindowEvent::PointerReleased { position: at, button: PointerEventButton::Left }] {
            ui.window().dispatch_event(event);
        }
        assert_eq!((ui.global::<TempoState>().get_open(), ui.global::<MenuState>().get_open()), (tempo, !tempo), "at {x}");
        shell::act(Action::Cancel(None));
        f.screen.frame();
    }
}

#[test]
fn keys_held_on_an_input_light_the_midi_mark_and_move_nothing() {
    let mut f = on("quick-midi", Some("fantom-07"));
    let ui = f.screen.ui.clone_strong();
    status(&mut f, json!({}));
    settle(&mut f);
    let places = |ui: &Shell| (ui.get_tempo_x(), ui.get_tempo_w(), ui.get_resources_x());
    let was = places(&ui);
    status(&mut f, json!({"heldNotes": [{"source": 0, "keys": [60]}]}));
    assert!(!ui.global::<Bar>().get_midi(), "the screen's own keys are no MIDI");
    status(&mut f, json!({"heldNotes": [{"source": 3, "keys": [60]}]}));
    assert!(ui.global::<Bar>().get_midi());
    f.screen.frame();
    assert_eq!(places(&ui), was);
    status(&mut f, json!({}));
    assert!(!ui.global::<Bar>().get_midi());
}

// The time shows where the profile's clock is known and it costs no action its place, and never on a computer.
#[cfg(unix)] // Windows is a computer: no clock of ours (topbar.rs local_time)
#[test]
fn the_time_shows_where_it_is_known_and_there_is_room() {
    let file = std::env::temp_dir().join(format!("oscairn-ui-clock-{}.json", std::process::id()));
    std::fs::write(&file, r#"{"format": "oscairn.profile", "id": "clock", "clock": "rtc", "platform": {"runtime": "x"}}"#).unwrap();
    let mut f = on("quick-clock", file.to_str());
    let ui = f.screen.ui.clone_strong();
    f.screen.resize(1280, 720);
    f.screen.frame();
    assert_eq!((ui.global::<Bar>().get_clock().len(), ui.get_clock_shown()), (5, true), "{:?}", ui.global::<Bar>().get_clock());
    for (width, screen) in [(1280, S::Play), (1000, S::Play), (826, S::Setlist), (640, S::Play), (480, S::Home)] {
        shell::goto(screen);
        settle(&mut f);
        f.screen.resize(width, 480);
        f.screen.frame();
        let with = (ui.get_actions_mode(), ui.get_meters_mode());
        let time = ui.global::<Bar>().get_clock();
        ui.global::<Bar>().set_clock("".into());
        f.screen.frame();
        assert_eq!((ui.get_actions_mode(), ui.get_meters_mode()), with, "{width} wide: the time folded something");
        ui.global::<Bar>().set_clock(time);
        f.screen.frame();
    }
    assert!(!ui.get_clock_shown(), "480 wide: no room");
    let _ = std::fs::remove_file(&file);
    let f = on("quick-no-clock", None);
    assert_eq!(f.screen.ui.global::<Bar>().get_clock(), "");
}

// Library, Setlist, a song picked, Back, Home: each is as it was left (#68's "done when").
#[test]
fn every_app_is_as_it_was_when_it_is_come_back_to() {
    use super::setlist_bar::*;
    let mut f = on_setlist("quick-return", 1, "list", 3, 4);
    let ui = f.screen.ui.clone_strong();
    shell::goto(S::Library);
    ui.global::<LibraryState>().invoke_show_page(1);
    settle(&mut f);
    let library = (ui.global::<LibraryState>().get_page(), title(&ui));
    assert_eq!(library.0, 1);
    shell::act(Action::Cancel(None));
    assert_eq!(ui.get_screen(), S::Home as i32, "Back is Home");
    let home = title(&ui);
    shell::goto(S::Setlist);
    settle(&mut f);
    let bank = |f: &Fixture| (f.screen.ui.global::<SetlistState>().get_name().to_string(), slots(f).iter().map(|s| s.title.to_string()).collect::<Vec<_>>());
    let first = bank(&f);
    f.navigation(json!({"step": 0}));
    ui.global::<SetlistState>().invoke_tapped_stop(3); // Next: the second bank
    let left = bank(&f);
    assert_ne!(left.1, first.1, "another bank's songs show");
    ui.global::<SetlistState>().invoke_tapped_slot(1);
    assert!(settle(&mut f).iter().any(|(m, _)| m == "library.load"), "picked: it opens");
    shell::act(Action::Cancel(None));
    assert_eq!((ui.get_screen(), title(&ui)), (S::Home as i32, home));
    shell::goto(S::Library);
    settle(&mut f);
    assert_eq!((ui.global::<LibraryState>().get_page(), title(&ui)), library);
    shell::act(Action::Cancel(None));
    shell::goto(S::Setlist);
    settle(&mut f);
    assert_eq!(bank(&f), left);
}
