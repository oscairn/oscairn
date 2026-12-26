// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tempo (issue #471) in the shell: the popup from the panel's TEMPO button and the bar, tapped, turned, typed and
//! glided; the scene's own tempo in its setup; a control driving it; and SHIFT with WRITE, which loads the Performance
//! fresh (#333). Settings' "Keep the tempo" is in settings.rs.

use super::bar::{play_on_the_shell, request_in};
use super::*;
use crate::{KeyboardState, NoticeState, TempoState};
use serde_json::Value;
use std::sync::{Mutex, MutexGuard};

/// The popup keeps how it changes the tempo in the configuration folder, which every test of the process shares.
static CHANGE: Mutex<()> = Mutex::new(());

fn kept() -> std::path::PathBuf {
    crate::settings::config_dir().unwrap().join("tempo-change.txt")
}

/// Play with nothing kept from another test.
fn play(name: &str) -> (Fixture, MutexGuard<'static, ()>) {
    let held = CHANGE.lock().unwrap_or_else(|e| e.into_inner());
    let f = play_on_the_shell(name, json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    let _ = std::fs::remove_file(kept());
    shell::set_text_on_screen(false);
    (f, held)
}

fn next(f: &mut Fixture, want: &str) -> Value {
    let r = request_in(f, want, &json!({"undo": "", "redo": ""}), &play_graph());
    assert_eq!(r["method"], want);
    r
}

/// The next transport.set's params, answered.
fn set(f: &mut Fixture) -> Value {
    let r = next(f, "transport.set");
    f.reply(&r, json!({"result": {"accepted": true}}));
    r["params"].clone()
}

/// What is asked of `method` until the shell is quiet, everything answered.
fn asked(f: &mut Fixture, method: &str) -> Vec<Value> {
    let mut out = vec![];
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(80)) {
        if r["method"] == method {
            out.push(r["params"].clone());
        }
        let result = match r["method"].as_str().unwrap() {
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "graph.get" => play_graph(),
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
    out
}

fn transport(f: &mut Fixture, tempo: f64, source: &str) {
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "transport", "params": {"playing": true, "tempo": tempo, "beat": 1.0, "clockSource": source, "clockOutputs": []}})));
    f.pump();
}

fn state(f: &Fixture) -> TempoState<'_> {
    f.screen.ui.global::<TempoState>()
}

fn shown(f: &Fixture) -> (String, String) {
    (state(f).get_bpm().to_string(), state(f).get_note().to_string())
}

fn turn(pane: Option<u8>, by: i32) {
    shell::act(Action::Move { pane, by });
}

/// The popup opened from the bar over a transport at 120.
fn opened(name: &str) -> (Fixture, MutexGuard<'static, ()>) {
    let (mut f, held) = play(name);
    f.screen.ui.global::<Bar>().invoke_tempo_tapped();
    let r = next(&mut f, "transport.get");
    f.reply(&r, json!({"result": {"playing": true, "tempo": 120.0, "beat": 0, "clockSource": "internal", "clockOutputs": []}}));
    asked(&mut f, "");
    assert!(state(&f).get_open());
    assert_eq!(shown(&f), ("120.0".into(), String::new()));
    (f, held)
}

// TEMPO opens the popup and is its first tap; the next presses tap the tempo, timed by the engine's clock and not by when
// the shell heard of them, over the beats they span; one request is out at a time and the newest follows it.
#[test]
fn the_panels_button_opens_the_popup_and_taps_the_tempo() {
    let (mut f, _held) = play("tempo-tap");
    f.navigation(json!({"tempo": 3, "tempoAt": 900.0})); // what came before the shell did is no press
    assert!(!state(&f).get_open());
    f.navigation(json!({"tempo": 4, "tempoAt": 5000.0}));
    assert!(state(&f).get_open());
    assert!(asked(&mut f, "transport.set").is_empty(), "one tap is no tempo yet");
    f.navigation(json!({"tempo": 5, "tempoAt": 5500.0}));
    let first = next(&mut f, "transport.set");
    assert_eq!(first["params"], json!({"tempo": 120.0}));
    assert_eq!(shown(&f).0, "120.0");
    // Two presses in one read: three beats over 1.6 seconds.
    f.navigation(json!({"tempo": 7, "tempoAt": 6600.0}));
    assert!(asked(&mut f, "transport.set").is_empty(), "the one before is not answered yet");
    assert_eq!(shown(&f).0, "112.5");
    f.reply(&first, json!({"result": {"accepted": true}}));
    assert_eq!(set(&mut f), json!({"tempo": 112.5}));
    // After a pause it starts anew.
    f.navigation(json!({"tempo": 8, "tempoAt": 9000.0}));
    assert!(asked(&mut f, "transport.set").is_empty());
    f.navigation(json!({"tempo": 9, "tempoAt": 10000.0}));
    assert_eq!(set(&mut f), json!({"tempo": 60.0}));
    shell::act(Action::Cancel(None));
    assert!(!state(&f).get_open());
    assert_eq!(f.screen.ui.get_screen(), 3, "EXIT closes the popup, not the screen");
}

