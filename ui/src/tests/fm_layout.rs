// SPDX-License-Identifier: AGPL-3.0-or-later
//! The FM plugin's own layout (oscairn/fm `Layouts/fm.json`, issue #431) drawn against the plugin's real parameter list,
//! at the FANTOM-07's window and scale (1280x720 at 1.55, the oscairn-block theme), with a patch that has levels and
//! envelopes of its own. The fixtures are recorded, so the test needs no network and no plugin:
//! `ui/tests/fixtures/fm-0.6.7-params.json` is FM 0.6.7's `params.list` (with its `oscairn.ui` hints: views, fields,
//! indexes, the algorithm table), `fm-layout.json` and `fm-layout-compact.json` are copies of the plugin's layout files.
//! The pictures are saved to target/screens (fm-layout-fantom-op1.png, -op3.png).

use super::bar::play_on_the_shell;
use super::*;
use crate::params::Request;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn tiles(s: &Screen) -> Vec<crate::GridTile> {
    s.ui.global::<crate::GridState>().get_tiles().iter().collect()
}

/// The pixels the edited mark adds to a marked tile: the frame as it is, then the same frame with the mark made the
/// background color (through the theme's own token, as a theme that restyles it would), and the count of what changed.
/// The accent also colors knobs, sliders and the cursor, so a count of the accent color would need the mark's own box,
/// which the grid does not report; the difference is the mark's own pixels and nothing else.
fn marks(s: &mut Screen) -> usize {
    let marked = s.pixels.clone();
    let was = s.ui.global::<crate::Theme>().get_edited_mark();
    s.ui.global::<crate::Theme>().set_edited_mark(s.ui.global::<crate::Theme>().get_background());
    s.frame();
    let n = marked.iter().zip(s.pixels.iter()).filter(|(a, b)| a != b).count();
    s.ui.global::<crate::Theme>().set_edited_mark(was);
    s.frame();
    n
}

/// The pixels tile `row` draws only because of `edit`'s field, as the box around them (left, top, right, bottom, all
/// inclusive) and whether each pixel of the screen is one: the frame with the field as it is against the frame without.
fn drawn_by(s: &mut Screen, row: usize, edit: impl Fn(&mut crate::GridTile)) -> ((usize, usize, usize, usize), Vec<bool>) {
    let model = s.ui.global::<crate::GridState>().get_tiles();
    let with = s.pixels.clone();
    let was = model.row_data(row).unwrap();
    let mut without = was.clone();
    edit(&mut without);
    model.set_row_data(row, without);
    s.frame();
    let drawn: Vec<bool> = with.iter().zip(s.pixels.iter()).map(|(a, b)| a != b).collect();
    model.set_row_data(row, was);
    s.frame();
    let at = || drawn.iter().enumerate().filter(|(_, d)| **d).map(|(i, _)| (i % s.w, i / s.w));
    let (left, right) = (at().map(|p| p.0).min().expect("something drawn"), at().map(|p| p.0).max().unwrap());
    ((left, at().map(|p| p.1).min().unwrap(), right, at().map(|p| p.1).max().unwrap()), drawn)
}

/// The FM layout opened at `scale` with every parameter at the default the plugin reported: the pages, the tiles of the
/// first page with any (Voice), and the screen shown once.
fn open_at(scale: f32) -> (Screen, crate::params::Screen) {
    fit_to_window();
    let list: serde_json::Value = serde_json::from_str(&fixture("fm-0.6.7-params.json")).unwrap();
    let mut s = Screen::new();
    s.ui.set_screen(7);
    app_theme(&s);
    theme::apply(&s.ui, &theme::chosen(&theme::Places::default(), "oscairn-block", ""));
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "FM");
    p.set_layouts(vec![fixture("fm-layout-compact.json"), fixture("fm-layout.json")]);
    p.shown();
    std::mem::take(&mut p.out);
    p.reply(Request::List, Ok(list.clone()));
    let values: Vec<serde_json::Value> = list["parameters"].as_array().unwrap().iter().map(|q| json!({"node": 2, "param": q["id"], "value": q["defaultValue"]})).collect();
    p.reply(Request::Values, Ok(json!({"values": values})));
    s.set_scale(scale);
    s.frame();
    p.shown();
    s.frame();
    // The first page is the view alone (its Page keys step the operators): the Voice page is the first with tiles.
    p.show_page(1);
    s.frame();
    std::mem::take(&mut p.out);
    (s, p)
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

