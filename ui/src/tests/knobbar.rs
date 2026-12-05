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
    std::fs::write(&path, format!(r#"{{"format":"oscairn.profile","screenKnobs":{{"count":6,"edge":"{edge}"}}}}"#)).unwrap();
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

// A device without screen knobs (the profile says nothing, as a computer's does) shows no bar at all.
#[test]
fn a_device_without_screen_knobs_shows_no_bar() {
    let f = Fixture::on("knobbar-none", None);
    assert_eq!(f.screen.ui.global::<ScreenKnobs>().get_count(), 0);
    assert!(!f.screen.ui.get_knob_bar_shown(), "no bar");
}

// The content area leaves room for the bar: it ends where the bar begins on the bar's edge, so the bar hides
// no footer or count line. Without the bar the content is the whole window under the top bar.
#[test]
fn the_content_area_leaves_room_for_the_bar() {
    let bottom = shell("room-bottom", "bottom");
    let ui = &bottom.screen.ui;
    assert_eq!(ui.get_content_bottom() + ui.get_knob_bar_h(), 720., "the content ends where the bottom bar begins");
    assert_eq!(ui.get_content_right(), 1280., "a bottom bar takes no width");

    let right = shell("room-right", "right");
    let ui = &right.screen.ui;
    assert_eq!(ui.get_content_right() + ui.get_knob_bar_w(), 1280., "the content ends where the right bar begins");
    assert_eq!(ui.get_content_bottom(), 720., "a right bar takes no height");

    // No bar (a computer's profile): the content is the whole window under the top bar.
    let f = Fixture::on("room-none", None);
    assert_eq!(f.screen.ui.get_content_bottom(), 720., "no bar: the content reaches the foot");
    assert_eq!(f.screen.ui.get_content_right(), 1280., "no bar: the content reaches the right");
}

// The real profiles put `screenKnobs` at the top level, not inside `screens[0]`: the FANTOM-07 has six
// knobs under the screen (the bar at the bottom), the Kick four at the right. A profile read from the
// wrong place showed no bar on either, so this loads the files the build ships.
#[test]
fn the_real_profiles_name_their_screen_knobs() {
    for (id, count, edge) in [("fantom-07", 6, KnobEdge::Bottom), ("kick", 4, KnobEdge::Right)] {
        let f = Fixture::on(&format!("knobbar-{id}"), Some(id));
        let knobs = f.screen.ui.global::<ScreenKnobs>();
        assert_eq!(knobs.get_count(), count, "{id}: the profile's count");
        assert!(knobs.get_edge() == edge, "{id}: the profile's edge");
        assert!(f.screen.ui.get_knob_bar_shown(), "{id}: the bar is shown");
    }
}

// Each screen fills the bar: the Library, the Settings lists, the Setlist and the Controls show the
// up and down arrows above the knobs that scroll their lists, and nothing above the unused ones; a
// screen with no list (Home) and a parameter page with nothing to show leave every knob blank. The
// view sizes are the ones the screens really lay out at this window, not a figure chosen to pass: a
// list is scrolled when it is longer than the view the screen itself holds.
#[test]
fn each_screen_names_what_its_knobs_do_at_both_placements() {
    for edge in ["bottom", "right"] {
        let mut f = shell(&format!("labels-{edge}"), edge);
        let count = f.screen.ui.global::<ScreenKnobs>().get_count() as usize;
        let mut want = arrows();
        want.resize(count, String::new());

        shell::goto(S::Home);
        assert_eq!(labels(&f.screen.ui), blank(count), "{edge}: Home has no screen knobs to name");

        // The Library and the Settings list: rows-view is thousandths of a row, total is rows.
        for screen in [S::Library, S::Settings] {
            shell::goto(screen);
            f.screen.frame(); // the list lays out and holds its real view
            let view = f.screen.ui.global::<crate::PartState>().get_rows_view() / 1000;
            let view = view.max(1);
            f.screen.ui.global::<crate::PartState>().set_total(view + 1);
            shell::knobs_again();
            assert_eq!(labels(&f.screen.ui), want, "{edge}: the {screen:?} list is longer than its view");
            f.screen.ui.global::<crate::PartState>().set_total(view);
            shell::knobs_again();
            assert_eq!(labels(&f.screen.ui), blank(count), "{edge}: the {screen:?} list fits its view");
        }

        // The Setlist: count is slots, rows-view thousandths of a row; a grid row holds `columns` slots.
        shell::goto(S::Setlist);
        f.screen.frame();
        let list = f.screen.ui.global::<crate::SetlistState>();
        let across = if list.get_grid() { list.get_columns().max(1) } else { 1 } as usize;
        let rows_fit = (list.get_rows_view() / 1000).max(1) as usize;
        f.screen.ui.global::<crate::SetlistState>().set_count((rows_fit * across + 1) as i32);
        shell::knobs_again();
        assert_eq!(labels(&f.screen.ui), want, "{edge}: the Setlist is longer than its view");
        f.screen.ui.global::<crate::SetlistState>().set_count((rows_fit * across) as i32);
        shell::knobs_again();
        assert_eq!(labels(&f.screen.ui), blank(count), "{edge}: the Setlist fits its view");
        // A grid (4 x 3 here) holds `columns` slots a row: twelve fit, a thirteenth scrolls.
        let list = f.screen.ui.global::<crate::SetlistState>();
        list.set_grid(true);
        list.set_columns(4);
        list.set_rows(3);
        f.screen.frame();
        assert_eq!(f.screen.ui.global::<crate::SetlistState>().get_rows_view(), 3000, "{edge}: the grid's view is its three rows");
        f.screen.ui.global::<crate::SetlistState>().set_count(13);
        shell::knobs_again();
        assert_eq!(labels(&f.screen.ui), want, "{edge}: a grid of 13 is longer than its 12");
        f.screen.ui.global::<crate::SetlistState>().set_count(12);
        shell::knobs_again();
        assert_eq!(labels(&f.screen.ui), blank(count), "{edge}: a grid of 12 fits");
        f.screen.ui.global::<crate::SetlistState>().set_grid(false);

        // The Controls: total is the content's height in pixels, as area-height is.
        shell::goto(S::Controls);
        f.screen.frame();
        let area = f.screen.ui.global::<crate::ControlsState>().get_area_height();
        f.screen.ui.global::<crate::ControlsState>().set_total(area.ceil() as i32 + 1);
        shell::knobs_again();
        assert_eq!(labels(&f.screen.ui), want, "{edge}: the Controls list is longer than its view");
        f.screen.ui.global::<crate::ControlsState>().set_total(area.floor() as i32);
        shell::knobs_again();
        assert_eq!(labels(&f.screen.ui), blank(count), "{edge}: the Controls list fits its view");

        shell::goto(S::Params);
        shell::knobs_again();
        assert_eq!(labels(&f.screen.ui), blank(count), "{edge}: no plugin page is open");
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

// The parameter page with the bar at the FANTOM's size and scale, in the app's theme (issue #473's final picture).
#[test]
fn picture_of_a_parameter_page_with_the_bar() {
    let mut s = Screen::new();
    s.set_scale(1.55);
    super::app_theme(&s);
    s.ui.set_screen(7);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(1, "Test");
    p.reply(crate::params::Request::List, Ok(super::pages::param_list()));
    p.reply(crate::params::Request::Values, Ok(json!({"values": [{"param": 1, "value": 0.25}]})));
    p.shown();
    // The shell fills the bar from the page; here the page's labels are given to it by hand (the screen has no shell).
    let knobs = s.ui.global::<ScreenKnobs>();
    knobs.set_count(6);
    knobs.set_edge(KnobEdge::Bottom);
    knobs.set_labels(slint::ModelRc::from(p.knob_labels(6).into_iter().map(slint::SharedString::from).collect::<Vec<_>>().as_slice()));
    for _ in 0..3 {
        s.frame();
    }
    super::png_in(&std::env::var("OSCAIRN_SHOTS_DIR").unwrap_or_else(|_| "target/screens".into()), &s, "final-params");
}

// Pictures at the FANTOM size (1280x720) of the bar on the Library and on a plugin page, bottom and
// right, in target/screens as knobbar-library-{edge}.png and knobbar-plugin-{edge}.png.
#[test]
fn pictures_of_the_bar_at_the_fantom_size() {
    for edge in ["bottom", "right"] {
        let mut f = shell(&format!("pic-{edge}"), edge);

        // The Library: the list is longer than its view, so the first two knobs name the arrows.
        shell::goto(S::Library);
        f.screen.frame();
        let view = (f.screen.ui.global::<crate::PartState>().get_rows_view() / 1000).max(1);
        f.screen.ui.global::<crate::PartState>().set_total(view + 1);
        shell::knobs_again();
        f.screen.frame();
        png(&f.screen, &format!("knobbar-library-{edge}"));

        // A plugin page: the generated editor, the bar naming what its knobs would change.
        let mut p = super::plugin_layout::open(&mut f.screen, vec![super::plugin_layout::full()]);
        p.shown();
        f.screen.frame();
        png(&f.screen, &format!("knobbar-plugin-{edge}"));
    }
}