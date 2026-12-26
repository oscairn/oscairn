// SPDX-License-Identifier: AGPL-3.0-or-later
//! The app switcher on the shell (#274, switcher.rs): opened from the bar's icon by touch or the dial and by a panel button
//! mapped to `apps`, on every screen; the apps the engine reports, the last used first; and each thing done in it, without
//! touch: an app opened where it was left, locked, closed (a busy one asked about first), and Clear all.

use super::*;
use crate::shell::Screen as S;
use crate::{AppRow, NoticeState, SwitcherState};
use serde_json::Value;

/// Moves the cursor's row, or along the row's stops.
fn turn(by: i32) {
    shell::act(Action::Move { pane: None, by });
}

fn across(by: i32) {
    shell::act(Action::Move { pane: Some(1), by });
}

fn press() {
    shell::act(Action::Confirm(None));
}

fn on(name: &str, screen: S) -> Fixture {
    let mut f = Fixture::new(name);
    f.engine.answer(); // session.hello
    f.pump();
    shell::goto(screen);
    f
}

fn open(f: &Fixture) -> bool {
    f.screen.ui.global::<SwitcherState>().get_open()
}

fn rows(f: &Fixture) -> Vec<AppRow> {
    f.screen.ui.global::<SwitcherState>().get_rows().iter().collect()
}

/// The cursor's row and stop.
fn cursor(f: &Fixture) -> Option<(String, i32)> {
    rows(f).iter().find(|r| r.cursor >= 0).map(|r| (r.name.to_string(), r.cursor))
}

/// Answers everything asked, memory.state with `state`; what was asked of memory.* besides, in order.
fn serve(f: &mut Fixture, state: &Value) -> Vec<(String, Value)> {
    let mut asked = vec![];
    f.drain();
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(60)) {
        let method = r["method"].as_str().unwrap_or_default().to_string();
        let result = match method.as_str() {
            "memory.state" => state.clone(),
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "graph.get" => play_graph(),
            _ => json!({}),
        };
        if method.starts_with("memory.") && !["memory.state", "memory.shell"].contains(&method.as_str()) {
            asked.push((method, r["params"].clone()));
        }
        f.reply(&r, json!({"result": result}));
        f.drain();
    }
    asked
}

/// Four apps: the Library shown, a busy one, a locked one, one let go for memory; then the Performance app.
fn full() -> Value {
    json!({
        "running": [{"app": "com.example.looper", "reserve": 1, "reason": "recording", "locked": false}, {"app": "com.example.tuner", "reserve": 1, "reason": "", "locked": true}],
        "recent": [{"app": "oscairn.library", "letGo": false}, {"app": "com.example.looper", "letGo": false}, {"app": "com.example.tuner", "letGo": false}, {"app": "com.example.notes", "letGo": true}, {"app": "oscairn.performance", "letGo": false}],
    })
}

fn opened(name: &str, screen: S, state: &Value) -> Fixture {
    let mut f = on(name, screen);
    serve(&mut f, state);
    f.screen.ui.global::<Bar>().invoke_apps_tapped();
    serve(&mut f, state);
    assert!(open(&f));
    f.screen.frame();
    f
}