/// The dial walked onto the tile `name` (the first move shows the first tile).
fn walk(s: &mut Screen, p: &mut crate::params::Screen, name: &str) {
    for _ in 0..64 {
        if tiles(s).iter().any(|t| t.cursor && t.name == name) {
            return;
        }
        p.act(Action::Move { pane: None, by: 1 });
        s.frame();
    }
    panic!("no tile {name}: {:?}", tiles(s).iter().map(|t| t.name.to_string()).collect::<Vec<_>>());
}


// A tile whose value differs from the default the plugin reported carries one marker; an edit back clears it, and Reset
// (Backspace) puts the tile back at the default through the same `params.set` an edit sends. A tile at its default is
// not marked. At the FANTOM's 1280x720 at 1.55 and a desktop window at 1.
#[test]
fn a_layout_tile_shows_one_marker_while_its_value_differs_from_its_default() {
    for (size, scale) in [("fantom", 1.55), ("desktop", 1.)] {
        let (mut s, mut p) = open_at(scale);
        let at = |s: &Screen, name: &str| tiles(s).iter().position(|t| t.name == name).unwrap_or_else(|| panic!("{size}: no tile {name}: {:?}", tiles(s).iter().map(|t| t.name.to_string()).collect::<Vec<_>>()));
        assert!(tiles(&s).iter().all(|t| !t.default), "{size}: every value is at its default, no marker");
        assert_eq!(marks(&mut s), 0, "{size}: nothing drawn");
        // Speed (id 23, 0 to 99, default 30): the dial onto it, a press, one step of the dial away.
        let row = at(&s, "Speed") as i32;
        walk(&mut s, &mut p, "Speed");
        p.act(Action::Confirm(None));
        p.act(Action::Move { pane: None, by: 1 });
        p.act(Action::Confirm(None));
        s.frame();
        assert!(tiles(&s)[row as usize].default, "{size}: one marker, on the tile whose value moved");
        assert!(marks(&mut s) > 0, "{size}: and the screen draws it");
        assert_eq!(sets(&mut p), [(23, 31.)], "{size}: the edit is the one the tile shows");
        if size == "fantom" {
            png(&s, "param-tile-default-fantom");
        }
        // Back at the default: the marker clears.
        p.act(Action::Confirm(None));
        p.act(Action::Move { pane: None, by: -1 });
        p.act(Action::Confirm(None));
        s.frame();
        assert!(tiles(&s).iter().all(|t| !t.default), "{size}: the marker clears at the default");
        assert_eq!(marks(&mut s), 0, "{size}: and nothing is drawn");
        assert_eq!(sets(&mut p), [(23, 30.)], "{size}: the edit back is the default");
        // Away again, then Reset puts the tile back at its default, through the same request an edit sends.
        p.act(Action::Confirm(None));
        p.act(Action::Move { pane: None, by: 4 });
        p.act(Action::Confirm(None));
        assert_eq!(sets(&mut p), [(23, 34.)], "{size}: away from the default again");
        assert!(tiles(&s)[row as usize].default, "{size}: marked away from the default");
        p.act(Action::Reset);
        s.frame();
        assert_eq!(sets(&mut p), [(23, 30.)], "{size}: Reset sends the default the list reported");
        assert!(tiles(&s).iter().all(|t| !t.default), "{size}: and the marker clears");
        assert_eq!(marks(&mut s), 0, "{size}: and nothing is drawn");
        // A tile already at its default: Reset sends nothing.
        p.act(Action::Reset);
        assert!(sets(&mut p).is_empty(), "{size}: nothing to reset");
    }
}