// Only the last eight beats count, so a drummer who settles is followed.
#[test]
fn a_tapped_tempo_follows_the_latest_beats() {
    let (mut f, _held) = opened("tempo-latest");
    f.navigation(json!({"tempo": 0, "tempoAt": 0.0}));
    let mut at = 1000.0;
    for i in 1..=4 {
        at += 1000.0;
        f.navigation(json!({"tempo": i, "tempoAt": at}));
    }
    for i in 5..=12 {
        at += 500.0;
        f.navigation(json!({"tempo": i, "tempoAt": at}));
    }
    assert_eq!(shown(&f).0, "120.0", "the slow beats before the last eight are gone");
}

// The panel's clock and a finger's are two: a tap on each is no beat between them.
#[test]
fn a_finger_and_the_panel_do_not_tap_one_beat() {
    let ui = Screen::new().ui;
    let mut p = crate::tempo::Popup::open(&ui, crate::tempo::Change::default());
    p.tap(1, 1000., true);
    p.tap(1, 1500., false);
    assert!(p.out.is_empty(), "{:?}", p.out);
    p.tap(1, 2000., false);
    assert_eq!(p.out, [json!({"tempo": 120.0})]);
}

// A question is answered first: TEMPO opens nothing over it.
#[test]
fn a_question_keeps_the_popup_away_and_a_menu_gives_way() {
    let (mut f, _held) = play("tempo-question");
    f.navigation(json!({"tempo": 0, "tempoAt": 0.0}));
    shell::ask("Delete?", "", &["Delete", "Cancel"]);
    f.navigation(json!({"tempo": 1, "tempoAt": 100.0}));
    assert!(!state(&f).get_open() && f.screen.ui.global::<NoticeState>().get_open());
    shell::act(Action::Cancel(None));
    f.screen.ui.global::<Bar>().invoke_more_tapped();
    assert!(f.screen.ui.global::<crate::MenuState>().get_open());
    f.navigation(json!({"tempo": 2, "tempoAt": 200.0}));
    assert!(state(&f).get_open() && !f.screen.ui.global::<crate::MenuState>().get_open());
}

// Without touch: it opens with the tempo being changed by the dial; the first knob turns it by a BPM and the last by a
// tenth wherever the cursor is; ENTER ends the change, the dial and the cursor keys walk the stops, Left and Right change.
#[test]
fn the_dial_the_knobs_and_the_keys_do_everything() {
    let (mut f, _held) = opened("tempo-dial");
    turn(None, 3);
    assert_eq!(set(&mut f), json!({"tempo": 123.0}));
    turn(Some(0), -1);
    assert_eq!(set(&mut f), json!({"tempo": 122.0}));
    turn(Some(1), 5);
    assert_eq!(set(&mut f), json!({"tempo": 122.5}));
    shell::act(Action::Confirm(None));
    assert!(!state(&f).get_editing());
    turn(None, 1);
    assert_eq!(state(&f).get_cursor(), 1, "the dial walks the stops now");
    assert!(asked(&mut f, "transport.set").is_empty());
    shell::act(Action::Arrow { dx: 1, dy: 0 });
    assert_eq!(state(&f).get_cursor(), 2, "Tap and Type are beside each other");
    shell::act(Action::Arrow { dx: 0, dy: -1 });
    shell::act(Action::Arrow { dx: 0, dy: -1 });
    shell::act(Action::Arrow { dx: 0, dy: -1 });
    assert_eq!(state(&f).get_cursor(), 0, "held at the first");
    shell::act(Action::Arrow { dx: -1, dy: 0 });
    assert_eq!(set(&mut f), json!({"tempo": 121.5}));
    // The ends of what the engine takes hold.
    turn(Some(0), -1000);
    assert_eq!(set(&mut f), json!({"tempo": 1.0}));
    turn(Some(0), 5000);
    assert_eq!(set(&mut f), json!({"tempo": 1000.0}));
    // ENTER on Tap taps: two of them make a tempo.
    turn(None, 1);
    shell::act(Action::Confirm(None));
    std::thread::sleep(std::time::Duration::from_millis(100));
    shell::act(Action::Confirm(None));
    let tapped = set(&mut f)["tempo"].as_f64().unwrap();
    assert!((100.0..=600.0).contains(&tapped), "a tenth of a second or a little more apart: {tapped}");
}