// The list: the engine's order, what each app is doing in words and marks, and Clear all last.
#[test]
fn the_switcher_lists_the_apps_the_engine_reports() {
    let mut f = opened("switch-list", S::Library, &full());
    let got: Vec<_> = rows(&f).iter().map(|r| (r.name.to_string(), r.line.to_string(), r.chip.to_string(), r.locked, r.dimmed, r.lock, r.can_close)).collect();
    let row = |name: &str, line: &str, chip: &str, locked, dimmed, lock, close| (name.to_string(), line.to_string(), chip.to_string(), locked, dimmed, lock, close);
    assert_eq!(
        got,
        [
            row("Library", "On the screen", "", false, false, false, true),
            row("com.example.looper", "In memory", "Recording", false, false, true, true),
            row("com.example.tuner", "Locked: stays in memory", "", true, false, true, false),
            row("com.example.notes", "Closed to free memory", "", false, true, false, true),
            row("Performance", "In memory", "", false, false, false, true),
            row("Clear all", "Locked and busy apps stay", "", false, false, false, false),
        ]
    );
    // It starts on the app used before the one shown.
    assert_eq!(cursor(&f), Some(("com.example.looper".into(), 0)));
    png(&f.screen, "switcher");
    at_fantom_scale(&mut f.screen, "switcher", || {});
    theme::apply(&f.screen.ui, &theme::chosen(&theme::Places::default(), "oscairn-light", ""));
    f.screen.frame();
    png(&f.screen, "switcher-light");
}

// Every screen, Home too: the dial up out of the list reaches the bar, whose stop opens it, and EXIT puts it away; so does a
// panel button mapped to `apps`, once to open and once to put away.
#[test]
fn it_opens_without_touch_on_every_screen() {
    for screen in [S::Home, S::Setlist, S::Play, S::Parts, S::Mixer, S::Controls, S::Routing, S::Library, S::Settings, S::Recorder] {
        let mut f = on(&format!("switch-open-{}", screen as i32), screen);
        serve(&mut f, &full());
        if screen == S::Home {
            turn(1); // onto the first tile
            turn(-1); // and up out of it
            assert!(f.screen.ui.global::<crate::Theme>().get_bar_cursor(), "Home's bar is reached by the dial");
        } else {
            shell::act(Action::Move { pane: Some(2), by: 1 });
        }
        for _ in 0..20 {
            if f.screen.ui.global::<Bar>().get_apps_cursor() {
                break;
            }
            turn(if screen == S::Home { -1 } else { 1 });
        }
        assert!(f.screen.ui.global::<Bar>().get_apps_cursor(), "{screen:?}: the dial reaches the icon");
        press();
        assert!(open(&f), "{screen:?}: a press opens it");
        shell::act(Action::Cancel(None));
        assert!(!open(&f) && f.screen.ui.get_screen() == screen as i32, "{screen:?}: EXIT puts it away and stays");
        f.navigation(json!({"apps": 3})); // the first read is a baseline
        assert!(!open(&f), "{screen:?}");
        f.navigation(json!({"apps": 4}));
        assert!(open(&f), "{screen:?}: the panel's button opens it");
        f.navigation(json!({"apps": 5}));
        assert!(!open(&f), "{screen:?}: and puts it away");
    }
}

// The icon costs the bar little: on the FANTOM's screen the Setlist's Play, which the stage reaches for, stays a button.
#[test]
fn the_setlists_play_stays_a_button_beside_the_icon() {
    let mut f = on("switch-room", S::Setlist);
    serve(&mut f, &full());
    f.screen.set_scale(1.55);
    f.screen.frame();
    f.screen.frame();
    assert!(!f.screen.ui.global::<Bar>().get_more(), "folded into More");
    assert!(f.screen.ui.global::<Bar>().get_actions().iter().any(|a| a.label == "Play"));
}

// Opening it and pressing goes to the app before; the Performance app comes back on the screen it was left on, and on Play
// when another Performance was opened meanwhile.
#[test]
fn a_press_opens_the_app_before_where_it_was_left() {
    let state = json!({"recent": [{"app": "oscairn.library", "letGo": false}, {"app": "oscairn.performance", "letGo": false}]});
    let mut f = on("switch-back", S::Mixer);
    serve(&mut f, &state);
    for (info, want) in [(None, S::Mixer), (Some("Other"), S::Play)] {
        shell::goto(S::Mixer);
        shell::goto(S::Library);
        serve(&mut f, &state);
        if let Some(name) = info {
            f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
            f.pump();
            while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(60)) {
                f.reply(&r, json!({"result": if r["method"] == "performance.info" { json!({"id": "p2", "name": name}) } else { json!({}) }}));
            }
        }
        f.navigation(json!({"apps": 0}));
        shell::act(Action::Cancel(None)); // (Library: Back) the first read is a baseline
        shell::goto(S::Library);
        f.screen.ui.global::<Bar>().invoke_apps_tapped();
        serve(&mut f, &state);
        assert_eq!(cursor(&f), Some(("Performance".into(), 0)));
        press();
        assert!(!open(&f));
        assert_eq!(f.screen.ui.get_screen(), want as i32, "{info:?}");
    }
}