// A range's tile is marked when either of its two parameters differs from its default: the real FM list with one
// parameter declared a range (`widget` "range", `rangeHigh`), drawn in a table, whose column leaves the control to the
// parameter. Only the second end moved: the tile is marked, and Reset sends that end's default alone.
#[test]
fn a_range_tile_is_marked_when_only_its_second_parameter_moved() {
    let mut list: serde_json::Value = serde_json::from_str(&fixture("fm-0.6.7-params.json")).unwrap();
    let low = list["parameters"].as_array_mut().unwrap().iter_mut().find(|q| q["id"] == 101).unwrap();
    low["widget"] = json!("range");
    low["rangeHigh"] = json!(102);
    let text = json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": "full", "min": {"width": 100, "height": 50}},
        "pages": [{"id": "p", "title": "P", "elements": [{"element": "table", "id": "t", "label": "T", "rows": 1,
            "columns": [{"label": "Cutoff", "parameter": {"id": 101}}]}]}]})
    .to_string();
    fit_to_window();
    let mut s = Screen::new();
    s.ui.set_screen(7);
    app_theme(&s);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "FM");
    p.set_layouts(vec![text]);
    p.shown();
    std::mem::take(&mut p.out);
    p.reply(Request::List, Ok(list.clone()));
    let values: Vec<serde_json::Value> = list["parameters"].as_array().unwrap().iter().map(|q| json!({"node": 2, "param": q["id"], "value": q["defaultValue"]})).collect();
    p.reply(Request::Values, Ok(json!({"values": values})));
    s.frame();
    p.shown();
    s.frame();
    let all = tiles(&s);
    assert_eq!(all.len(), 1, "one tile: the table's column");
    assert_eq!(all[0].kind, 5, "a range");
    assert!(!all[0].default, "at both defaults the tile is not marked");
    assert_eq!(marks(&mut s), 0, "nothing drawn");
    p.act(Action::Move { pane: None, by: 1 });
    // Only the second end moved (id 102, -64 to 63, default 0): the tile is marked.
    p.changed(&json!({"changes": [{"node": 2, "param": 102, "kind": "value", "value": 1.0}]}));
    p.settle();
    s.frame();
    assert!(tiles(&s)[0].default, "only the second end moved: the tile is marked");
    assert!(marks(&mut s) > 0, "and the screen draws it");
    // Reset sends the second end's default alone, and the marker clears.
    p.act(Action::Reset);
    s.frame();
    assert_eq!(sets(&mut p), [(102, 0.)], "Reset sends the moved end's default");
    assert!(!tiles(&s)[0].default, "and the marker clears");
    assert_eq!(marks(&mut s), 0, "and nothing is drawn");
}

// A read-only parameter's tile is marked while its value differs from the default, but Reset sends nothing: the plugin
// owns that value. The real FM list with one parameter marked read-only (`flags` 8), drawn by a layout element.
#[test]
fn a_read_only_tile_is_marked_but_reset_sends_nothing() {
    let mut list: serde_json::Value = serde_json::from_str(&fixture("fm-0.6.7-params.json")).unwrap();
    let param = list["parameters"].as_array_mut().unwrap().iter_mut().find(|q| q["id"] == 103).unwrap();
    param["flags"] = json!(8);
    let text = json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": "full", "min": {"width": 100, "height": 50}},
        "pages": [{"id": "p", "title": "P", "elements": [{"element": "knob", "label": "Resonance", "parameter": {"id": 103}}]}]})
    .to_string();
    fit_to_window();
    let mut s = Screen::new();
    s.ui.set_screen(7);
    app_theme(&s);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "FM");
    p.set_layouts(vec![text]);
    p.shown();
    std::mem::take(&mut p.out);
    p.reply(Request::List, Ok(list.clone()));
    let values: Vec<serde_json::Value> = list["parameters"].as_array().unwrap().iter().map(|q| json!({"node": 2, "param": q["id"], "value": q["defaultValue"]})).collect();
    p.reply(Request::Values, Ok(json!({"values": values})));
    s.frame();
    p.shown();
    s.frame();
    assert_eq!(tiles(&s).len(), 1, "one tile");
    assert_eq!(tiles(&s)[0].kind, 6, "a read-only parameter is a value");
    assert!(!tiles(&s)[0].default, "at its default the tile is not marked");
    p.changed(&json!({"changes": [{"node": 2, "param": 103, "kind": "value", "value": 20.0}]}));
    p.settle();
    s.frame();
    assert!(tiles(&s)[0].default, "the value differs: the tile is marked");
    assert!(marks(&mut s) > 0, "and the screen draws it");
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Reset);
    s.frame();
    assert!(sets(&mut p).is_empty(), "Reset sends nothing for a read-only parameter");
    assert!(tiles(&s)[0].default, "and the marker stays");
}

