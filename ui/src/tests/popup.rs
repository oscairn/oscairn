// SPDX-License-Identifier: AGPL-3.0-or-later
//! The control popup (issue #513) on the shell through the fake engine, as Play's tests are (the parent
//! module has the fixture and the pictures): the first `controls.changed` after subscribing carries every
//! control and does not show; a change shows that control's name and value; a second control's change
//! replaces it; it is hidden 1.5 s after the last change and not before; it is never shown with the
//! Settings' switch off; and it shows on Home and on Play.

use super::*;
use crate::ControlPopupState;

/// The graph the shell reads: a Performance with two controls, "Overdrive" and "Space", as the Controls
/// screen names them (graph.get's `controls`, each `id` and `name`).
fn popup_graph() -> serde_json::Value {
    json!({
        "nodes": [],
        "parts": [],
        "wires": [],
        "scenes": [{"id": 1, "name": "Verse"}], "scene": 1,
        "master": {"level": 1.0, "pan": 0.0},
        "controls": [{"id": 3, "name": "Overdrive", "value": 0.4, "targets": []}, {"id": 7, "name": "Space", "value": 0.1, "targets": []}],
    })
}

/// The shell on the fake engine, opened to Home and settled (every request answered as a quiet engine would).
fn settled(name: &str) -> Fixture {
    settle(Fixture::on(name, Some("fantom-07")))
}

/// The shell started, opened to Home and settled.
fn settle(f: Fixture) -> Fixture {
    settle_on(f, popup_graph())
}

/// The shell started, opened to Home and settled on `graph`.
fn settle_on(mut f: Fixture, graph: serde_json::Value) -> Fixture {
    f.engine.answer(); // session.hello
    f.pump();
    let mut seen_graph = false;
    while !seen_graph {
        let request = f.engine.request();
        let method = request["method"].as_str().unwrap_or_default().to_string();
        seen_graph |= method == "graph.get";
        let result = match method.as_str() {
            "performance.reopen" => json!({"notice": ""}),
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "graph.get" => graph.clone(),
            _ => json!({}),
        };
        f.reply(&request, json!({"result": result}));
    }
    f
}

/// A `controls.changed` with one control moved, as the engine sends it (docs/control-protocol.md).
fn moved(f: &mut Fixture, control: u64, value: f64) {
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controls.changed", "params": {"controls": [{"control": control, "value": value}]}})));
    f.pump();
}

fn popup(ui: &Shell) -> (bool, String, f32) {
    let p = ui.global::<ControlPopupState>();
    (p.get_open(), p.get_name().to_string(), p.get_value())
}

// The first message after subscribing carries every control (docs/control-protocol.md): it is not shown.
#[test]
fn the_first_controls_changed_after_subscribing_is_not_shown() {
    let mut f = settled("popup-first");
    // The shell subscribed on connecting (the popup is on by default); the first message carries every control.
    moved(&mut f, 3, 0.4);
    assert_eq!(popup(&f.screen.ui), (false, String::new(), 0.), "the first message is not shown");
    // A second one is.
    moved(&mut f, 3, 0.5);
    assert_eq!(popup(&f.screen.ui), (true, "Overdrive".to_string(), 0.5), "the next one is");
}

// A change shows that control's name as the Controls screen names it and its value as that screen shows it
// (a whole percent, src/row.rs `percent`).
#[test]
fn a_change_shows_the_controls_name_and_value() {
    let mut f = settled("popup-name");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 7, 0.25);
    assert_eq!(popup(&f.screen.ui), (true, "Space".to_string(), 0.25));
    assert_eq!(f.screen.ui.global::<ControlPopupState>().get_text(), "25%", "a whole percent, as the Controls screen shows it");
    f.screen.frame();
    f.screen.save("popup");
    png(&f.screen, "popup");
}

// A newer move of another control replaces the popup.
#[test]
fn a_second_controls_change_replaces_the_popup() {
    let mut f = settled("popup-replace");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    assert_eq!(popup(&f.screen.ui).1, "Overdrive");
    moved(&mut f, 7, 0.75);
    assert_eq!(popup(&f.screen.ui), (true, "Space".to_string(), 0.75), "the newer move replaces it");
}

// Hidden 1.5 s after the last change and not before (the issue's number).
#[test]
fn the_popup_is_hidden_1_5_seconds_after_the_last_change() {
    let mut f = settled("popup-time");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    assert!(popup(&f.screen.ui).0, "shown at once");
    // Not before the 1.5 s are up.
    std::thread::sleep(std::time::Duration::from_millis(500));
    slint::platform::update_timers_and_animations();
    f.screen.frame();
    assert!(popup(&f.screen.ui).0, "still shown after half a second");
    // A newer move of another control starts the 1.5 s again.
    moved(&mut f, 7, 0.2);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    slint::platform::update_timers_and_animations();
    f.screen.frame();
    assert!(popup(&f.screen.ui).0, "still shown 1.2 s after the last change");
    std::thread::sleep(std::time::Duration::from_millis(1600));
    slint::platform::update_timers_and_animations();
    f.screen.frame();
    assert!(!popup(&f.screen.ui).0, "hidden 1.5 s after the last change");
}

