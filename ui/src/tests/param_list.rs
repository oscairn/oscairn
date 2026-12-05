// SPDX-License-Identifier: AGPL-3.0-or-later
//! The generated parameter page as a compact list (#509): a plugin without a layout file gets a row per parameter, its
//! name at the left and its value at the right, its groups' headings over their rows. The dial and the left knob (pane 0)
//! move a border cursor over the rows, the right knob (pane 1) changes the chosen row's value (a stepped one by its
//! steps, a continuous one by a hundredth of its range a step, faster as the panel's turns come faster); the arrow keys
//! do the same on a computer, and a tap chooses a row, a drag or a wheel over it changes it. At the FANTOM's 1280x720 at
//! 1.55 and a desktop window at 1; pictures of the FANTOM's in target/ui-shots/param-list.

use super::*;
use crate::params::Request;

/// A grouped plugin: two pages (Voice and Effects), Voice's parameters under the headings of their second-level modules.
fn grouped() -> serde_json::Value {
    let p = |id: u32, name: &str, module: &str, min: f64, max: f64, stepped: bool| {
        json!({"id": id, "name": name, "module": module, "minimum": min, "maximum": max, "defaultValue": min, "stepped": stepped, "flags": 0, "widget": "auto", "priority": 0, "group": 0})
    };
    json!({"parameters": [
        p(1, "Wave", "Voice/Oscillator", 0., 5., true),
        p(2, "Octave", "Voice/Oscillator", -2., 2., true),
        p(3, "Detune", "Voice/Oscillator", 0., 100., false),
        p(4, "Cutoff", "Voice/Filter", 0., 1., false),
        p(5, "Resonance", "Voice/Filter", 0., 1., false),
        p(6, "Key follow", "Voice/Filter", 0., 1., false),
        p(7, "Attack", "Voice/Envelope", 0., 10., false),
        p(8, "Decay", "Voice/Envelope", 0., 10., false),
        p(9, "Sustain", "Voice/Envelope", 0., 1., false),
        p(10, "Release", "Voice/Envelope", 0., 10., false),
        p(11, "Chorus", "Effects", 0., 1., true),
        p(12, "Mix", "Effects", 0., 1., false),
    ]})
}

/// FM's 1016 parameters, used only as a long list (FM itself ships a layout file).
fn fm_list() -> serde_json::Value {
    let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fm-0.6.7-params.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// The FANTOM-07's screen (1.55) and a desktop window (1).
const SIZES: [(&str, f32); 2] = [("fantom", 1.55), ("desktop", 1.)];

/// The page of `list` opened at 1280x720 at `scale`, every parameter at its minimum, the texts the numbers.
fn open(list: &serde_json::Value, scale: f32) -> (Screen, crate::params::Screen) {
    open_on(list, scale, false)
}

/// The same on a device whose primary input is `touch` (Theme.touch-primary, from the profile) or not.
fn open_on(list: &serde_json::Value, scale: f32, touch: bool) -> (Screen, crate::params::Screen) {
    fit_to_window();
    let mut s = Screen::new();
    app_theme(&s);
    s.ui.global::<crate::Theme>().set_touch_primary(touch);
    s.set_scale(scale);
    s.ui.set_screen(7);
    set_title(&s.ui, &["Keys", "Synth"]);
    s.frame();
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "Synth");
    p.shown();
    p.reply(Request::List, Ok(list.clone()));
    let values: Vec<serde_json::Value> = list["parameters"].as_array().unwrap().iter().map(|q| json!({"node": 2, "param": q["id"], "value": q["minimum"]})).collect();
    p.reply(Request::Values, Ok(json!({ "values": values })));
    answer(&mut p);
    s.frame();
    p.shown();
    answer(&mut p);
    s.frame();
    std::mem::take(&mut p.out);
    (s, p)
}

