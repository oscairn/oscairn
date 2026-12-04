// SPDX-License-Identifier: AGPL-3.0-or-later
//! The bar of what the device's screen knobs do (issue #473): the profile's `screenKnobs` says how
//! many knobs the device has beside the screen and which edge the bar sits on, and the screen shown
//! fills it — the lists' up and down arrows above the knobs that scroll them, a parameter page the
//! name and the live value each knob would change, and nothing above a knob with nothing to do.

use super::*;
use crate::shell::Screen as S;
use crate::{KnobEdge, ScreenKnobs};

/// A shell on a profile whose only screen field is `screenKnobs` (count 6, `edge`).
fn shell(name: &str, edge: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("oscairn-ui-knobbar-{name}-{}-{}.json", edge, std::process::id()));
    std::fs::write(&path, format!(r#"{{"format":"oscairn.profile","screens":[{{"screenKnobs":{{"count":6,"edge":"{edge}"}}}}]}}"#)).unwrap();
    let mut f = Fixture::on(name, Some(path.to_str().unwrap()));
    f.reopened();
    let _ = std::fs::remove_file(&path);
    f
}

/// What the bar says, per knob.
fn labels(ui: &Shell) -> Vec<String> {
    ui.global::<ScreenKnobs>().get_labels().iter().map(|s| s.to_string()).collect()
}

/// The arrows the lists show above the knobs that scroll them, and nothing above the rest.
fn arrows() -> Vec<String> {
    vec!["↑".into(), "↓".into()]
}

fn blank(count: usize) -> Vec<String> {
    vec![String::new(); count]
}

// The profile's field reaches the bar: how many knobs there are, and the edge it is drawn on.
#[test]
fn the_bar_follows_the_profiles_screen_knobs() {
    let bottom = shell("bottom", "bottom");
    let knobs = bottom.screen.ui.global::<ScreenKnobs>();
    assert_eq!(knobs.get_count(), 6, "the profile's count");
    assert!(knobs.get_edge() == KnobEdge::Bottom, "the profile's edge");
    let ui = &bottom.screen.ui;
    assert!(ui.get_knob_bar_shown(), "the bar is shown");
    assert_eq!((ui.get_knob_bar_x(), ui.get_knob_bar_w()), (0., 1280.), "along the bottom edge");
    assert_eq!(ui.get_knob_bar_y() + ui.get_knob_bar_h(), 720., "at the window's foot");

    let right = shell("right", "right");
    let knobs = right.screen.ui.global::<ScreenKnobs>();
    assert_eq!(knobs.get_count(), 6, "the profile's count");
    assert!(knobs.get_edge() == KnobEdge::Right, "the profile's edge");
    let ui = &right.screen.ui;
    assert!(ui.get_knob_bar_shown(), "the bar is shown");
    assert_eq!(ui.get_knob_bar_x() + ui.get_knob_bar_w(), 1280., "along the right edge");
    assert_eq!(ui.get_knob_bar_y(), ui.get_content_top(), "under the top bar");
    assert_eq!(ui.get_knob_bar_h() + ui.get_content_top(), 720., "down to the window's foot");
}

// A device without screen knobs (the profile says nothing) shows no bar at all.
#[test]
fn a_device_without_screen_knobs_shows_no_bar() {
    let f = Fixture::new("knobbar-none");
    assert_eq!(f.screen.ui.global::<ScreenKnobs>().get_count(), 0);
    assert!(!f.screen.ui.get_knob_bar_shown(), "no bar");
}

// Each screen fills the bar: the Library, the Settings lists, the Setlist and the Controls show the
// up and down arrows above the knobs that scroll their lists, and nothing above the unused ones; a
// screen with no list (Home) and a parameter page with nothing to show leave every knob blank.
#[test]
fn each_screen_names_what_its_knobs_do_at_both_placements() {
    for edge in ["bottom", "right"] {
        let f = shell(&format!("labels-{edge}"), edge);
        let ui = &f.screen.ui;
        let knobs = ui.global::<ScreenKnobs>();
        let count = knobs.get_count() as usize;

        shell::goto(S::Home);
        assert_eq!(labels(ui), blank(count), "{edge}: Home has no screen knobs to name");

        shell::goto(S::Library);
        ui.global::<crate::PartState>().set_total(100);
        ui.global::<crate::PartState>().set_rows_view(1000);
        shell::knobs_again();
        let mut want = arrows();
        want.resize(count, String::new());
        assert_eq!(labels(ui), want, "{edge}: the Library's list scrolls");

        shell::goto(S::Settings);
        ui.global::<crate::PartState>().set_total(100);
        ui.global::<crate::PartState>().set_rows_view(1000);
        shell::knobs_again();
        assert_eq!(labels(ui), want, "{edge}: the Settings list scrolls");

        shell::goto(S::Setlist);
        ui.global::<crate::SetlistState>().set_count(100);
        ui.global::<crate::SetlistState>().set_rows_view(1000);
        shell::knobs_again();
        assert_eq!(labels(ui), want, "{edge}: the Setlist's slots scroll");

        shell::goto(S::Controls);
        ui.global::<crate::ControlsState>().set_total(100);
        ui.global::<crate::ControlsState>().set_area_height(100.);
        ui.global::<crate::ControlsState>().set_control_pitch(10.);
        shell::knobs_again();
        assert_eq!(labels(ui), want, "{edge}: the Controls list scrolls");

        shell::goto(S::Params);
        shell::knobs_again();
        assert_eq!(labels(ui), blank(count), "{edge}: no plugin page is open");
    }
}

// A parameter page names the parameter each knob would change, with the value it has now.
#[test]
fn a_parameter_page_names_each_knobs_parameter_and_value() {
    let s = Screen::new();
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(1, "Test");
    p.reply(crate::params::Request::List, Ok(super::pages::param_list()));
    p.reply(crate::params::Request::Values, Ok(json!({"values": [{"param": 1, "value": 0.25}]})));
    let said = p.knob_labels(6);
    assert_eq!(said.len(), 6, "one label per knob");
    assert_eq!(said[0], "Resonance 0.25", "the first knob's parameter and its live value");
    assert!(said[1].starts_with("Cutoff"), "the second knob's parameter: {}", said[1]);
    assert!(said[5].is_empty(), "a knob with no parameter is blank, not a dash: {:?}", said[5]);
}