// Lock and Close by the second knob, DEC and INC, and the arrow keys; a locked app is not closed; the list is read again.
#[test]
fn an_app_is_locked_and_closed_without_touch() {
    let mut f = opened("switch-lock", S::Library, &full());
    turn(1); // the tuner, locked
    across(1);
    assert_eq!(cursor(&f), Some(("com.example.tuner".into(), 1)));
    press();
    assert_eq!(serve(&mut f, &full()), [("memory.unlock".to_string(), json!({"app": "com.example.tuner"}))]);
    assert_eq!(cursor(&f), Some(("com.example.tuner".into(), 1)), "the cursor stays when the list is read again");
    across(1);
    press();
    assert_eq!(serve(&mut f, &full()), [], "a locked app is not closed");
    assert!(f.screen.ui.global::<Bar>().get_notice().contains("locked"));
    turn(1);
    assert_eq!(cursor(&f), Some(("com.example.notes".into(), 0)), "another row: on the row itself");
    f.navigation(json!({"step": 0}));
    f.navigation(json!({"step": 1})); // INC: a let-go app has no Lock
    assert_eq!(cursor(&f), Some(("com.example.notes".into(), 2)));
    press();
    let mut less = full();
    less["recent"].as_array_mut().unwrap().remove(3);
    assert_eq!(serve(&mut f, &less), [("memory.letGo".to_string(), json!({"app": "com.example.notes"}))]);
    assert_eq!(cursor(&f), Some(("Performance".into(), 0)), "gone: the cursor is on the app in its place");
    // The keys: right to Lock on the looper.
    turn(-2);
    assert!(shell::key(&slint::SharedString::from(slint::platform::Key::RightArrow)));
    press();
    assert_eq!(serve(&mut f, &less), [("memory.lock".to_string(), json!({"app": "com.example.looper"}))]);
}

// A busy app is asked about first: Cancel leaves it, Close forces it.
#[test]
fn closing_a_busy_app_asks_first() {
    let mut f = opened("switch-busy", S::Library, &full());
    for (choice, want) in [(1, vec![]), (0, vec![("memory.letGo".to_string(), json!({"app": "com.example.looper", "force": true}))])] {
        across(2);
        assert_eq!(cursor(&f), Some(("com.example.looper".into(), 2)));
        press();
        let ui = f.screen.ui.clone_strong();
        assert_eq!(ui.global::<NoticeState>().get_title().as_str(), "Close com.example.looper?");
        assert_eq!(serve(&mut f, &full()), [], "nothing is closed before the answer");
        turn(1);
        turn(choice);
        press();
        assert!(!ui.global::<NoticeState>().get_open() && open(&f));
        assert_eq!(serve(&mut f, &full()), want);
    }
}

// Clear all closes every app neither locked nor busy, the one shown among them: Home is left.
#[test]
fn clear_all_leaves_the_locked_and_busy_apps() {
    let mut f = opened("switch-clear", S::Library, &full());
    shell::act(Action::End(1));
    assert_eq!(cursor(&f), Some(("Clear all".into(), 0)));
    press();
    let closed: Vec<_> = serve(&mut f, &json!({"recent": []})).into_iter().map(|(m, p)| (m, p["app"].as_str().unwrap_or_default().to_string(), p["force"].is_null())).collect();
    assert_eq!(closed, ["oscairn.library", "com.example.notes", "oscairn.performance"].map(|a| ("memory.letGo".to_string(), a.to_string(), true)));
    assert_eq!(f.screen.ui.get_screen(), S::Home as i32);
    // An app closed and opened again is told in front again, so it is listed again.
    f.engine.fronts.clear();
    shell::goto(S::Library);
    serve(&mut f, &json!({}));
    assert_eq!(f.engine.fronts, ["oscairn.library"]);
}

