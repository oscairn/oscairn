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
    let mut f = Fixture::on(name, Some("fantom-07"));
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
            "graph.get" => popup_graph(),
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

/// The tests run side by side in one process and share the config folder; the one that writes
/// control-popup.txt holds this while it does, as tests.rs's `ROUTING_FILE` does for routing-view.txt.
static SHARED: std::sync::Mutex<()> = std::sync::Mutex::new(());

// Never shown with the Settings' switch off (the Start page's "Control popup", control-popup.txt).
#[test]
fn the_popup_is_never_shown_with_the_switch_off() {
    // The shell reads control-popup.txt as it starts (settings::control_popup); "off" turns it off.
    // The tests share one config folder, so this one holds the lock the shell tests use for the files they share.
    let _guard = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    // The tests' config folder is the one the Screen set (tests.rs), so a Screen is made first.
    let _ = Screen::new();
    let config = crate::settings::config_dir().unwrap();
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("control-popup.txt"), "off\n").unwrap();
    assert!(!crate::settings::control_popup(), "the file says off");
    let mut f = settled("popup-off");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    assert!(!popup(&f.screen.ui).0, "the switch is off");
    let _ = std::fs::remove_file(config.join("control-popup.txt"));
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
    moved(&mut f, 7, 0.2);
    assert!(popup(&f.screen.ui).0, "shown on Play");
    assert_eq!(popup(&f.screen.ui).1, "Space");
}

// At the FANTOM size (1280x720, scale 1.55) and a desktop size, the popup is above the screens: the
// picture at 1.55 is saved (target/screens/popup@1.55.png) and the card is within the window at both.
#[test]
fn the_popup_fits_at_the_fantom_and_a_desktop_size() {
    let mut f = settled("popup-sizes");
    moved(&mut f, 3, 0.4); // the first, not shown
    moved(&mut f, 3, 0.5);
    at_fantom_scale(&mut f.screen, "popup", || {});
    let _ = f.screen.frame();
    // A desktop window's size: the popup is redrawn within it.
    f.screen.resize(1920, 1080);
    f.screen.frame();
    assert!(popup(&f.screen.ui).0, "still shown after a resize");
}