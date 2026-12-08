// SPDX-License-Identifier: AGPL-3.0-or-later
//! The FM plugin's own layout (oscairn/fm `Layouts/fm.json`, issue #431) drawn against the plugin's real parameter list,
//! at the FANTOM-07's window and scale (1280x720 at 1.55, the oscairn-block theme), with a patch that has levels and
//! envelopes of its own. The fixtures are recorded, so the test needs no network and no plugin:
//! `ui/tests/fixtures/fm-0.6.7-params.json` is FM 0.6.7's `params.list` (with its `oscairn.ui` hints: views, fields,
//! indexes, the algorithm table), `fm-layout.json` and `fm-layout-compact.json` are copies of the plugin's layout files.
//! The pictures are saved to target/screens (fm-layout-fantom-op1.png, -op3.png).

use super::bar::play_on_the_shell;
use super::shots::panels;
use super::*;
use crate::params::Request;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// A patch with every operator's level and envelope of its own (the defaults are all quiet).
fn patch(list: &serde_json::Value) -> Vec<serde_json::Value> {
    list["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| {
            let mut value = q["defaultValue"].as_f64().unwrap();
            if let Some((n, field)) = q["name"].as_str().and_then(|n| n.strip_prefix("op")).and_then(|r| r.split_once('.')) {
                if let Ok(n) = n.parse::<f64>() {
                    value = match field {
                        "level" => (99. - 9. * (n - 1.)).max(20.),
                        "eg_time_attack" => 4. + 7. * n,
                        "eg_time_decay1" => 12. + 5. * n,
                        "eg_time_decay2" => 36. - 3. * n,
                        "eg_time_release" => 18. + 9. * n,
                        "eg_level_decay1" => 90. - 6. * n,
                        "eg_level_decay2" => 70. - 5. * n,
                        _ => value,
                    };
                }
            }
            json!({"node": 2, "param": q["id"], "value": value})
        })
        .collect()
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

/// A theme color as the screen's pixels hold it.
fn ink(c: slint::Color) -> slint::Rgb8Pixel {
    slint::Rgb8Pixel { r: c.red(), g: c.green(), b: c.blue() }
}

/// The FM layout at `scale` with every parameter of its own (`patch`: the defaults are all quiet): the screen and the
/// params screen, shown once. The operator pictures are saved by `the_fm_plugins_layout_draws_at_the_fantom`.
fn open_fm(scale: f32) -> (Screen, crate::params::Screen) {
    fit_to_window();
    let list: serde_json::Value = serde_json::from_str(&fixture("fm-0.6.7-params.json")).unwrap();
    let params = crate::grid::parse(&list);
    for file in ["fm-layout.json", "fm-layout-compact.json"] {
        crate::plugin_layout::parse(&fixture(file), &params).unwrap_or_else(|e| panic!("{file} does not read against the parameters: {e}"));
    }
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
    p.reply(Request::Values, Ok(json!({"values": patch(&list)})));
    s.set_scale(scale);
    s.frame();
    p.shown();
    s.frame();
    (s, p)
}

