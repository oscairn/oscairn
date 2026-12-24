// SPDX-License-Identifier: AGPL-3.0-or-later
//! The bar of what the device's screen knobs do (issue #473): the profile's `screenKnobs` says how
//! many knobs the device has beside the screen and which edge the bar sits on, and the screen shown
//! fills it — the first and the last knob say what they move over (the panel maps' panes 0 and 1), a parameter
//! page and Play's row the name and the live value each knob would change, and nothing above a knob with nothing to do.

use super::*;
use crate::nav::Action;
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

/// The first and the last knob's label, with nothing above the rest.
fn ends(first: &str, last: &str, count: usize) -> Vec<String> {
    let mut want = blank(count);
    want[0] = first.into();
    want[count - 1] = last.into();
    want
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

/// The bar of the shell at a placement, after it is filled again.
fn placed(f: &Fixture, count: i32, edge: KnobEdge) -> Vec<String> {
    let knobs = f.screen.ui.global::<ScreenKnobs>();
    knobs.set_count(count);
    knobs.set_edge(edge);
    shell::knobs_again();
    labels(&f.screen.ui)
}

/// `want` at the ends of the bar and nothing between them, at both placements.
fn says(f: &Fixture, want: [&str; 2], what: &str) {
    for (count, edge) in [(4, KnobEdge::Right), (6, KnobEdge::Bottom)] {
        assert_eq!(placed(f, count, edge), ends(want[0], want[1], count as usize), "{what}, {count} knobs");
    }
}

fn play(name: &str) -> Fixture {
    let mut graph = super::play_graph();
    graph["controls"] = json!([{"id": 20, "name": "Super", "part": 0, "value": 0.5}, {"id": 21, "name": "Swell", "part": 0, "value": 0.25}]);
    super::bar::play_on_the_shell(name, json!({"id": "p1", "name": "Grand", "unsaved": false}), graph)
}

// Each screen says what the first and the last knob move over there, and nothing above the others: up and down a list,
// along and down the rows, the panel beside a list where it is longer than its view, nothing where there is nothing.
#[test]
fn each_screen_names_what_its_knobs_do_at_both_placements() {
    let f = play("knobbar-screens");
    for (screen, want) in [
        (S::Home, ["↔", "↔"]),
        (S::Setlist, ["↔", ""]), // no setlist is open: only the bar over it moves
        (S::Part, ["", ""]),     // no part is chosen
        (S::Chain, ["↕", ""]),
        (S::Parts, ["↔", "↕"]),
        (S::Mixer, ["↔", "↕"]),
        (S::Controls, ["↔", "↕"]),
        (S::Panel, ["↕", ""]),
        (S::Routing, ["↔", "↕"]),
        (S::Library, ["↕", "↕"]),
        (S::Settings, ["↕", ""]),
        (S::Recorder, ["", ""]),
        (S::Params, ["", ""]),
    ] {
        shell::goto(screen);
        says(&f, want, &format!("{screen:?}"));
    }
}

// The label is what the knob does now: a value being changed is what it turns, and the panel beside a list has the last
// knob only when it is longer than its view.
#[test]
fn a_knobs_label_follows_what_it_does() {
    let mut f = play("knobbar-follows");
    shell::goto(S::Mixer);
    f.screen.frame();
    shell::act(Action::Move { pane: Some(0), by: 1 });
    says(&f, ["↔", "↕"], "the cursor on a strip");
    shell::act(Action::Confirm(None));
    says(&f, ["Value", ""], "its level being changed");

    let mut b = crate::browser::Browser::detached();
    assert_eq!(b.knobs(), ["", ""], "an empty list");
    b.info_cursor = crate::nav::Cursor::new(5, 5);
    assert_eq!(b.knobs()[1], "", "the panel fits");
    b.info_cursor = crate::nav::Cursor::new(6, 5);
    assert_eq!(b.knobs()[1], "Info", "the panel is longer than its view");
    b.editing = true;
    assert_eq!(b.knobs()[0], "Value");
}

// The top bar's cursor takes both knobs along it, whatever the screen.
#[test]
fn the_top_bars_cursor_names_both_knobs() {
    let f = play("knobbar-bar");
    shell::goto(S::Parts);
    says(&f, ["↔", "↕"], "the rows");
    shell::key("\t");
    says(&f, ["↔", "↔"], "the top bar");
}

// Play's row names what each knob plays with its value, a knob that plays nothing blank; a window opened over it says what
// the first and the last do in it, and the engine is told they navigate, while the others play on.
#[test]
fn plays_row_names_its_knobs_and_a_window_over_it_its_own() {
    let f = play("knobbar-play");
    let row = ["Super 50%", "Swell 25%", "", "", "", ""];
    assert_eq!(placed(&f, 6, KnobEdge::Bottom), row);
    assert_eq!(placed(&f, 4, KnobEdge::Right), row[..4]);
    shell::set_text_on_screen(false);
    let (ui, back) = (&f.screen.ui, || shell::act(Action::Cancel(None)));
    let over = |first: &str, last: &str| {
        assert_eq!(placed(&f, 6, KnobEdge::Bottom), [first, "Swell 25%", "", "", "", last]);
        assert_eq!(placed(&f, 4, KnobEdge::Right), [first, "Swell 25%", "", last]);
    };
    ui.global::<Bar>().invoke_more_tapped();
    over("↕", "↕");
    back();
    shell::ask("Delete Grand?", "", &["Delete", "Cancel"]);
    over("↕", "↕");
    back();
    ui.global::<Bar>().invoke_tempo_tapped();
    over("Tempo", "Fine");
    back();
    ui.global::<Bar>().invoke_apps_tapped();
    over("↕", "↔");
    back();
    shell::prompt("Rename Grand", "Grand");
    over("Keys", "Caret");
    back();
    assert_eq!(placed(&f, 6, KnobEdge::Bottom), row, "all closed: the row again");
}

// The on-screen piano has the octave on the first knob and its keys on the last.
#[test]
fn the_piano_names_its_knobs() {
    let f = play("knobbar-piano");
    shell::goto(S::Parts);
    shell::open_piano("");
    says(&f, ["Octave", "Keys"], "the piano");
}

// The generated list on the shell: the first knob moves down its rows and the last changes the row's value; the ones
// between play the parameters in their places. A row's value being changed takes both.
#[test]
fn the_generated_list_keeps_its_ends_for_the_rows() {
    let mut f = play("knobbar-list");
    shell::with_app(0, |a| {
        a.on_params(|p| {
            p.open(1, "Test");
            p.reply(crate::params::Request::List, Ok(super::pages::param_list()));
            p.reply(crate::params::Request::Values, Ok(json!({"values": [{"param": 1, "value": 0.25}]})));
        })
    });
    shell::goto(S::Params);
    f.screen.frame();
    let all = placed(&f, 6, KnobEdge::Bottom);
    assert_eq!((all[0].as_str(), all[5].as_str()), ("↕", "Value"));
    assert!(all[1].starts_with("Cutoff"), "the second knob plays the second parameter: {all:?}");
    let four = placed(&f, 4, KnobEdge::Right);
    assert_eq!((four[0].as_str(), &four[1], four[3].as_str()), ("↕", &all[1], "Value"));
}

// A layout file names the page's knobs itself: those and no others, in its order, by its labels; a page without its own
// has the page's parameters, and so does a search.
#[test]
fn a_layout_file_names_its_pages_knobs() {
    let mut s = Screen::new();
    let mut file: serde_json::Value = serde_json::from_str(&super::plugin_layout::full()).unwrap();
    file["version"] = json!(2);
    let of = |module: &str, field: &str, index: u32| json!({"module": module, "field": field, "index": index});
    file["pages"][0]["knobs"] = json!([{"parameter": of("OP2", "ratio", 2), "label": "Bright"}, {"parameter": of("Master", "", 0)}]);
    let mut p = super::plugin_layout::open(&mut s, vec![file.to_string()]);
    assert_eq!(p.knob_labels(4), ["Bright", "Volume", "", ""], "the file's label, else the parameter's name, and nothing past the list");
    let played = |p: &mut crate::params::Screen| -> Vec<serde_json::Value> {
        let view = std::mem::take(&mut p.out).into_iter().rfind(|o| o.1 == "controllers.view").expect("the page is published");
        view.2["screen"]["params"].as_array().unwrap().clone()
    };
    p.act(Action::Page(1));
    assert_eq!(played(&mut p).len(), 4, "the next page has its own four");
    assert!(p.knob_labels(4).iter().all(|l| !l.is_empty() && !l.starts_with("Bright")));
    p.act(Action::Page(-1));
    assert_eq!(played(&mut p).len(), 2, "the engine plays the two the file names");
    p.entered("ratio");
    assert!(p.knob_labels(1)[0].starts_with("Ratio"), "a search has its own: {:?}", p.knob_labels(4));
}

// A nested page has the knobs its own page names, not its neighbor's.
#[test]
fn a_nested_page_has_its_own_knobs() {
    let mut s = Screen::new();
    let leaf = |id: u32, label: &str| json!({"id": label, "title": label, "elements": [{"element": "knob", "parameter": {"id": id}}], "knobs": [{"parameter": {"id": id}, "label": label}]});
    let file = json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 300, "height": 200}}, "pages": [{"id": "p", "title": "P", "pages": [leaf(1, "One"), leaf(3, "Three")]}]});
    let mut p = super::plugin_layout::open(&mut s, vec![file.to_string()]);
    assert_eq!(p.knob_labels(2), ["One", ""]);
    p.act(Action::Page(1));
    assert_eq!(p.knob_labels(2), ["Three", ""]);
}