// Type opens the shared keyboard on its numbers over the popup; the number is held in range, and text that is none is said.
#[test]
fn a_tempo_is_typed_on_the_shared_keyboard() {
    let (mut f, _held) = opened("tempo-type");
    let ui = f.screen.ui.clone_strong();
    shell::set_text_on_screen(true);
    state(&f).invoke_pressed(2);
    let keys = ui.global::<KeyboardState>();
    assert!(keys.get_open() && state(&f).get_open());
    assert_eq!(keys.get_title(), "Tempo in BPM");
    assert_eq!(keys.get_keys().row_data(5).unwrap().label, "1", "the numbers first");
    shell::act(Action::Cancel(None));
    assert!(state(&f).get_open() && !keys.get_open(), "EXIT goes back to the popup");
    assert!(asked(&mut f, "transport.set").is_empty());
    shell::set_text_on_screen(false);
    for (typed, want) in [("97,5", Some(97.5)), ("4000", Some(1000.0)), ("fast", None)] {
        state(&f).invoke_pressed(2);
        for _ in 0..8 {
            shell::key(slint::SharedString::from(slint::platform::Key::Backspace).as_str());
        }
        typed.chars().for_each(|c| {
            shell::key(&c.to_string());
        });
        shell::key("\n");
        assert!(!keys.get_open(), "{typed}");
        match want {
            Some(bpm) => assert_eq!(set(&mut f), json!({"tempo": bpm}), "{typed}"),
            None => {
                assert!(asked(&mut f, "transport.set").is_empty());
                assert_eq!(shown(&f).1, "That is not a tempo");
            }
        }
    }
}

// A change over beats or seconds is a ramp of the engine's; the popup shows where it goes and where it is until it is
// there. How it is changed is kept for the next time.
#[test]
fn a_change_glides_over_beats_or_seconds_and_is_remembered() {
    let (mut f, _held) = opened("tempo-glide");
    assert_eq!((state(&f).get_length().to_string(), state(&f).get_curves()), ("At once".into(), false));
    state(&f).invoke_step(4, 1);
    assert_eq!(state(&f).get_curve(), "Even", "no curve for a change at once");
    for _ in 0..9 {
        state(&f).invoke_step(3, 1);
    }
    state(&f).invoke_step(4, 1);
    state(&f).invoke_step(4, 1);
    assert_eq!((state(&f).get_length().to_string(), state(&f).get_curve().to_string()), ("1 bar".into(), "Ease in and out".into()));
    turn(Some(0), 20);
    assert_eq!(set(&mut f), json!({"tempo": 140.0, "ramp": {"beats": 4.0, "curve": "s-curve"}}));
    transport(&mut f, 126.4, "internal");
    assert_eq!(shown(&f), ("140.0".into(), "Now 126.4".into()));
    transport(&mut f, 140.0, "internal");
    assert_eq!(shown(&f), ("140.0".into(), String::new()), "there");
    transport(&mut f, 90.0, "internal");
    assert_eq!(shown(&f).0, "90.0", "another client's tempo shows");
    // Closed and opened again: as it was left.
    shell::act(Action::Cancel(None));
    f.screen.ui.global::<Bar>().invoke_tempo_tapped();
    assert_eq!((state(&f).get_length().to_string(), state(&f).get_curve().to_string()), ("1 bar".into(), "Ease in and out".into()));
    asked(&mut f, "");
    transport(&mut f, 90.5, "internal");
    for _ in 0..6 {
        state(&f).invoke_step(3, -1);
    }
    turn(Some(0), 1);
    assert_eq!(set(&mut f), json!({"tempo": 91.5, "ramp": {"seconds": 4.0, "curve": "s-curve"}}));
    let _ = std::fs::remove_file(kept());
}