// Never shown with the Settings' switch off (the Start page's "Control popup", control-popup.txt).
#[test]
fn the_popup_is_never_shown_with_the_switch_off() {
    // The shell reads control-popup.txt as it starts (settings::control_popup); "off" turns it off.
    // The tests share one config folder: this one holds the lock every shell's start takes (tests.rs `Fixture::on`)
    // until the file is gone again, so no other shell reads "off".
    let guard = super::ROUTING_FILE.lock().unwrap_or_else(|e| e.into_inner());
    // The tests' config folder is the one the Screen set (tests.rs), so a Screen is made first.
    let _ = Screen::new();
    let config = crate::settings::config_dir().unwrap();
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("control-popup.txt"), "off\n").unwrap();
    assert!(!crate::settings::control_popup(), "the file says off");
    let started = Fixture::on_held("popup-off", Some("fantom-07"));
    let _ = std::fs::remove_file(config.join("control-popup.txt"));
    drop(guard);
    let mut f = settle(started);
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    assert!(!popup(&f.screen.ui).0, "the switch is off");
    // Off, Play subscribes to controls.changed and leaving it for Home ends the subscription, as before the popup.
    f.screen.ui.global::<HomeState>().invoke_tapped(0);
    assert_eq!(f.screen.ui.get_screen(), 3, "Play");
    let topic = |r: &serde_json::Value| r["params"]["topics"] == json!(["controls.changed"]);
    let mut asked: Vec<(String, bool)> = vec![];
    while !asked.last().is_some_and(|(m, t)| m == "subscribe" && *t) {
        let r = f.engine.request();
        asked.push((r["method"].as_str().unwrap_or_default().to_string(), topic(&r)));
        f.reply(&r, json!({"result": {}}));
    }
    assert!(!asked.iter().any(|(m, t)| m == "unsubscribe" && *t), "nothing to end on Home: {asked:?}");
    shell::act(Action::Cancel(None));
    assert_eq!(f.screen.ui.get_screen(), 0, "Home");
    loop {
        let r = f.engine.request();
        f.reply(&r, json!({"result": {}}));
        if r["method"] == "unsubscribe" && topic(&r) {
            break;
        }
    }
}

// A new connection has no subscription: after the engine is lost and back, controls.changed is in the first subscribe
// again, and that connection's first message (every control) is not shown.
#[test]
fn a_new_connection_subscribes_again() {
    let mut f = settled("popup-reconnect");
    moved(&mut f, 3, 0.4); // the first, not shown
    f.engine.writer.shutdown(std::net::Shutdown::Both).unwrap();
    let next = FakeEngine::new(f._listener.accept().unwrap().0); // the shell tries again each second
    f.drain(); // the lost connection
    f.engine = next;
    f.engine.answer(); // session.hello
    f.pump();
    assert_eq!(f.engine.request()["params"]["topics"], json!(["status", "graph.changed", "controllers", "record", "transport", "controls.changed"]));
    moved(&mut f, 3, 0.5);
    assert!(!popup(&f.screen.ui).0, "the new connection's first message is not shown");
    moved(&mut f, 3, 0.6);
    assert_eq!(popup(&f.screen.ui), (true, "Overdrive".to_string(), 0.6));
}

// On Home and on Play (the issue: on every screen, not only Play).
#[test]
fn the_popup_shows_on_home_and_on_play() {
    let mut f = settled("popup-screens");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    assert_eq!(f.screen.ui.get_screen(), 0, "Home");
    assert!(popup(&f.screen.ui).0, "shown on Home");
    f.screen.ui.global::<HomeState>().invoke_tapped(0);
    assert_eq!(f.screen.ui.get_screen(), 3, "Play");
    // Play subscribes afresh for every level and mute; that first message is not shown, the next is.
    moved(&mut f, 3, 0.5);
    moved(&mut f, 7, 0.2);
    assert!(popup(&f.screen.ui).0, "shown on Play");
    assert_eq!(popup(&f.screen.ui).1, "Space");
    app_theme(&f.screen); // the screenshots are the app's own theme
    at_fantom_scale(&mut f.screen, "popup-play", || {});
}