// The edited mark at the FANTOM's window (1280x720 at 1.55) in the app's own theme: a marked list row, a marked
// compact layout tile and Play's title with the mark, saved to target/screens for a look by eye (#531).
#[test]
fn the_edited_mark_at_the_fantom() {
    fit_to_window();
    let (mut s, mut p) = open_at(1.55);
    app_theme(&s);
    let row = tiles(&s).iter().position(|t| t.name == "Speed").unwrap_or_else(|| panic!("no tile Speed: {:?}", tiles(&s).iter().map(|t| t.name.to_string()).collect::<Vec<_>>()));
    walk(&mut s, &mut p, "Speed");
    p.act(Action::Confirm(None));
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Confirm(None));
    s.frame();
    assert!(tiles(&s)[row].default, "the tile is marked");
    assert!(marks(&mut s) > 0, "and the screen draws the mark");
    png(&s, "edited-mark-tile-fantom");
    s.set_scale(1.0);
    s.frame();
    png(&s, "edited-mark-tile-desktop");
    let mut f = play_on_the_shell("edited-mark-play", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    f.screen.set_scale(1.55);
    f.screen.frame();
    png(&f.screen, "edited-mark-play-fantom");
}

// The edited mark is the glyph alone, in the mark's color, with no box behind it, and its ink (not its line of text,
// which holds an asterisk high) is centered on the tile (#905).
#[test]
fn the_edited_mark_is_a_centered_glyph_without_a_box() {
    for scale in [1.0, 1.55] {
        let (mut s, mut p) = open_at(scale);
        let row = tiles(&s).iter().position(|t| t.name == "Speed").expect("a tile Speed");
        walk(&mut s, &mut p, "Speed");
        p.act(Action::Confirm(None));
        p.act(Action::Move { pane: None, by: 1 });
        p.act(Action::Confirm(None));
        s.frame();
        assert!(tiles(&s)[row].default && tiles(&s)[row].cursor, "{scale}: the tile is marked and has the cursor");
        let ((left, top, right, bottom), ink) = drawn_by(&mut s, row, |t| t.default = false);
        for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            assert!(!ink[y * s.w + x], "{scale}: a box is drawn behind the glyph, at {x},{y}");
        }
        let color = s.ui.global::<crate::Theme>().get_edited_mark();
        let off = |p: &slint::Rgb8Pixel| p.r.abs_diff(color.red()).max(p.g.abs_diff(color.green())).max(p.b.abs_diff(color.blue()));
        let nearest = s.pixels.iter().zip(&ink).filter(|(_, i)| **i).map(|(p, _)| off(p)).min().unwrap();
        assert!(nearest < 32, "{scale}: the glyph is not in the mark's color, {nearest} away");
        // The cursor's border runs around the tile, so its box is the tile's.
        let ((_, above, _, below), _) = drawn_by(&mut s, row, |t| t.cursor = false);
        let away = ((top + bottom) as f32 - (above + below) as f32) / 2.;
        assert!(away.abs() <= 1., "{scale}: the glyph's middle is {away} px from the tile's");
    }
}