// A MIDI clock leads: it says so. A tempo the engine refuses is said, and the engine's own shows again.
#[test]
fn a_midi_clock_and_a_refusal_are_said() {
    let (mut f, _held) = opened("tempo-midi");
    transport(&mut f, 98.0, "midi");
    assert_eq!(shown(&f), ("98.0".into(), "Following MIDI clock".into()));
    turn(None, 1);
    let r = next(&mut f, "transport.set");
    assert_eq!(shown(&f).0, "99.0");
    f.reply(&r, json!({"error": {"code": -32602, "message": "Tempo must be between 1 and 1000 BPM"}}));
    let (bpm, note) = shown(&f);
    assert_eq!(bpm, "98.0");
    assert!(note.contains("between 1 and 1000"), "{note}");
}

// The bar's tempo opens it, by a tap on the figure and as the bar cursor's stop before quick settings.
#[test]
fn the_bars_tempo_opens_it_by_touch_and_by_the_cursor() {
    let (mut f, _held) = play("tempo-bar");
    let ui = f.screen.ui.clone_strong();
    f.screen.resize(1280, 720);
    let bar = ui.global::<Bar>();
    // The stop before quick settings, the last, or `back` stops before that: on the tempo, or on which action (More: none of them).
    let stop = |ui: &Shell, back: i32| {
        shell::act(Action::Move { pane: Some(2), by: 1 });
        shell::act(Action::End(1));
        shell::act(Action::Move { pane: None, by: -back - 1 });
        let bar = ui.global::<Bar>();
        let on = (bar.get_tempo_cursor(), bar.get_more_cursor(), bar.get_actions().iter().position(|a| a.cursor));
        shell::act(Action::Move { pane: None, by: back + 2 }); // past the last leaves the bar
        on
    };
    let last = stop(&ui, 0);
    assert!(!last.0 && (last.1 || last.2.is_some()), "no tempo is known: that stop is an action's");
    transport(&mut f, 120.0, "internal");
    assert_eq!(stop(&ui, 0), (true, false, None), "the tempo's");
    assert_eq!(stop(&ui, 1), last, "the actions keep theirs");
    assert!(!bar.get_tempo_cursor());
    shell::act(Action::Move { pane: Some(2), by: 1 });
    shell::act(Action::End(1));
    shell::act(Action::Move { pane: None, by: -1 });
    shell::act(Action::Confirm(None));
    assert!(state(&f).get_open() && !bar.get_tempo_cursor());
    shell::act(Action::Cancel(None));
    f.screen.frame();
    let at = (ui.get_tempo_x() + ui.get_tempo_w() / 2., 24.);
    super::owner::finger_on(&ui, at, at, 1);
    assert!(state(&f).get_open());
}

// While a window is over Play, whose knobs play the row shown, the engine is told that lists are, so the first knob moves in
// the window and plays nothing; closed, the knobs play again.
#[test]
fn a_window_over_play_takes_the_knobs_from_the_sound() {
    let (mut f, _held) = play("tempo-view");
    let before = asked(&mut f, "controllers.view");
    assert!(before.is_empty(), "{before:?}");
    let ui = f.screen.ui.clone_strong();
    for open in [|ui: &Shell| ui.global::<Bar>().invoke_tempo_tapped(), |ui: &Shell| ui.global::<Bar>().invoke_more_tapped()] {
        open(&ui);
        assert_eq!(asked(&mut f, "controllers.view"), [json!({"lists": true})]);
        // The engine's first word on the connection (#861) agrees with the window open: nothing is told again.
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"part": 0, "lists": true, "navigation": {}}})));
        f.pump();
        assert_eq!(asked(&mut f, "controllers.view"), Vec::<Value>::new());
        shell::act(Action::Cancel(None));
        assert_eq!(asked(&mut f, "controllers.view"), [json!({"lists": false})]);
    }
}