// At the FANTOM size (1280x720, scale 1.55) and a desktop size, the popup is above the screens: the
// picture at 1.55 is saved (target/screens/popup@1.55.png) and the card is within the window at both.
#[test]
fn the_popup_fits_at_the_fantom_and_a_desktop_size() {
    let mut f = settled("popup-sizes");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    app_theme(&f.screen); // the screenshots are the app's own theme
    at_fantom_scale(&mut f.screen, "popup", || {});
    let _ = f.screen.frame();
    // A desktop window's size: the popup is redrawn within it.
    f.screen.resize(1920, 1080);
    f.screen.frame();
    assert!(popup(&f.screen.ui).0, "still shown after a resize");
}

// The card is centered in the area below the top bar, within 1 px, at the FANTOM size (1280x720, scale
// 1.55) and at a desktop size.
#[test]
fn the_popup_is_centered_at_the_fantom_and_a_desktop_size() {
    let mut f = settled("popup-centered");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    // The FANTOM size (1280x720, scale 1.55): the card is centered in the area below the top bar.
    f.screen.set_scale(1.55);
    f.screen.frame();
    centered(&f.screen);
    png(&f.screen, "popup-center@1.55");
    f.screen.set_scale(1.0);
    f.screen.frame();
    centered(&f.screen);
    // A desktop window's size.
    f.screen.resize(1920, 1080);
    f.screen.frame();
    centered(&f.screen);
}

/// The card's center is the center of the area below the top bar, within 1 px.
fn centered(s: &Screen) {
    let (x, y, w, h) = (s.ui.get_popup_x(), s.ui.get_popup_y(), s.ui.get_popup_w(), s.ui.get_popup_h());
    let (right, top, bottom) = (s.ui.get_content_right(), s.ui.get_content_top(), s.ui.get_content_bottom());
    assert!(w > 0. && h > 0., "the card has a size: {x}, {y}, {w}, {h}");
    assert!((x + w / 2. - right / 2.).abs() <= 1., "centered across: x {x}, w {w}, content-right {right}");
    assert!((y + h / 2. - (top + bottom) / 2.).abs() <= 1., "centered down: y {y}, h {h}, content {top}..{bottom}");
}

/// A tap (a press and a release) at a point in the window, as a finger or a mouse would.
fn tap(s: &mut Screen, p: (f32, f32)) {
    let at = slint::LogicalPosition::new(p.0, p.1);
    s.ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position: at, button: slint::platform::PointerEventButton::Left });
    s.ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position: at, button: slint::platform::PointerEventButton::Left });
}

// A tap outside the card hides it at once and reaches nothing under it: the point is over Home's first
// tile, which a tap that got through would open (Play).
#[test]
fn a_tap_outside_hides_the_popup_and_reaches_nothing_under_it() {
    let mut f = settled("popup-tap-outside");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    assert!(popup(&f.screen.ui).0, "shown");
    let p = (10., f.screen.ui.get_content_top() + 10.);
    tap(&mut f.screen, p);
    assert_eq!(f.screen.ui.get_screen(), 0, "the tap did not reach the tile under it");
    assert!(!popup(&f.screen.ui).0, "a tap outside hides it at once");
}

// A tap inside the card does nothing: it is still shown afterwards.
#[test]
fn a_tap_inside_the_popup_does_not_hide_it() {
    let mut f = settled("popup-tap-inside");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    let (x, y, w, h) = (f.screen.ui.get_popup_x(), f.screen.ui.get_popup_y(), f.screen.ui.get_popup_w(), f.screen.ui.get_popup_h());
    // The card is centered in the area below the top bar, so the tap at its center is inside it.
    let content = (f.screen.ui.get_content_top(), f.screen.ui.get_content_bottom());
    assert!((y + h / 2. - (content.0 + content.1) / 2.).abs() <= 1., "the card is centered: y {y}, h {h}, content {content:?}");
    tap(&mut f.screen, (x + w / 2., y + h / 2.));
    assert!(popup(&f.screen.ui).0, "a tap inside does not hide it");
}

/// The engine's `controllers`: `touches` moves so far, the last of knob 1, which waits at `at` to pick control 7 up (None: it has).
/// A waiting control's parameters are listed after it (docs/control-protocol.md).
fn knob(f: &mut Fixture, touches: u64, at: Option<f64>) {
    let entry = |kind: &str, id: u64, at: f64| json!({"control": "knob:1", "kind": kind, "node": 0, "param": 0, "id": id, "position": at});
    let waiting: Vec<serde_json::Value> = at.into_iter().flat_map(|at| [entry("control", 7, at), entry("parameter", 0, 1. - at)]).collect();
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"positions": [], "touched": "knob:1", "touches": touches, "navigation": {}, "waiting": waiting}})));
    f.pump();
}

fn ghost(ui: &Shell) -> f32 {
    ui.global::<ControlPopupState>().get_ghost()
}