// A finger: a tap on a row's Close is that alone, a tap on the row opens the app, and one outside puts the switcher away.
#[test]
fn a_finger_reaches_the_rows_and_their_buttons() {
    let mut f = opened("switch-touch", S::Library, &full());
    let tap = |f: &mut Fixture, x: f32, y: f32| {
        use slint::platform::{PointerEventButton, WindowEvent};
        let position = slint::LogicalPosition::new(x, y);
        f.screen.ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        f.screen.ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    };
    // The panel is in the middle of the window's 1280 by 720 (target/screens/switcher.png).
    tap(&mut f, 925., 431.); // the let-go app's Close
    assert_eq!(serve(&mut f, &full()), [("memory.letGo".to_string(), json!({"app": "com.example.notes"}))]);
    assert!(open(&f), "the app was not opened too");
    tap(&mut f, 500., 490.); // the Performance app's row
    assert!(!open(&f));
    assert_eq!(f.screen.ui.get_screen(), S::Play as i32);
    serve(&mut f, &full());
    f.screen.ui.global::<Bar>().invoke_apps_tapped();
    serve(&mut f, &full());
    f.screen.frame();
    tap(&mut f, 100., 400.);
    assert!(!open(&f));
    assert_eq!(f.screen.ui.get_screen(), S::Play as i32, "nothing under it was pressed");
}

// With nothing open it says so, a press does nothing, and an answer of the wrong types is as nothing; a refusal is said.
#[test]
fn nothing_open_and_a_refusal() {
    let f = opened("switch-empty", S::Home, &json!({"recent": 5, "running": {"app": 1}}));
    assert!(f.screen.ui.global::<SwitcherState>().get_empty() && rows(&f).is_empty());
    press();
    turn(3);
    across(-1);
    assert!(open(&f));
    shell::act(Action::Cancel(None));
    let mut f = opened("switch-refused", S::Home, &full());
    across(1);
    press();
    let r = loop {
        let r = f.engine.request();
        if r["method"] == "memory.letGo" {
            break r;
        }
        f.reply(&r, json!({"result": {}}));
    };
    f.reply(&r, json!({"error": {"code": -32602, "message": "no such app"}}));
    assert_eq!(f.screen.ui.global::<Bar>().get_notice().as_str(), "The engine refused: no such app");
}

// More apps than fit: the view follows the cursor to Clear all, and a touch's scroll leaves the cursor.
#[test]
fn a_long_list_scrolls_to_its_end() {
    let recent: Vec<Value> = (0..32).map(|i| json!({"app": format!("com.example.app{i}"), "letGo": i % 2 == 1})).collect();
    let mut f = opened("switch-long", S::Home, &json!({"recent": recent}));
    let state = f.screen.ui.clone_strong();
    let state = state.global::<SwitcherState>();
    assert_eq!(state.get_total(), 33);
    assert!(rows(&f).len() < 33, "only the rows near the view are made: {}", rows(&f).len());
    shell::act(Action::End(1));
    assert_eq!(cursor(&f), Some(("Clear all".into(), 0)));
    assert_eq!(state.get_first() * 1000 + state.get_shift() + state.get_rows_view(), 33_000, "its foot at the view's");
    state.invoke_scrolled(1500);
    assert_eq!((state.get_first(), state.get_shift(), cursor(&f)), (1, 500, None), "the cursor is out of view, where it was");
    state.invoke_tapped(0, 0);
    assert_eq!(cursor(&f), Some(("com.example.app1".into(), 0)));
    assert!(f.screen.ui.global::<Bar>().get_notice().contains("no screen"), "an app with no screen here says so");
    f.screen.frame();
}