// The scene's setup says whether the scene sets the tempo, to what and how: turned on it starts with the tempo playing and
// the popup's own way of changing it; off it leaves the tempo alone.
#[test]
fn a_scenes_tempo_is_set_in_its_setup() {
    let (mut f, _held) = play("tempo-scene");
    std::fs::create_dir_all(kept().parent().unwrap()).unwrap();
    std::fs::write(kept(), "2 exponential\n").unwrap();
    let ui = f.screen.ui.clone_strong();
    f.screen.resize(1280, 1200); // every row in view
    f.screen.frame();
    transport(&mut f, 96.5, "internal");
    ui.global::<Bar>().invoke_action(3); // Scene
    asked(&mut f, "");
    let rows = |ui: &Shell| ui.global::<crate::PartState>().get_rows().iter().skip(12).map(|r| (r.label.to_string(), r.value.to_string())).collect::<Vec<_>>();
    let row = |label: &str, value: &str| (label.to_string(), value.to_string());
    assert_eq!(rows(&ui), [row("Sets the tempo", "Off")]);
    let part = ui.global::<crate::PartState>();
    let edit = |f: &mut Fixture| {
        let r = next(f, "scenes.tempo");
        r["params"].clone()
    };
    part.invoke_tapped(12);
    assert_eq!(edit(&mut f), json!({"scene": 2, "tempo": 96.5, "seconds": 2.0, "curve": "exponential"}));
    assert_eq!(rows(&ui), [row("Sets the tempo", "On"), row("Tempo", "96.5 BPM"), row("Tempo changes over", "2 s"), row("Tempo curve", "Exponential")]);
    // The dial on each: a press starts the change.
    part.invoke_tapped(13);
    turn(None, 4);
    assert_eq!(edit(&mut f), json!({"scene": 2, "tempo": 100.5, "seconds": 2.0, "curve": "exponential"}));
    shell::act(Action::Confirm(None));
    part.invoke_step(14, -1);
    part.invoke_step(14, -1);
    assert_eq!(edit(&mut f)["seconds"], 1.0);
    assert_eq!(edit(&mut f), json!({"scene": 2, "tempo": 100.5}), "at once has no curve");
    part.invoke_step(15, 1);
    part.invoke_tapped(15);
    assert!(part.get_message().contains("changes over time"), "said: {:?}", part.get_message());
    part.invoke_step(14, 1);
    part.invoke_step(15, 1);
    assert_eq!(edit(&mut f)["curve"], "exponential", "the curve is kept, and does not step while the change is at once");
    assert_eq!(edit(&mut f)["curve"], "s-curve");
    part.invoke_tapped(12);
    assert_eq!(edit(&mut f), json!({"scene": 2}), "off: the scene leaves the tempo alone");
    assert_eq!(rows(&ui).len(), 1);
    let _ = std::fs::remove_file(kept());
}

// A scene's tempo reads from graph.get, a length in beats as a negative number.
#[test]
fn a_scenes_tempo_is_read_from_the_graph() {
    let (mut f, _held) = play("tempo-scene-read");
    f.screen.resize(1280, 1200); // every row in view
    f.screen.frame();
    f.screen.ui.global::<Bar>().invoke_action(3); // Scene
    let mut graph = play_graph();
    for s in graph["scenes"].as_array_mut().unwrap() {
        s["tempo"] = json!(140.25);
        s["tempoLength"] = json!(-8.0);
        s["tempoCurve"] = json!("s-curve");
    }
    let r = request_in(&mut f, "graph.get", &json!({}), &graph);
    f.reply(&r, json!({"result": graph}));
    let rows: Vec<String> = f.screen.ui.global::<crate::PartState>().get_rows().iter().skip(13).map(|r| r.value.to_string()).collect();
    assert_eq!(rows, ["140.25 BPM", "2 bars", "Ease in and out"]);
}

// The controls' "Now" of a tempo target starts from the transport's tempo as the shell hears it.
#[test]
fn the_controls_hear_the_transports_tempo() {
    let (mut f, _held) = play("tempo-controls");
    transport(&mut f, 97.25, "internal");
    shell::with_app(0, |a| assert_eq!(a.on_controls(|c| c.tempo), Some(97.25)));
}

// SHIFT with WRITE loads the Performance fresh (#333): at once when nothing is unsaved, and after a question when something is.
#[test]
fn shift_with_write_reloads_fresh_and_asks_about_unsaved_edits() {
    let (mut f, _held) = play("reload-panel");
    let ui = f.screen.ui.clone_strong();
    f.navigation(json!({"reload": 2}));
    assert!(asked(&mut f, "performance.info").is_empty(), "what came before the shell did is no press");
    f.navigation(json!({"reload": 3}));
    let r = next_info(&mut f);
    f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}}));
    assert_eq!(ui.global::<NoticeState>().get_title(), "Reload fresh?");
    f.navigation(json!({"reload": 4}));
    assert!(asked(&mut f, "performance.info").is_empty(), "the question is open already");
    ui.global::<NoticeState>().invoke_tapped(1); // Cancel
    assert!(asked(&mut f, "performance.reload").is_empty());
    f.navigation(json!({"reload": 5}));
    let r = next_info(&mut f);
    f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": false}}));
    assert_eq!(next(&mut f, "performance.reload")["params"], json!({}));
}

fn next_info(f: &mut Fixture) -> Value {
    loop {
        let r = f.engine.request();
        if r["method"] == "performance.info" {
            return r;
        }
        f.reply(&r, json!({"result": {}}));
    }
}