// Issue #897: a knob that has yet to reach its control's value shows the popup from its first move, the value where it is and a
// hollow handle at the knob; they meet, the handle goes and the popup follows the value.
#[test]
fn a_knob_not_yet_picked_up_shows_the_popup_with_a_hollow_handle() {
    let mut f = settled("popup-ghost");
    moved(&mut f, 7, 0.6); // the first, not shown, but it is where the control stands
    knob(&mut f, 4, Some(0.9));
    assert!(!popup(&f.screen.ui).0, "what waited before the shell connected is no move");
    knob(&mut f, 5, Some(0.1));
    assert_eq!((popup(&f.screen.ui), ghost(&f.screen.ui)), ((true, "Space".to_string(), 0.6), 0.1), "shown at the knob's first move");
    assert_eq!(f.screen.ui.global::<ControlPopupState>().get_text(), "60%", "the control's value, not the knob's");
    app_theme(&f.screen);
    f.screen.frame();
    let far = f.screen.pixels.clone();
    at_fantom_scale(&mut f.screen, "popup-ghost", || {});
    knob(&mut f, 6, Some(0.4));
    assert_eq!((popup(&f.screen.ui).2, ghost(&f.screen.ui)), (0.6, 0.4), "the handle follows the knob, the value stays");
    f.screen.frame();
    assert!(far != f.screen.pixels, "the handle is drawn where the knob is");
    // They meet: the engine lists it no more, and the control moves with the knob.
    knob(&mut f, 7, None);
    moved(&mut f, 7, 0.62);
    assert_eq!((popup(&f.screen.ui), ghost(&f.screen.ui)), ((true, "Space".to_string(), 0.62), -1.), "picked up");
}

// Only the knob's move shows it: a value changed by something else, with the knob where it was left, does not; nor does a control of
// another name take the waiting knob's handle.
#[test]
fn a_waiting_knob_that_does_not_move_shows_no_popup() {
    let mut f = settled("popup-ghost-still");
    moved(&mut f, 3, 0.4); // the first, not shown
    knob(&mut f, 4, None);
    knob(&mut f, 4, Some(0.9)); // a scene moved the control off the knob
    assert!(!popup(&f.screen.ui).0, "the knob did not move");
    moved(&mut f, 3, 0.5);
    assert_eq!((popup(&f.screen.ui).1, ghost(&f.screen.ui)), ("Overdrive".to_string(), -1.));
}

/// The next request for `method`, any other before it answered as a quiet engine would, a params.list with the organ's
/// one stepped parameter (the popup is not the only one to ask it).
fn asked(f: &mut Fixture, method: &str) -> serde_json::Value {
    loop {
        let r = f.engine.request();
        if r["method"] == method {
            return r;
        }
        let list = json!({"node": 5, "parameters": [{"id": 2, "name": "Bass Coupler", "minimum": 0.0, "maximum": 1.0, "stepped": true}]});
        f.reply(&r, json!({"result": if r["method"] == "params.list" { list } else { json!({}) }}));
    }
}

// #929: a control on one parameter shows the parameter's own text (Off and On, a choice, 1.2 kHz), not a percent, and a
// stepped one's bar at its step; each move asks the value and its text.
#[test]
fn a_control_on_one_parameter_shows_its_text_and_step() {
    let mut graph = popup_graph();
    graph["nodes"] = json!([{"id": 5, "name": "Organ", "parameterRevision": 2}]);
    graph["controls"].as_array_mut().unwrap().push(json!({"id": 9, "name": "Bass Coupler", "value": 0.0, "targets": [{"kind": "parameter", "node": 5, "param": 2, "relative": false}]}));
    let mut f = settle_on(Fixture::on("popup-parameter", Some("fantom-07")), graph);
    moved(&mut f, 3, 0.4); // the first, not shown
    let text = |f: &Fixture| f.screen.ui.global::<ControlPopupState>().get_text().to_string();
    for (at, plain, said) in [(0.8, 1.0, "On"), (0.3, 0.0, "Off")] {
        moved(&mut f, 9, at);
        let r = asked(&mut f, "params.get");
        assert_eq!(r["params"]["values"], json!([{"node": 5, "param": 2}]), "{at}");
        f.reply(&r, json!({"result": {"values": [{"node": 5, "param": 2, "value": plain}]}}));
        assert_eq!(popup(&f.screen.ui), (true, "Bass Coupler".to_string(), plain as f32), "the bar at the step, not the control's {at}");
        let r = asked(&mut f, "params.text");
        assert_eq!((r["params"]["param"].clone(), r["params"]["value"].as_f64()), (json!(2), Some(plain)));
        f.reply(&r, json!({"result": {"text": said}}));
        assert_eq!(text(&f), said, "the plugin's own text, no percent");
    }
    moved(&mut f, 3, 0.25);
    assert_eq!(text(&f), "25%", "a control on no one parameter: a percent");
}