// A finger drags the list to its end and back wherever it is put down (#269): on the row cut at the foot, which leaves the view on
// the way, and between two rows.
#[test]
fn a_finger_scrolls_the_open_apps_from_anywhere() {
    let recent: Vec<Value> = (0..32).map(|i| json!({"app": format!("com.example.app{i}"), "letGo": false})).collect();
    let mut f = on("switch-drag", S::Home);
    f.screen.resize(1280, 690); // a view that ends well inside a row
    let state = json!({"recent": recent});
    serve(&mut f, &state);
    f.screen.ui.global::<Bar>().invoke_apps_tapped();
    serve(&mut f, &state);
    f.screen.frame();
    f.screen.frame();
    let ui = f.screen.ui.clone_strong();
    let s = ui.global::<SwitcherState>();
    let t = ui.global::<crate::Theme>();
    let offset = || s.get_first() * 1000 + s.get_shift();
    let made = |from: i32| {
        s.invoke_scrolled(from);
        s.get_rows().row_count()
    };
    assert!(made(950) > made(0), "a row more in a view of {}", s.get_rows_view());
    let (end, x) = (33_000 - s.get_rows_view(), 500.);
    let foot = ui.get_content_bottom() - t.get_margin() - 2. * t.get_pad_tight() - 3.;
    let pitch = t.get_tall_row() + t.get_gap();
    let mut stuck = vec![];
    for d in 0..pitch.ceil() as i32 {
        s.invoke_scrolled(950);
        f.screen.frame();
        let y = foot - d as f32;
        super::owner::finger_on(&ui, (x, y), (x, y - 33. * pitch), 400);
        let down = offset();
        super::owner::finger_on(&ui, (x, y), (x, y + 33. * pitch), 400);
        if (down, offset()) != (end, 0) {
            stuck.push((d, down, offset()));
        }
    }
    assert!(stuck.is_empty() && open(&f), "to the end ({end}) and back; pixels above the foot, and where it got: {stuck:?}");
}

// One press of the FANTOM's SINGLE TONE goes from the Performance app to the Library and one more back to the screen left (#275):
// from any screen to the Library, and from the Library, opened any way, to the Performance.
#[test]
fn one_press_goes_between_the_library_and_the_performance() {
    let f = std::cell::RefCell::new(on("switch-library", S::Mixer));
    serve(&mut f.borrow_mut(), &full());
    let mut keys = super::panel_keys::Keys::new(|totals| {
        let mut f = f.borrow_mut();
        f.navigation(totals);
        serve(&mut f, &full());
    });
    let ui = f.borrow().screen.ui.clone_strong();
    let screen = || ui.get_screen();
    keys.press("singleTone");
    assert_eq!(screen(), S::Library as i32);
    keys.press("singleTone");
    assert_eq!(screen(), S::Mixer as i32, "the screen the Performance app was left on");
    for from in [S::Home, S::Setlist, S::Settings, S::Recorder, S::Play, S::Parts, S::Routing] {
        shell::goto(from);
        keys.press("singleTone");
        assert_eq!(screen(), S::Library as i32, "from {from:?}");
    }
    keys.press("singleTone");
    assert_eq!(screen(), S::Routing as i32);
    // The open apps over the screen go with it; a question is answered first.
    ui.global::<Bar>().invoke_apps_tapped();
    keys.press("singleTone");
    assert!(!ui.global::<SwitcherState>().get_open() && screen() == S::Library as i32);
    shell::ask("Sure?", "", &["Yes", "No"]);
    keys.press("singleTone");
    assert!(ui.global::<NoticeState>().get_open() && screen() == S::Library as i32, "a question is answered first");
}