// Part Edit's column has both knobs along its tiles while it has the cursor.
#[test]
fn part_edits_column_names_both_knobs() {
    let f = play("knobbar-edit");
    shell::act(Action::Move { pane: Some(1), by: 1 });
    shell::act(Action::Confirm(Some(1))); // the part opens, the cursor in its page
    shell::act(Action::Cancel(None));
    assert!(f.screen.ui.global::<crate::EditState>().get_column_focus());
    says(&f, ["↕", "↕"], "the column");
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

        // The Library: the first knob the sidebar, the last the list.
        shell::goto(S::Library);
        f.screen.frame();
        png(&f.screen, &format!("knobbar-library-{edge}"));

        // A plugin page from its layout file: what each knob would change.
        shell::with_app(0, |a| {
            a.on_params(|p| {
                p.open(2, "FM");
                p.set_layouts(vec![super::plugin_layout::full()]);
                p.reply(crate::params::Request::List, Ok(super::plugin_layout::list()));
                p.reply(crate::params::Request::Values, Ok(json!({"values": [{"node": 2, "param": 2, "value": 1.0}]})));
            })
        });
        shell::goto(S::Params);
        for _ in 0..3 {
            f.screen.frame();
        }
        shell::knobs_again();
        assert!(labels(&f.screen.ui)[0].starts_with("Volume"), "{edge}: {:?}", labels(&f.screen.ui));
        f.screen.frame();
        png(&f.screen, &format!("knobbar-plugin-{edge}"));
    }
}

// The FANTOM-07 at its scale: Play's row, the tempo popup over it and the Library, in target/screens as knobbar-fantom-*.png.
#[test]
fn pictures_of_the_bar_at_the_fantoms_scale() {
    let mut f = play("knobbar-pictures");
    super::app_theme(&f.screen);
    f.screen.set_scale(1.55);
    let ui = f.screen.ui.clone_strong();
    let mut picture = |name: &str| {
        for _ in 0..3 {
            f.screen.frame();
        }
        png(&f.screen, &format!("knobbar-fantom-{name}"));
    };
    picture("play");
    ui.global::<Bar>().invoke_tempo_tapped();
    picture("tempo");
    shell::act(Action::Cancel(None));
    shell::goto(S::Library);
    picture("library");
}