/// Answers the texts asked for with the value's number.
fn answer(p: &mut crate::params::Screen) {
    for _ in 0..40 {
        for (r, _, _) in std::mem::take(&mut p.out) {
            if let Request::Text(id, bits) = r {
                let v = f64::from_bits(bits);
                let text = if id == 1 { ["Sine", "Saw", "Square", "Triangle", "Noise", "Pulse"][v as usize].to_string() } else { format!("{}", (v * 1000.).round() / 1000.) };
                p.reply(Request::Text(id, bits), Ok(json!({"text": text})));
            }
        }
    }
}

fn act(s: &mut Screen, p: &mut crate::params::Screen, a: Action) {
    p.act(a);
    s.frame();
}

fn rows(s: &Screen) -> Vec<crate::GridTile> {
    s.ui.global::<crate::GridState>().get_tiles().iter().collect()
}

fn cursor(s: &Screen) -> Option<String> {
    rows(s).iter().find(|t| t.cursor).map(|t| t.name.to_string())
}

/// The params.set values sent since the last call, by parameter.
fn sets(p: &mut crate::params::Screen) -> Vec<(u64, f64)> {
    let mut out = vec![];
    for (_, m, a) in std::mem::take(&mut p.out) {
        if m == "params.set" {
            for v in a["values"].as_array().unwrap() {
                out.push((v["param"].as_u64().unwrap(), v["value"].as_f64().unwrap()));
            }
        }
    }
    out
}

fn shot(s: &Screen, name: &str) {
    png_of("target/ui-shots/param-list", &s.pixels, s.w, s.h, name);
}

// A row for each parameter, as wide as the area and as high as the theme's list row, one under another in the plugin's
// order, the groups' headings over their rows; the pages stay the shared tabs.
#[test]
fn a_page_without_a_layout_is_a_row_per_parameter_under_its_headings() {
    for (size, scale) in SIZES {
        let (s, _p) = open(&grouped(), scale);
        let g = s.ui.global::<crate::GridState>();
        let r = rows(&s);
        let names: Vec<String> = r.iter().map(|t| t.name.to_string()).collect();
        assert_eq!(names, ["Wave", "Octave", "Detune", "Cutoff", "Resonance", "Key follow", "Attack", "Decay", "Sustain", "Release"], "{size}: Voice's rows");
        let headings: Vec<String> = g.get_headings().iter().map(|h| h.text.to_string()).collect();
        assert_eq!(headings, ["Oscillator", "Filter", "Envelope"], "{size}: the groups are headings");
        let pages: Vec<String> = g.get_pages().iter().map(|x| x.to_string()).collect();
        assert_eq!(pages, ["Voice", "Effects"], "{size}: the pages");
        let touch = s.ui.global::<crate::Theme>().get_list_row();
        let width = g.get_view_width();
        for t in &r {
            assert_eq!((t.x, t.h), (0., touch), "{size}: {} is a list row", t.name);
            assert!(t.w >= width - 40. && t.w <= width, "{size}: {} is as wide as the area ({} of {width})", t.name, t.w);
        }
        assert!(r.windows(2).all(|w| w[1].y > w[0].y), "{size}: one under another");
        let wave = &r[0];
        assert!(wave.value == "Sine" && !wave.cursor, "{size}: the value at the right, no cursor at rest");
        if size == "fantom" {
            shot(&s, "grouped-fantom");
        }
    }
}