#[test]
fn the_fm_plugins_layout_draws_at_the_fantom() {
    let (mut s, mut p) = open_fm(1.55);
    let pages: Vec<String> = s.ui.global::<crate::GridState>().get_pages().iter().map(|x| x.to_string()).collect();
    assert_eq!(pages.first().map(String::as_str), Some("Operators"), "the full layout's first page: {pages:?}");

    let mut colors: Vec<(i32, i32)> = vec![];
    for (n, shot) in [(1usize, "fm-layout-fantom-op1"), (3, "fm-layout-fantom-op3")] {
        if n != 1 {
            let top = &panels(&s.ui)[0];
            let chip = top.boxes.iter().filter(|b| b.edge == -1 && b.text == n.to_string()).last().expect("the operator's chip");
            let (x, y) = (chip.x + chip.w / 2., chip.y + chip.h / 2.);
            assert!(p.view_down(0, x, y));
            p.view_up(0, x, y);
            s.frame();
            p.shown();
            s.frame();
        }
        let all = panels(&s.ui);
        // The combined graph is the one graph: handles on the overview only.
        assert!(all[0].points.row_count() > 0, "the combined graph has the chosen operator's handles");
        assert!(all.iter().skip(1).all(|q| q.points.row_count() == 0), "no second graph");
        // The table: a row for each of the eight operators.
        let chips = all[0].boxes.iter().filter(|b| b.fill >= 16 && b.edge == -1 && b.text.parse::<usize>().is_ok()).count();
        assert_eq!(chips, 8, "eight rows in the table");
        // The chosen operator's color on the handles, the stage rows and the controls (0 for operator 1).
        let own = n as i32 - 1;
        assert_eq!(all[0].node, 16 + own, "the handles' color");
        let tl = tiles(&s);
        let compact: Vec<&crate::GridTile> = tl.iter().filter(|t| t.compact).collect();
        assert!(!compact.is_empty() && compact.iter().all(|t| t.op == own), "the rows' and controls' color: {:?}", compact.iter().map(|t| t.op).collect::<Vec<_>>());
        colors.push((all[0].node, own));
        // The stage rows (Time, Level) are one continuous row each; the controls under them end at the right edge.
        let mut ys: Vec<f32> = compact.iter().map(|t| t.y).collect();
        ys.sort_by(|a, b| a.total_cmp(b));
        ys.dedup();
        assert!(ys.len() >= 3, "a Time row, a Level row and the controls: {ys:?}");
        let row = |y: f32| -> Vec<(f32, f32)> {
            let mut r: Vec<(f32, f32)> = compact.iter().filter(|t| t.y == y).map(|t| (t.x, t.x + t.w)).collect();
            r.sort_by(|a, b| a.0.total_cmp(&b.0));
            r
        };
        let right = compact.iter().map(|t| t.x + t.w).fold(0., f32::max);
        for &y in &ys {
            let r = row(y);
            assert!(r.windows(2).all(|w| (w[1].0 - w[0].1).abs() < 6.), "no empty column in the row at {y}: {r:?}");
            assert!((r.last().unwrap().1 - right).abs() < 1., "the row at {y} reaches the right edge ({right}): {r:?}");
        }
        png(&s, shot);
    }
    assert_eq!(colors, [(16, 0), (18, 2)]);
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

// The edited mark's box stays in the padding at the left of a compact tile: the stage rows are value cells, and a box
// that reaches past the padding covers the value's ink. The #511 dot's rule, which the mark took over, is
// `side: min(Theme.mark, root.pad)` in origin/main's grid.slint: the box is never wider than the padding. The mark is
// made the background color, so what changes between the two frames is the box alone, and no changed pixel may be
// further from a tile's left edge than the padding.
#[test]
fn the_edited_mark_covers_no_value_of_a_compact_tile() {
    for scale in [1.55f32, 1.0] {
        let (mut s, _p) = open_fm(scale);
        let text = ink(s.ui.global::<crate::Theme>().get_text());
        let pad = s.ui.global::<crate::Theme>().get_pad_tight() * scale;
        let marked: Vec<String> = tiles(&s).iter().filter(|t| t.compact && t.default).map(|t| t.name.to_string()).collect();
        assert!(!marked.is_empty(), "{scale}: the patch marks compact tiles: {:?}", tiles(&s).iter().filter(|t| t.compact).map(|t| t.name.to_string()).collect::<Vec<_>>());
        let was = s.pixels.clone();
        let before = was.iter().filter(|p| **p == text).count();
        s.ui.global::<crate::Theme>().set_edited_mark(s.ui.global::<crate::Theme>().get_background());
        s.frame();
        let now = s.pixels.clone();
        let after = now.iter().filter(|p| **p == text).count();
        assert_eq!(after, before, "{scale}: the mark's box covers no value's ink ({marked:?})");
        // The changed pixels, in the connected patches the boxes make (the glyph is the background in both frames).
        let changed: Vec<(usize, usize)> = (0..s.h).flat_map(|y| (0..s.w).filter(|x| was[y * s.w + *x] != now[y * s.w + *x]).map(move |x| (y, x)).collect::<Vec<_>>()).collect();
        assert!(!changed.is_empty(), "{scale}: the marks draw");
        let mut left = std::collections::HashSet::new();
        let mut widest = 0;
        for (y, x) in &changed {
            if !left.insert((*y, *x)) {
                continue;
            }
            let (mut x0, mut x1) = (*x, *x);
            let mut stack = vec![(*y, *x)];
            while let Some((y, x)) = stack.pop() {
                x0 = x0.min(x); x1 = x1.max(x);
                for dy in [-1i32, 0, 1] {
                    for dx in [-1i32, 0, 1] {
                        let (ny, nx) = (y as i32 + dy, x as i32 + dx);
                        if ny < 0 || nx < 0 || ny as usize >= s.h || nx as usize >= s.w {
                            continue;
                        }
                        let (ny, nx) = (ny as usize, nx as usize);
                        if was[ny * s.w + nx] != now[ny * s.w + nx] && left.insert((ny, nx)) {
                            stack.push((ny, nx));
                        }
                    }
                }
            }
            widest = widest.max(x1 - x0 + 1);
        }
        assert!(widest as f32 <= pad + 1., "{scale}: a mark's box is {widest}px wide, the padding is {pad}px ({marked:?})");
    }
}