// The dial and the left knob move the cursor over the rows (the headings are passed); neither changes a value.
#[test]
fn the_dial_and_the_left_knob_move_the_cursor_over_the_rows() {
    for (size, scale) in SIZES {
        let (mut s, mut p) = open(&grouped(), scale);
        act(&mut s, &mut p, Action::Move { pane: None, by: 1 });
        assert_eq!(cursor(&s).as_deref(), Some("Wave"), "{size}: the first move shows the cursor on the first row");
        act(&mut s, &mut p, Action::Move { pane: None, by: 3 });
        assert_eq!(cursor(&s).as_deref(), Some("Cutoff"), "{size}: the dial passes the Filter heading");
        act(&mut s, &mut p, Action::Move { pane: Some(0), by: 3 });
        assert_eq!(cursor(&s).as_deref(), Some("Attack"), "{size}: the left knob moves the same cursor");
        act(&mut s, &mut p, Action::Move { pane: Some(0), by: -1 });
        assert_eq!(cursor(&s).as_deref(), Some("Key follow"), "{size}: and back");
        act(&mut s, &mut p, Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(cursor(&s).as_deref(), Some("Attack"), "{size}: the down key too");
        assert_eq!(sets(&mut p), [], "{size}: moving changes nothing");
        if size == "fantom" {
            shot(&s, "cursor-fantom");
        }
    }
}

// The right knob changes the chosen row's value and leaves the cursor where it is: a stepped parameter by its steps, a
// continuous one by a hundredth of its range a step (a fast turn arrives as more steps at once: the panel's acceleration).
// Each edit is in a gesture, which ends when the cursor leaves the row.
#[test]
fn the_right_knob_changes_the_rows_value_stepped_by_steps_continuous_smoothly() {
    for (size, scale) in SIZES {
        let (mut s, mut p) = open(&grouped(), scale);
        act(&mut s, &mut p, Action::Move { pane: None, by: 1 }); // Wave
        act(&mut s, &mut p, Action::Move { pane: Some(1), by: 1 });
        assert_eq!(cursor(&s).as_deref(), Some("Wave"), "{size}: the right knob does not move the cursor");
        assert_eq!(sets(&mut p), [(1, 1.)], "{size}: the first turn steps Wave");
        p.act(Action::Move { pane: Some(1), by: 1 });
        let out: Vec<(&str, serde_json::Value)> = p.out.iter().map(|o| (o.1, o.2.clone())).collect();
        assert!(!out.iter().any(|o| o.0 == "params.gesture"), "{size}: one gesture for the turns on one row");
        assert_eq!(sets(&mut p), [(1, 2.)], "{size}: a stepped parameter steps by one");
        act(&mut s, &mut p, Action::Move { pane: Some(1), by: 4 });
        assert_eq!(sets(&mut p), [(1, 5.)], "{size}: and stops at its maximum");
        assert_eq!(rows(&s)[0].value, "Pulse", "{size}: the row shows the new value, the plugin's text");
        // On to Detune, a continuous 0 to 100: a hundredth of its range a step.
        p.act(Action::Move { pane: None, by: 2 });
        let ended: Vec<serde_json::Value> = std::mem::take(&mut p.out).into_iter().filter(|o| o.1 == "params.gesture").map(|o| o.2).collect();
        assert_eq!(ended, [json!({"node": 2, "param": 1, "begin": false})], "{size}: leaving the row ends its gesture");
        s.frame();
        assert_eq!(cursor(&s).as_deref(), Some("Detune"));
        p.act(Action::Move { pane: Some(1), by: 1 });
        let out: Vec<serde_json::Value> = p.out.iter().filter(|o| o.1 == "params.gesture").map(|o| o.2.clone()).collect();
        assert_eq!(out, [json!({"node": 2, "param": 3, "begin": true})], "{size}: a gesture begins on the new row");
        assert_eq!(sets(&mut p), [(3, 1.)], "{size}: one step of a continuous parameter is a hundredth of its range");
        p.act(Action::Move { pane: Some(1), by: 4 });
        assert_eq!(sets(&mut p), [(3, 5.)], "{size}: four steps at once (a fast turn) move four times as far");
        p.act(Action::Move { pane: Some(1), by: -2 });
        assert_eq!(sets(&mut p), [(3, 3.)], "{size}: and back");
        // The right key does what the right knob does.
        p.act(Action::Arrow { dx: 1, dy: 0 });
        assert_eq!(sets(&mut p), [(3, 4.)], "{size}: the right key");
        s.frame();
        if size == "fantom" {
            shot(&s, "edited-fantom");
        }
    }
}

// The cursor stays on a shown row when the dial runs past the bottom of the view: the view follows it down a plugin of
// over a thousand parameters (FM's), the cursor's row wholly in view each step, and it stops at the last row.
#[test]
fn the_cursor_stays_in_view_down_a_long_list() {
    for (size, scale) in SIZES {
        let (mut s, mut p) = open(&fm_list(), scale);
        let ui = s.ui.clone_strong();
        let g = ui.global::<crate::GridState>();
        // Controllers: FM's longest page.
        let page = g.get_pages().iter().position(|x| x == "Controllers").expect("a Controllers page");
        p.show_page(page as i32);
        s.frame();
        let count = rows(&s).len();
        assert!(count > 40, "{size}: a long page ({count} rows)");
        let view = g.get_view_height();
        act(&mut s, &mut p, Action::Move { pane: None, by: 1 });
        for k in 1..60 {
            act(&mut s, &mut p, Action::Move { pane: None, by: 1 });
            let r = rows(&s);
            let at = r.iter().position(|t| t.cursor).expect("a cursor");
            assert_eq!(at, k, "{size}: the cursor on row {k}");
            let (top, bottom) = (r[at].y - g.get_scroll(), r[at].y + r[at].h - g.get_scroll());
            assert!(top >= -0.5 && bottom <= view + 0.5, "{size}: row {k} wholly in view ({top}..{bottom} of {view})");
        }
        assert!(g.get_scroll() > 0., "{size}: the view scrolled");
        if size == "fantom" {
            shot(&s, "long-fantom");
        }
        act(&mut s, &mut p, Action::Move { pane: None, by: 100_000 });
        let r = rows(&s);
        assert!(r.last().unwrap().cursor, "{size}: the dial stops at the last row");
        assert!((g.get_scroll() - (g.get_content() - view)).abs() < 0.5, "{size}: the last row's foot at the view's foot");
        if size == "fantom" {
            shot(&s, "long-end-fantom");
        }
    }
}

// By touch or a mouse: a tap chooses a row and changes nothing (a switch does not flip, a list does not open), a drag on
// it changes it, a wheel over it steps it.
#[test]
fn a_tap_chooses_a_row_and_a_drag_or_a_wheel_changes_it() {
    for (size, scale) in SIZES {
        let (mut s, mut p) = open(&grouped(), scale);
        let ui = s.ui.clone_strong();
        let g = ui.global::<crate::GridState>();
        p.tap(0, -1);
        s.frame();
        assert_eq!(cursor(&s).as_deref(), Some("Wave"), "{size}: the tapped row has the cursor");
        assert!(!g.get_list_open(), "{size}: no dropdown opens");
        assert_eq!(sets(&mut p), [], "{size}: a tap changes nothing");
        p.grab(3, 0);
        p.drag(3, 0, 0.5);
        p.release(3);
        assert_eq!(sets(&mut p), [(4, 0.5)], "{size}: a drag sets Cutoff");
        s.frame();
        assert_eq!(cursor(&s).as_deref(), Some("Cutoff"), "{size}: the dragged row has the cursor");
        p.wheel(1, 1);
        assert_eq!(sets(&mut p), [(2, -1.)], "{size}: a wheel steps Octave");
        s.frame();
        assert_eq!(cursor(&s).as_deref(), Some("Octave"), "{size}: the wheeled row has the cursor");
    }
}

// The list's rows are the theme's compact list row, not a touch target: at the FANTOM's size about twice the rows are in
// view as with touch-target rows, the cursor stays in view to the end, and a value shows the plugin's own text ("Saw"),
// as the plugin answered it, not its number.
#[test]
fn the_rows_are_compact_and_values_show_the_plugins_text() {
    let (mut s, mut p) = open(&grouped(), 1.55);
    let ui = s.ui.clone_strong();
    let t = ui.global::<crate::Theme>();
    let (row, touch, gap) = (t.get_list_row(), t.get_touch(), t.get_list_gap());
    assert!(row >= t.get_body(), "the row holds the body text ({row} for {})", t.get_body());
    act(&mut s, &mut p, Action::Move { pane: None, by: 1 });
    act(&mut s, &mut p, Action::Move { pane: Some(1), by: 1 });
    answer(&mut p);
    s.frame();
    assert_eq!(rows(&s)[0].value, "Saw", "the value is the plugin's text");
    shot(&s, "dense-grouped-fantom");
    let (mut s, mut p) = open(&fm_list(), 1.55);
    let ui = s.ui.clone_strong();
    let g = ui.global::<crate::GridState>();
    let page = g.get_pages().iter().position(|x| x == "Controllers").expect("a Controllers page");
    p.show_page(page as i32);
    s.frame();
    let view = g.get_view_height();
    let (before, after) = (((view + gap) / (touch + gap)).floor(), ((view + gap) / (row + gap)).floor());
    eprintln!("param list at FANTOM size: row {touch} -> {row}, rows in view {before} -> {after} (view {view})");
    assert!(after >= 1.7 * before, "about twice the rows in view ({before} to {after})");
    act(&mut s, &mut p, Action::Move { pane: None, by: 1 });
    shot(&s, "dense-long-fantom");
    for k in 1..80 {
        act(&mut s, &mut p, Action::Move { pane: None, by: 1 });
        let r = rows(&s);
        let at = r.iter().position(|t| t.cursor).expect("a cursor");
        let (top, bottom) = (r[at].y - g.get_scroll(), r[at].y + r[at].h - g.get_scroll());
        assert!(at == k && top >= -0.5 && bottom <= view + 0.5, "row {k} wholly in view ({top}..{bottom} of {view})");
    }
    act(&mut s, &mut p, Action::Move { pane: None, by: 100_000 });
    assert!(rows(&s).last().unwrap().cursor, "the dial stops at the last row, in view");
    shot(&s, "dense-long-end-fantom");
}

// A touch-primary device (a profile with a touch screen and no knobs) keeps touch-target rows.
#[test]
fn a_touch_primary_device_keeps_touch_target_rows() {
    let (s, _p) = open_on(&grouped(), 1.55, true);
    let t = s.ui.global::<crate::Theme>();
    assert_eq!(t.get_list_row(), t.get_touch());
    assert!(rows(&s).iter().all(|r| r.h == t.get_touch()), "rows are a touch target high");
    let (s, _p) = open_on(&grouped(), 1.55, false);
    assert!(rows(&s).iter().all(|r| r.h < s.ui.global::<crate::Theme>().get_touch()), "compact rows on the FANTOM's profile");
}

// A rail's selected tab reaches a margin past the rail's edge (slint/theme.slint Rail's `reach`), so the content leaves
// the theme's margin after the rails as well: the list starts a margin to the right of the rail, not on it (#430). The
// gap is measured in the drawn pixels between the rail's fill and the content, at the FANTOM's size and at 1.
#[test]
fn the_content_starts_a_margin_after_the_rail() {
    for (size, scale) in SIZES {
        let (s, _p) = open(&grouped(), scale);
        let t = s.ui.global::<crate::Theme>();
        let bg = t.get_background();
        let tab = t.get_tab_on();
        // A row inside the first tab, below the bar, the content's margin and the first heading.
        let y = ((t.get_bar_height() + t.get_margin() + 28. + t.get_list_row() * 0.5) * scale).round() as usize;
        let at = |x: usize| {
            let p = s.pixels[y * s.w + x];
            (p.r, p.g, p.b) == (bg.red(), bg.green(), bg.blue())
        };
        let ink = |x: usize| {
            let p = s.pixels[y * s.w + x];
            (p.r, p.g, p.b) == (tab.red(), tab.green(), tab.blue())
        };
        // The rail's fill ends at the selected tab's reach; the content starts after the background that follows it.
        let rail = (0..s.w).rev().find(|&x| ink(x)).unwrap_or(0);
        let gap = (rail + 1..s.w).take_while(|&x| at(x)).count();
        let want = t.get_margin() * scale;
        assert!(gap as f32 >= want - 2., "{size}: the rail's fill ends at {rail} and the content starts at {}, a gap of {gap} px, want at least {want:.1}", rail + 1 + gap);
        if size == "fantom" {
            shot(&s, "tabgap-fantom");
        }
    }
}
