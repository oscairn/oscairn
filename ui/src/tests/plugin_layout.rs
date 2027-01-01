// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's layout files drawn by the parameter pages (src/plugin_layout.rs, RFC 0048 tier 2): the mode for the
//! screen's size, the pages and controls the file names, a visibility rule, a table, the walk by dial and buttons,
//! and the generated editor where no file fits or a file does not read; pictures at three sizes.

use super::*;
use crate::params::Request;

fn sent(out: &mut Vec<crate::params::Out>) -> Vec<(&'static str, serde_json::Value)> {
    std::mem::take(out).into_iter().map(|(_, m, p)| (m, p)).collect()
}

fn names(ui: &Shell) -> Vec<String> {
    ui.global::<crate::GridState>().get_tiles().iter().map(|t| t.name.to_string()).collect()
}

fn kinds(ui: &Shell) -> Vec<i32> {
    ui.global::<crate::GridState>().get_tiles().iter().map(|t| t.kind).collect()
}

fn pages(ui: &Shell) -> Vec<String> {
    ui.global::<crate::GridState>().get_pages().iter().map(|p| p.to_string()).collect()
}

fn headings(ui: &Shell) -> Vec<String> {
    ui.global::<crate::GridState>().get_headings().iter().map(|h| h.text.to_string()).collect()
}

fn cursor(ui: &Shell) -> Option<String> {
    ui.global::<crate::GridState>().get_tiles().iter().find(|t| t.cursor).map(|t| t.name.to_string())
}

fn param(id: u32, name: &str, module: &str, field: &str, index: u64, max: f64, stepped: bool) -> serde_json::Value {
    json!({"id": id, "name": name, "module": module, "field": field, "index": index, "minimum": 0.0, "maximum": max, "defaultValue": 0.0, "stepped": stepped, "flags": 0, "widget": "auto", "priority": 0, "group": 0})
}

pub(super) fn list() -> serde_json::Value {
    json!({"parameters": [
        param(1, "Volume", "Master", "", 0, 1., false),
        param(2, "Output", "Out", "", 0, 1., true),
        param(3, "Cutoff", "Filter", "", 0, 1., false),
        param(4, "Mode", "Filter/Mode", "", 0, 3., true),
        param(11, "Level 1", "OP1", "operatorLevel", 1, 1., false),
        param(12, "Ratio 1", "OP1", "ratio", 1, 1., false),
        param(13, "Attack 1", "OP1", "attack", 1, 1., false),
        param(21, "Level 2", "OP2", "operatorLevel", 2, 1., false),
        param(22, "Ratio 2", "OP2", "ratio", 2, 1., false),
        param(23, "Attack 2", "OP2", "attack", 2, 1., false),
    ]})
}

fn reference(module: &str, field: &str, index: serde_json::Value) -> serde_json::Value {
    json!({"module": module, "field": field, "index": index})
}

/// Every element the renderer draws: a heading, the four controls, a value rule, a table.
pub(super) fn full() -> String {
    let output = reference("Out", "", json!(0));
    json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 900, "height": 400}},
        "pages": [
            {"id": "patch", "title": "Patch", "elements": [
                {"element": "label", "text": "Master"},
                {"element": "knob", "parameter": reference("Master", "", json!(0))},
                {"element": "switch", "parameter": output},
                {"element": "label", "text": "Filter"},
                {"element": "slider", "parameter": reference("Filter", "", json!(0)), "visible": {"parameter": output, "value": 1}},
                {"element": "list", "parameter": reference("Filter/Mode", "", json!(0))},
                {"element": "image", "source": "ui/logo.png"}]},
            {"id": "operators", "title": "Operators", "elements": [
                {"element": "table", "id": "ops", "label": "Operator", "rows": 2, "columns": [
                    {"label": "Level", "parameter": reference("OP{i}", "operatorLevel", json!("{i}"))},
                    {"label": "Ratio", "parameter": reference("OP{i}", "ratio", json!("{i}"))}]}]}
        ]
    })
    .to_string()
}

fn compact() -> String {
    json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "compact", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "quick", "title": "Quick", "elements": [
            {"element": "knob", "parameter": reference("Filter", "", json!(0))}]}]
    })
    .to_string()
}

pub(super) fn open(s: &mut Screen, layouts: Vec<String>) -> crate::params::Screen {
    open_list(s, layouts, list())
}

fn open_list(s: &mut Screen, layouts: Vec<String>, list: serde_json::Value) -> crate::params::Screen {
    s.ui.set_screen(7);
    app_theme(s);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "FM");
    p.set_layouts(layouts);
    p.shown();
    sent(&mut p.out);
    p.reply(Request::List, Ok(list));
    p.reply(Request::Values, Ok(json!({"values": [{"node": 2, "param": 2, "value": 1.0}]})));
    s.frame();
    p.shown();
    s.frame();
    p
}

#[test]
fn a_layout_file_draws_its_pages_and_walks_at_three_sizes() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open(&mut s, vec![compact(), full()]);
    // 1280 by 720: the full mode, though the compact file came first.
    assert_eq!(pages(ui), ["Patch", "Operators"]);
    assert_eq!(names(ui), ["Volume", "Output", "Cutoff", "Mode"], "the elements' parameters, in the file's order");
    assert_eq!(kinds(ui), [1, 3, 0, 4], "knob, switch, slider, list: the control the element names");
    assert_eq!(headings(ui), ["Master", "Filter"]);
    png(&s, "plugin-layout-full");
    // The value rule: the slider shows only while Output is 1.
    p.changed(&json!({"changes": [{"node": 2, "param": 2, "kind": "value", "value": 0.0}]}));
    p.settle();
    assert_eq!(kinds(ui), [1, 3, 4], "the slider hidden by its rule");
    // The walk without touch: the dial through the tiles, a press and the dial change one.
    p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(cursor(ui).as_deref(), Some("Volume"));
    p.act(Action::Move { pane: None, by: 2 });
    p.act(Action::Confirm(None));
    let out = sent(&mut p.out);
    assert!(ui.global::<crate::GridState>().get_list_open() || out.iter().any(|o| o.0 == "params.set"), "the list opens on a press: {out:?}");
    p.act(Action::Cancel(None));
    // A page key: the table, a heading per row and its columns under it.
    p.act(Action::Page(1));
    assert_eq!(headings(ui), ["Operator 1", "Operator 2"]);
    assert_eq!(names(ui), ["Level 1", "Ratio 1", "Level 2", "Ratio 2"]);
    assert!(sent(&mut p.out).iter().any(|o| o.0 == "params.get"));
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: 2 });
    assert_eq!(cursor(ui).as_deref(), Some("Level 2"));
    p.act(Action::Confirm(None));
    p.act(Action::Move { pane: None, by: 5 });
    let set = sent(&mut p.out).into_iter().find(|o| o.0 == "params.set").expect("the dial sets the row's parameter");
    assert_eq!(set.1["values"][0]["param"], 21);
    p.act(Action::Confirm(None));
    s.frame();
    png(&s, "plugin-layout-table");
    // A smaller screen: the compact mode.
    s.resize(640, 360);
    s.frame();
    p.shown();
    s.frame();
    assert_eq!(pages(ui), ["Quick"]);
    assert_eq!((names(ui), kinds(ui)), (vec!["Cutoff".to_string()], vec![1]));
    png(&s, "plugin-layout-compact");
    // Smaller than every mode: the generated editor.
    s.resize(320, 180);
    s.frame();
    p.shown();
    s.frame();
    assert_eq!(pages(ui), ["Master", "Out", "Filter", "OP1", "OP2"]);
    assert_eq!(ui.global::<crate::GridState>().get_message(), "This plugin's own layout needs a larger display.", "a calm line, the generated editor is no fault");
    s.frame();
    png(&s, "plugin-layout-none");
}

// A rule that hides a control before an open list moves the list's tile: the list stays that parameter's, and closes when the
// rule hides its own.
#[test]
fn an_open_list_stays_its_parameters_when_a_rule_moves_the_tiles() {
    fit_to_window();
    let output = |v: f64| json!({"changes": [{"node": 2, "param": 2, "kind": "value", "value": v}]});
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open(&mut s, vec![full()]);
    let mode = |p: &mut crate::params::Screen, k: i32| {
        assert_eq!(names(ui)[k as usize], "Mode");
        p.tap(k, -1);
        assert!(ui.global::<crate::GridState>().get_list_open());
    };
    mode(&mut p, 3);
    p.changed(&output(0.));
    p.settle();
    assert_eq!(names(ui), ["Volume", "Output", "Mode"]);
    assert!(ui.global::<crate::GridState>().get_list_open());
    sent(&mut p.out);
    p.choose(2);
    let set = sent(&mut p.out).into_iter().find(|o| o.0 == "params.set").expect("the choice is set");
    assert_eq!(set.1["values"][0]["param"], 4);
    // Its own rule hides it: closed, and the dial and a press do nothing to another's tile.
    let hiding = full().replace("\"element\":\"list\"", &format!("\"element\":\"list\",\"visible\":{}", json!({"parameter": reference("Out", "", json!(0)), "value": 1})));
    assert_ne!(hiding, full());
    let mut p = open(&mut s, vec![hiding]);
    mode(&mut p, 3);
    p.changed(&output(0.));
    p.settle();
    assert_eq!(names(ui), ["Volume", "Output"]);
    assert!(!ui.global::<crate::GridState>().get_list_open());
}

// The page keys before the plugin's parameters have come: nothing to turn.
#[test]
fn a_page_key_before_the_parameters_came_does_nothing() {
    let s = Screen::new();
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "FM");
    p.act(Action::Page(1));
    p.act(Action::Page(-1));
}

// A file the plugin's parameters do not resolve (a parameter it does not have), or not a layout at all, is left out:
// the generated editor draws the plugin.
#[test]
fn a_layout_that_does_not_read_falls_back_to_the_generated_editor() {
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let wrong = full().replace("\"OP{i}\"", "\"OP{i}x\"");
    let p = open(&mut s, vec![wrong, "{".into()]);
    assert_eq!(pages(ui), ["Master", "Out", "Filter", "OP1", "OP2"]);
    drop(p);
    let p = open(&mut s, vec![]);
    assert_eq!(pages(ui), ["Master", "Out", "Filter", "OP1", "OP2"], "no layout: the generated editor");
    drop(p);
}

// A bundle of two plugins (#699): each draws the files of its own `Layouts/<id>/`, and a plugin of the bundle without a
// folder of its own draws the plain `Layouts/` files, the fallback.
#[test]
fn each_plugin_of_a_bundle_draws_its_own_layouts() {
    let root = std::env::temp_dir().join(format!("oscairn-ui-bundle-layouts-{}", std::process::id()));
    let build = root.join("effects.clap");
    for (folder, text) in [("Layouts/org.test.one", full()), ("Layouts/org.test.two", compact()), ("Layouts", full().replace("\"Patch\"", "\"Shared\""))] {
        std::fs::create_dir_all(build.join(folder)).unwrap();
        std::fs::write(build.join(folder).join("layout.json"), text).unwrap();
    }
    let build = build.to_str().unwrap();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    for (id, drawn) in [("org.test.one", &["Patch", "Operators"][..]), ("org.test.two", &["Quick"]), ("org.test.three", &["Shared", "Operators"])] {
        let p = open(&mut s, crate::plugin_layout::files(build, id));
        assert_eq!(pages(ui), drawn, "{id}");
        drop(p);
    }
    std::fs::remove_dir_all(&root).unwrap();
}

// A page with no elements passes the check, so it is drawn: an empty page the page keys and the dial pass through.
#[test]
fn a_layout_page_with_no_elements_is_an_empty_page() {
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut doc: serde_json::Value = serde_json::from_str(&full()).unwrap();
    doc["pages"].as_array_mut().unwrap().push(json!({"title": "Empty", "elements": []}));
    let mut p = open(&mut s, vec![doc.to_string()]);
    assert_eq!(pages(ui), ["Patch", "Operators", "Empty"]);
    p.act(Action::Page(2)); // two pages on
    s.frame();
    assert!(names(ui).is_empty(), "no tiles: {:?}", names(ui));
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Confirm(None));
    s.frame();
    p.act(Action::Page(-2));
    s.frame();
    assert_eq!(names(ui), ["Volume", "Output", "Cutoff", "Mode"], "back on the first page");
}

#[test]
fn reading_a_layout_names_what_is_wrong() {
    let params = crate::grid::parse(&list());
    let err = |text: String| crate::plugin_layout::parse(&text, &params).unwrap_err();
    // The plugin check's words (core/layout/rust): the file, the JSON path and the trouble.
    assert_eq!(err(full().replace("\"OP{i}\"", "\"OP9\"")), "layout/pages/1/elements/0/columns/0/parameter resolves to no parameter \"OP9\"/operatorLevel/1");
    assert_eq!(err(full().replace("\"knob\"", "\"dial\"")), "layout/pages/0/elements/1 has an element type the format does not know: \"dial\"");
    assert_eq!(err(full().replace("\"full\"", "\"huge\"")), "layout/screen/mode is a screen mode the RFC does not define: \"huge\"");
    let l = crate::plugin_layout::parse(&full(), &params).unwrap();
    let c = crate::plugin_layout::parse(&compact(), &params).unwrap();
    let both = [c, l];
    assert_eq!(crate::plugin_layout::pick(&both, 1000., |_| 500.), Some(1), "full first where it fits");
    assert_eq!(crate::plugin_layout::pick(&both, 500., |_| 300.), Some(0));
    assert_eq!(crate::plugin_layout::pick(&both, 200., |_| 100.), None);
}

#[test]
fn two_plain_parameters_in_one_module_are_told_apart_by_id() {
    let params = crate::grid::parse(&json!({"parameters": [
        param(5, "Left", "Pair", "", 0, 1., false),
        param(6, "Right", "Pair", "", 0, 1., false),
    ]}));
    let one = |parameter: serde_json::Value| {
        let text = json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": "full", "min": {"width": 1, "height": 1}},
            "pages": [{"id": "p", "title": "P", "elements": [{"element": "knob", "parameter": parameter}]}]})
        .to_string();
        crate::plugin_layout::parse(&text, &params).map(|l| l.pages[0].items[0].param)
    };
    assert_eq!(one(reference("Pair", "", json!(0))).unwrap_err(), "layout/pages/0/elements/0/parameter matches 2 parameters, \"Left\" (id 5), \"Right\" (id 6); refer to one by {\"id\": N}");
    assert_eq!(one(json!({"id": 6})), Ok(1));
    assert_eq!(one(json!({"id": 5})), Ok(0));
    assert_eq!(one(json!({"id": 7})).unwrap_err(), "layout/pages/0/elements/0/parameter resolves to no parameter with id 7");
}

fn placed() -> String {
    placed_at(json!({"x": 2, "y": 0, "w": 2, "h": 1}))
}

fn placed_at(right: serde_json::Value) -> String {
    json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 100, "height": 50}, "grid": {"columns": 4, "rows": 2}},
        "pages": [{"id": "p", "title": "Patch", "elements": [
            {"element": "slider", "label": "Flowed", "parameter": reference("Filter", "", json!(0))},
            {"element": "switch", "label": "Right", "parameter": reference("Out", "", json!(0)), "place": right},
            {"element": "knob", "label": "Main level", "parameter": reference("Master", "", json!(0)), "place": {"x": 0, "y": 0, "w": 2, "h": 2}}]}]
    })
    .to_string()
}

fn rects(ui: &Shell) -> Vec<(String, [f32; 4])> {
    ui.global::<crate::GridState>().get_tiles().iter().map(|t| (t.name.to_string(), [t.x, t.y, t.w, t.h])).collect()
}

// `place` puts a control at its cells of the grid, an element's `label` names its tile, and what has no place flows
// under the placed ones: at the three sizes.
#[test]
fn place_puts_controls_at_their_cells_and_a_label_names_the_tile() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open(&mut s, vec![placed()]);
    for (w, h, name) in [(1280, 720, "plugin-layout-place"), (640, 360, "plugin-layout-place-small"), (320, 180, "plugin-layout-place-least")] {
        s.resize(w, h);
        s.frame();
        p.shown();
        s.frame();
        let r = rects(ui);
        let at = |n: &str| r.iter().find(|t| t.0 == n).unwrap_or_else(|| panic!("no tile {n}: {r:?}")).1;
        let (left, right, flowed) = (at("Main level"), at("Right"), at("Flowed"));
        assert_eq!(left[0], 0., "{w}: the left column");
        assert!(right[0] > left[0] + left[2] - 1. && right[1] == left[1], "{w}: the switch right of the knob, on its row: {r:?}");
        assert!((left[0] + left[2] - 0.5..=left[0] + left[2] + 20.).contains(&right[0]), "{w}: two cells wide each: {r:?}");
        assert!(left[3] > right[3], "{w}: the knob two rows high, the switch one");
        assert!(flowed[1] >= left[1] + left[3], "{w}: the flowed slider under the placed: {r:?}");
        assert_eq!(r[0].0, "Main level", "the placed ones come first in the dial's walk");
        png(&s, name);
    }
}

#[test]
fn a_place_must_fit_the_grid() {
    let params = crate::grid::parse(&list());
    let err = |text: String| crate::plugin_layout::parse(&text, &params).unwrap_err();
    assert_eq!(err(placed_at(json!({"x": 3, "y": 0, "w": 2, "h": 1}))), "layout/pages/0/elements/1/place does not fit the screen's grid (4 by 2 cells)");
    assert_eq!(err(placed_at(json!({"x": 2, "y": 0, "w": 0, "h": 1}))), "layout/pages/0/elements/1/place needs x and y of zero or more, w and h of one or more");
    assert_eq!(crate::plugin_layout::parse(&placed(), &params).unwrap().grid, (4, 2));
}

// A layout's range element publishes its high end with its low end, so a screen knob on the low end stops
// where a drag and the dial do (#609).
#[test]
fn a_layout_range_publishes_its_high_end_for_the_screen_knobs() {
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let keys = json!({"parameters": [
        param(1, "Low", "Keys", "keyLow", 1, 127., true),
        param(2, "High", "Keys", "keyHigh", 1, 127., true)]});
    let layout = json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 900, "height": 400}},
        "pages": [{"id": "keys", "title": "Keys", "elements": [
            {"element": "range", "parameter": reference("Keys", "keyLow", json!(1)),
             "high": reference("Keys", "keyHigh", json!(1))}]}]
    })
    .to_string();
    let mut p = open_list(&mut s, vec![layout], keys);
    assert_eq!(names(ui), ["Low"], "the high end has no tile");
    assert_eq!(kinds(ui), [5], "a range");
    let out = sent(&mut p.out);
    let view = out.iter().rev().find(|o| o.0 == "controllers.view").expect("published");
    assert_eq!(view.1["screen"]["params"], json!([{"kind": "parameter", "node": 2, "param": 1, "high": 2}]));
}

fn detailed() -> String {
    let attack = reference("OP{i}", "attack", json!("{i}"));
    json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 100, "height": 50}},
        "pages": [{"id": "ops", "title": "Operators", "elements": [
            {"element": "table", "id": "ops", "label": "Operator", "rows": 2, "columns": [
                {"label": "Level", "parameter": reference("OP{i}", "operatorLevel", json!("{i}"))},
                {"label": "Ratio", "parameter": reference("OP{i}", "ratio", json!("{i}"))}]},
            {"element": "detail", "from": "ops", "elements": [
                {"element": "knob", "label": "Attack time", "parameter": attack},
                {"element": "slider", "parameter": reference("OP{i}", "operatorLevel", json!("{i}"))}]},
            {"element": "knob", "label": "Solo", "parameter": reference("Master", "", json!(0)), "visible": {"table": "ops", "rows": [1]}}]}]
    })
    .to_string()
}

// A detail shows the selected row of its table, and the selection follows the cursor onto a table's tiles (the dial and
// the buttons: no touch); a rule by the selected row shows or hides a control; the screen knobs follow the row.
#[test]
fn a_detail_follows_the_selected_table_row() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open(&mut s, vec![detailed()]);
    for (w, h, shot) in [(1280, 720, "plugin-layout-detail"), (640, 360, "plugin-layout-detail-small"), (320, 180, "plugin-layout-detail-least")] {
        s.resize(w, h);
        s.frame();
        p.shown();
        s.frame();
        assert_eq!(names(ui), ["Level 1", "Ratio 1", "Level 2", "Ratio 2", "Attack time", "Level 1", "Solo"], "{w}: row 1 selected: its detail, and the rule's control");
        assert_eq!(headings(ui), ["Operator 1", "Operator 2", "Operator 1 detail"], "{w}");
        // Without touch: the dial onto Level 2 selects row 2.
        p.act(Action::Move { pane: None, by: 1 });
        assert_eq!(cursor(ui).as_deref(), Some("Level 1"));
        p.act(Action::Move { pane: None, by: 2 });
        assert_eq!(cursor(ui).as_deref(), Some("Level 2"), "{w}: the cursor stays on its parameter");
        assert_eq!(names(ui), ["Level 1", "Ratio 1", "Level 2", "Ratio 2", "Attack time", "Level 2"], "{w}: row 2: its detail, and Solo hidden by its rule");
        assert_eq!(headings(ui), ["Operator 1", "Operator 2", "Operator 2 detail"], "{w}");
        // The screen knobs: the selected row first, then its detail.
        let out = sent(&mut p.out);
        let view = out.iter().rev().find(|o| o.0 == "controllers.view").expect("published");
        let ids: Vec<u64> = view.1["screen"]["params"].as_array().unwrap().iter().map(|a| a["param"].as_u64().unwrap()).collect();
        assert_eq!(ids[..3], [21, 22, 23], "{w}: {ids:?}");
        s.frame();
        png(&s, shot);
        // Back to row 1 for the next size.
        p.act(Action::Move { pane: None, by: -2 });
        assert_eq!(cursor(ui).as_deref(), Some("Level 1"));
        p.act(Action::Cancel(None));
    }
}

// The view toggle of the top bar: the generated editor in place of the layout, and back.
#[test]
fn the_view_toggle_switches_to_the_generated_editor() {
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open(&mut s, vec![detailed()]);
    assert_eq!(pages(ui), ["Operators"]);
    let tools = p.bar_tools();
    assert_eq!((tools.len(), tools[1].label.as_str(), tools[1].on), (2, "Generated editor", false));
    p.tool(1);
    assert_eq!(pages(ui), ["Master", "Out", "Filter", "OP1", "OP2"]);
    assert!(p.bar_tools()[1].on);
    assert_eq!(ui.global::<crate::GridState>().get_message(), "", "chosen, not a fault: no line");
    p.tool(1);
    assert_eq!(pages(ui), ["Operators"]);
}

// The bar's Take up (#287): this plugin's panel mapping, by its part and node, and the answer or refusal on the page. A
// page that knows no part (and the host's own PART page) has no such action.
#[test]
fn the_bar_takes_the_plugins_panel_mapping_up() {
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open(&mut s, vec![detailed()]);
    let message = || ui.global::<crate::GridState>().get_message().to_string();
    p.set_part(10);
    assert_eq!(p.bar_tools().iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), ["Default", "+ Morph", "Generated editor", "Take up", "Assign"]);
    p.out.clear();
    p.tool(3);
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::TakeUp(2), "assignments.takeUp", json!({"part": 10, "node": 2}))]);
    assert_eq!(pages(ui), ["Operators"], "the view is not toggled");
    p.reply(Request::TakeUp(2), Ok(json!({"added": 9})));
    assert_eq!(message(), "Took up 9 controls");
    p.reply(Request::TakeUp(7), Ok(json!({"added": 1})));
    assert_eq!(message(), "Took up 9 controls", "another plugin's answer, come late, says nothing here");
    let refused = crate::client::Error { code: -32003, message: "the node is not in this part".into(), data: Default::default() };
    p.reply(Request::TakeUp(2), Err(refused));
    assert!(message().contains("not in this part"), "{}", message());
    // The other actions keep their places.
    p.tool(2);
    assert!(p.bar_tools()[2].on);
    p.open_local("PART", &detailed());
    p.set_part(10);
    assert!(p.bar_tools().iter().all(|t| t.label != "Take up" && t.label != "Assign"));
}

// The bar's Assign (#64): the cursor's parameter given to a control chosen in a menu of the device's.
#[test]
fn the_bar_assigns_the_cursors_parameter_to_a_control() {
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open(&mut s, vec![detailed()]);
    let message = || ui.global::<crate::GridState>().get_message().to_string();
    p.set_part(10);
    p.out.clear();
    p.tool(4);
    assert_eq!((p.out.len(), message().as_str()), (0, "Move the cursor to the value to assign"));
    for _ in 0..4 {
        p.act(crate::nav::Action::Move { pane: None, by: 1 }); // past the tabs, onto a tile
    }
    p.out.clear();
    p.tool(4);
    let (request, method, params) = std::mem::take(&mut p.out).pop().expect("the controls are asked for");
    let Request::Assignable(2, param) = request else { panic!("{request:?}") };
    assert_eq!((method, params), ("assignments.controls", json!({"part": 10})));
    p.reply(Request::Assignable(7, param), Ok(json!({"controls": [{"control": "knob:9"}]})));
    assert!(p.take_menu().is_none(), "another plugin's answer, come late");
    p.reply(Request::Assignable(2, param), Ok(json!({"controls": [{"control": "screen:1", "label": "x"}, {"control": "knob:1", "status": "default", "label": "Swell"}, {"control": "fader:2"}]})));
    let (_, items) = p.take_menu().expect("the menu");
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Knob 1: Swell", "Fader 2: Nothing"], "never a screen knob");
    p.chosen(1);
    p.chosen(7); // no such choice
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::Assign, "assignments.set", json!({"control": "fader:2", "kind": "parameter", "node": 2, "param": param}))]);
    p.reply(Request::Assign, Ok(json!({"accepted": true})));
    assert_eq!(message(), "Assigned");
    p.reply(Request::Assignable(2, param), Ok(json!({"controls": []})));
    assert_eq!((message().as_str(), p.take_menu().is_none()), ("This device has no controls to assign", true));
}

/// graph.get with part 10's morph (#497) at `value`, `apart` parameters apart, after another part's.
fn morph_graph(value: f64, apart: u64) -> serde_json::Value {
    json!({"nodes": [], "controls": [
        {"id": 1, "part": 10, "name": "Brightness", "value": 0.5, "targets": []},
        {"id": 2, "part": 11, "name": "Morph", "value": 1.0, "targets": [], "morph": 9},
        {"id": 3, "part": 10, "name": "Morph", "value": value, "targets": [], "morph": apart}]})
}

// The bar's Morph (#497), over a layout file and over the generated editor alike: it makes the second version, and the page
// then says which version is played and edited, or how far between them; its menu goes to A, B or between, copies and removes.
#[test]
fn the_bar_has_the_parts_two_versions_and_the_place_between_them() {
    use crate::menu::Kind;
    for layouts in [vec![detailed()], vec![]] {
        let mut s = Screen::new();
        let ui = &s.ui.clone_strong();
        let mut p = open(&mut s, layouts);
        let label = |p: &crate::params::Screen| p.bar_tools()[1].label.clone();
        let place = |p: &crate::params::Screen| p.morph_place().unwrap_or_default();
        p.graph(&morph_graph(0.5, 1));
        assert!(p.morph_place().is_none() && p.bar_tools().iter().all(|t| !t.label.contains("Morph")), "a page that knows no part has none");
        p.set_part(10);
        p.graph(&json!({"nodes": [], "controls": []}));
        p.out.clear();
        assert_eq!(label(&p), "+ Morph");
        p.tool(1);
        assert_eq!(std::mem::take(&mut p.out), vec![(Request::Morph(2), "controls.addMorph", json!({"part": 10}))]);
        assert!(p.take_menu().is_none());
        assert!(p.reply(Request::Morph(2), Ok(json!({"control": 3}))), "the graph is read again");

        p.graph(&morph_graph(0., 0));
        assert_eq!((label(&p).as_str(), place(&p).as_str()), ("Morph", "Morph A"));
        // The position live, and only this control's; never the name of a version before it is there.
        for (at, says) in [(0.37, "Morph 37%"), (0.001, "Morph 1%"), (0.999, "Morph 99%"), (1., "Morph B")] {
            p.controls(&json!({"controls": [{"control": 3, "value": at}, {"control": 2, "value": 0.2}]}));
            assert_eq!(place(&p), says);
        }

        // The same versions: nothing to copy. B is ticked, as is its place.
        p.tool(1);
        let (title, items) = p.take_menu().unwrap();
        assert_eq!(title, "Morph: A and B are the same");
        let rows: Vec<_> = items.iter().map(|i| (i.label.as_str(), i.enabled, i.tick)).collect();
        assert_eq!(rows, [("Edit A", true, Some(false)), ("Edit B", true, Some(true)), ("Position", true, None), ("Copy A to B", false, None), ("Copy B to A", false, None), ("Remove, keep what plays", true, None)]);
        p.graph(&morph_graph(0.3, 2));
        p.tool(1);
        let (title, items) = p.take_menu().unwrap();
        assert_eq!(title, "Morph: 2 parameters differ");
        assert!(items.iter().all(|i| i.enabled));
        let Kind::Sub(places) = &items[2].kind else { panic!("the positions are a list") };
        assert_eq!(places.iter().filter(|i| i.tick == Some(true)).map(|i| i.label.as_str()).collect::<Vec<_>>(), ["30%"]);
        let id = |i: &crate::menu::Item| if let Kind::Choice(id) = i.kind { id } else { panic!("{i:?}") };
        p.out.clear(); // each graph read asks for the assignments again
        for (item, request, method, params, says) in [
            (&items[0], Request::MorphAt(2), "controls.set", json!({"control": 3, "value": 0.0}), "Morph A"),
            (&items[1], Request::MorphAt(2), "controls.set", json!({"control": 3, "value": 1.0}), "Morph B"),
            (&places[4], Request::MorphAt(2), "controls.set", json!({"control": 3, "value": 0.4}), "Morph 40%"),
            (&items[3], Request::Morph(2), "controls.copyMorph", json!({"control": 3, "to": "b"}), "Morph 40%"),
            (&items[4], Request::Morph(2), "controls.copyMorph", json!({"control": 3, "to": "a"}), "Morph 40%"),
            (&items[5], Request::Morph(2), "controls.remove", json!({"control": 3}), "Morph 40%"),
        ] {
            p.chosen(id(item));
            assert_eq!(std::mem::take(&mut p.out), vec![(request, method, params)]);
            assert_eq!(place(&p), says, "a position shows at once");
        }

        // A refusal is said on its own page only.
        let refused = |m: &str| Err(crate::client::Error { code: -32003, message: m.into(), data: Default::default() });
        let message = || ui.global::<crate::GridState>().get_message().to_string();
        p.reply(Request::Morph(7), refused("another page's"));
        assert_eq!(message(), "");
        p.reply(Request::Morph(2), refused("the part has two versions already"));
        assert!(message().contains("two versions already"), "{}", message());
        p.graph(&json!({"nodes": [], "controls": []}));
        assert_eq!((label(&p).as_str(), p.morph_place()), ("+ Morph", None), "removed");
    }
}

fn envelope_list() -> serde_json::Value {
    let mut l = list();
    for (k, f) in ["attack", "decay", "sustain", "release"].iter().enumerate() {
        let mut e = param(31 + k as u32, f, "Env", f, 1, 1., false);
        e["view"] = json!(1);
        l["parameters"].as_array_mut().unwrap().push(e);
    }
    l
}

// A `view` element draws the rich view of the plugin's parameters in its family; for a plugin without any it draws
// nothing (the check passes it: a view names what oscairn.ui draws, not what the plugin has).
#[test]
fn a_view_element_draws_the_rich_view() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let text = json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": "full", "min": {"width": 100, "height": 50}},
        "pages": [{"id": "e", "title": "Envelope", "elements": [{"element": "view", "name": "envelope", "label": "Amp"},
            {"element": "knob", "parameter": reference("Master", "", json!(0))}]}]})
    .to_string();
    let _p = open_list(&mut s, vec![text.clone()], envelope_list());
    assert_eq!(pages(ui), ["Envelope"]);
    assert_eq!(ui.global::<crate::GridState>().get_panels().iter().count(), 1, "the envelope's view");
    png(&s, "plugin-layout-view");
    let none = crate::plugin_layout::parse(&text, &crate::grid::parse(&list())).unwrap();
    assert_eq!(none.pages[0].items.len(), 1, "the knob alone");
}

/// A file of nested pages (RFC 0051 step 3, format version 2): `pages` the first level, `tabs` the `tabs` block or none.
fn nested(tabs: serde_json::Value, pages: serde_json::Value) -> String {
    let mut doc = json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 300, "height": 200}}, "pages": pages});
    if !tabs.is_null() {
        doc["tabs"] = tabs;
    }
    doc.to_string()
}

fn leaf(title: &str, id: u32) -> serde_json::Value {
    json!({"id": title, "title": title, "elements": [{"element": "knob", "parameter": {"id": id}}]})
}

// Nested pages read into the pages model: the first level the pages, the second their tabs, a third the tabs of a tab
// (each nested page of elements one tab, a second-level entry of pages a group of them, named by it even when each
// holds one page); the `tabs` block's placements by level, the host's where it says none. What the reader refuses is
// the check's (oscairn-layout's tests/tabs.rs, the same as layout.cpp): here only that it reaches the UI in its words.
#[test]
fn nested_pages_and_the_tabs_block_read_into_the_model() {
    let params = crate::grid::parse(&list());
    let three = json!([leaf("Main", 1), {"id": "ops", "title": "Operators", "pages": [leaf("Cutoff", 3), {"id": "e", "title": "Envelopes", "pages": [leaf("One", 13), leaf("Two", 23)]}]}]);
    let tabs = json!({"levels": [{"placement": "left"}, {"placement": "bottom"}, {}]});
    let l = crate::plugin_layout::parse(&nested(tabs.clone(), three.clone()), &params).unwrap();
    assert_eq!(l.places, [1, 2, -1]);
    let m = crate::plugin_layout::model(&l);
    assert_eq!(m.pages.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Main", "Operators"]);
    assert_eq!((m.pages[0].tabs.len(), m.pages[0].groups.len()), (0, 0), "a page of elements has no tabs");
    assert_eq!(m.pages[1].tabs, ["Cutoff", "One", "Two"]);
    assert_eq!(m.pages[1].groups, vec![("Cutoff".to_string(), 0..1), ("Envelopes".to_string(), 1..3)]);
    assert_eq!(m.pages[1].second(), ["Cutoff", "Envelopes"]);
    assert_eq!((m.pages[1].third(0), m.pages[1].third(2)), (0..0, 1..3), "a tab alone in its group has no third row");
    assert_eq!(m.pages[1].params.iter().map(|x| (x.param, x.tab)).collect::<Vec<_>>(), [(2, Some(0)), (6, Some(1)), (9, Some(2))], "each control on its tab");
    let ones = json!([{"id": "a", "title": "A", "pages": [{"id": "g1", "title": "Group One", "pages": [leaf("Only1", 1)]}, {"id": "g2", "title": "Group Two", "pages": [leaf("Only2", 2)]}]}]);
    let m = crate::plugin_layout::model(&crate::plugin_layout::parse(&nested(json!(null), ones), &params).unwrap());
    assert_eq!(m.pages[0].second(), ["Group One", "Group Two"]);
    assert_eq!((m.pages[0].third(0), m.pages[0].third(1)), (0..0, 0..0));
    assert_eq!(crate::plugin_layout::parse(&nested(json!({"levels": [{"placement": "middle"}]}), three), &params).unwrap_err(), "layout/tabs/levels/0/placement is not top, bottom, left, right or host: \"middle\"");
}

#[test]
fn directory_bundle_falls_back_to_parent_layouts() {
    let root = std::env::temp_dir().join(format!("oscairn-ui-plugin-layout-fallback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bundle = root.join("fm.clap");
    std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    std::fs::create_dir_all(root.join("Layouts")).unwrap();
    std::fs::write(root.join("Layouts/parent.json"), full()).unwrap();

    let bundle_str = bundle.to_str().unwrap();
    assert_eq!(crate::plugin_layout::folder(bundle_str, "org.example.fm"), root.join("Layouts"));
    assert_eq!(crate::plugin_layout::files(bundle_str, "org.example.fm"), vec![full()]);

    // Prefer bundle/Layouts when both exist.
    std::fs::create_dir_all(bundle.join("Layouts")).unwrap();
    std::fs::write(bundle.join("Layouts/inside.json"), compact()).unwrap();
    assert_eq!(crate::plugin_layout::folder(bundle_str, "org.example.fm"), bundle.join("Layouts"));
    assert_eq!(crate::plugin_layout::files(bundle_str, "org.example.fm"), vec![compact()]);

    std::fs::remove_dir_all(&root).unwrap();
}

/// A hostile bundle (#969): a layout file past `MOST_LAYOUT_BYTES` is not read, and no more than `MOST_LAYOUTS` are.
#[test]
fn layout_files_are_read_within_limits() {
    use crate::plugin_layout::{files, MOST_LAYOUTS, MOST_LAYOUT_BYTES};
    let root = std::env::temp_dir().join(format!("oscairn-ui-plugin-layout-limits-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bundle = root.join("fm.clap");
    std::fs::create_dir_all(bundle.join("Layouts")).unwrap();
    let at = bundle.to_str().unwrap();
    std::fs::write(bundle.join("Layouts/big.json"), " ".repeat(MOST_LAYOUT_BYTES as usize + 1)).unwrap();
    assert!(files(at, "org.example.fm").is_empty(), "the large one is not read");
    std::fs::remove_file(bundle.join("Layouts/big.json")).unwrap();
    for k in 0..MOST_LAYOUTS + 3 {
        std::fs::write(bundle.join(format!("Layouts/{k:03}.json")), full()).unwrap();
    }
    assert_eq!(files(at, "org.example.fm").len(), MOST_LAYOUTS);
    std::fs::remove_dir_all(&root).unwrap();
}

// #825: Part Edit on the FANTOM-07 (1280x720 at 1.55, the screen knobs' bar shown) has 347 units of height for a layout of
// several pages, and the message line takes 44 of them. A layout for 640 by 340 is used there: neither the line that says the
// parameters are being read nor the one that says no layout fits counts against it. One for 360 is not.
#[test]
fn a_message_line_does_not_refuse_a_layout_that_fits_part_edit() {
    use super::tab_placement::{in_part_edit, FANTOM};
    use crate::{GridState, KnobEdge, ScreenKnobs};
    fit_to_window();
    let list = super::tabs::five_pages();
    let layout = |min: u32| {
        let page = |id: &str, n: u64| json!({"id": id, "title": id, "elements": [{"element": "knob", "parameter": {"id": n}}]});
        json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": "full", "min": {"width": 640, "height": min}}, "pages": [page("One", 10), page("Two", 20), page("Three", 30)]}).to_string()
    };
    for (min, used) in [(340, true), (360, false)] {
        let (w, h, scale) = FANTOM;
        let mut s = Screen::sized(w, h);
        theme::apply(&s.ui, &theme::chosen(&theme::Places::default(), "oscairn-block", ""));
        s.set_scale(scale);
        s.ui.set_screen(7);
        let knobs = s.ui.global::<ScreenKnobs>();
        knobs.set_count(8);
        knobs.set_edge(KnobEdge::Bottom);
        in_part_edit(&mut s, true);
        let ui = s.ui.clone_strong();
        let g = ui.global::<GridState>();
        let mut p = crate::params::Screen::new(&s.ui);
        // As the shell does it: shown again each time the area's size changed.
        let settle = |s: &mut Screen, p: &mut crate::params::Screen| {
            for _ in 0..4 {
                s.frame();
                p.shown();
            }
        };
        p.open(2, "EQ");
        p.set_layouts(vec![layout(min)]);
        p.shown();
        settle(&mut s, &mut p);
        assert_eq!(g.get_message(), "Reading the parameters...");
        p.reply(Request::List, Ok(list.clone()));
        settle(&mut s, &mut p);
        assert_eq!(pages(&ui) == ["One", "Two", "Three"], used, "min {min}: {:?}, {:?}", pages(&ui), g.get_message());
        assert_eq!(g.get_message().is_empty(), used, "min {min}");
        // The generated editor by the view toggle, whose two strips of tabs leave less than 340, and the layout again.
        if used {
            let toggle = p.bar_tools().len() - 1;
            p.tool(toggle);
            settle(&mut s, &mut p);
            assert!(pages(&ui).len() == 5 && g.get_tabs().row_count() > 1 && g.get_view_height() < 340.);
            p.tool(toggle);
            settle(&mut s, &mut p);
            assert_eq!(pages(&ui), ["One", "Two", "Three"], "the layout again");
        }
    }
}

/// `list` with the parameters of these ids hidden (`CLAP_PARAM_IS_HIDDEN`).
fn hiding(mut list: serde_json::Value, ids: &[u64]) -> serde_json::Value {
    for p in list["parameters"].as_array_mut().unwrap() {
        if ids.contains(&p["id"].as_u64().unwrap()) {
            p["flags"] = json!(crate::grid::FLAG_HIDDEN);
        }
    }
    list
}

// #909: a layout may name a parameter that is hidden now. Its control is not drawn, reached or put on a screen knob; the plugin
// listing its parameters again (another model) brings it back.
#[test]
fn a_hidden_parameters_control_is_left_out_and_comes_back() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open_list(&mut s, vec![full()], hiding(list(), &[1, 12]));
    assert_eq!(pages(ui), ["Patch", "Operators"], "the layout is drawn, not the generated editor");
    assert_eq!(names(ui), ["Output", "Cutoff", "Mode"]);
    assert!(!p.knob_labels(8).iter().any(|l| l.contains("Volume")), "{:?}", p.knob_labels(8));
    p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(cursor(ui).as_deref(), Some("Output"), "the dial goes to the first shown");
    p.act(Action::Page(1));
    assert_eq!(names(ui), ["Level 1", "Level 2", "Ratio 2"]);
    p.reply(Request::List, Ok(list()));
    p.shown();
    assert_eq!(names(ui), ["Level 1", "Ratio 1", "Level 2", "Ratio 2"]);
    // The generated editor and the search never show one.
    let mut p = open_list(&mut s, vec![], hiding(list(), &[1, 3]));
    assert_eq!(pages(ui), ["Out", "Filter", "OP1", "OP2"]);
    p.entered("Cutoff");
    assert!(!names(ui).contains(&"Cutoff".to_string()), "{:?}", names(ui));
}

// A visibility rule may follow a hidden parameter: its value is asked for, as no tile asks it.
#[test]
fn a_rule_follows_a_hidden_parameter() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open_list(&mut s, vec![full()], hiding(list(), &[2]));
    assert_eq!(names(ui), ["Volume", "Cutoff", "Mode"], "Output is 1");
    p.changed(&json!({"changes": [{"node": 2, "param": 2, "kind": "value", "value": 0.0}]}));
    p.settle();
    assert_eq!(names(ui), ["Volume", "Mode"]);
    p.reply(Request::List, Ok(hiding(list(), &[2])));
    let out = sent(&mut p.out);
    let asked = out.iter().filter(|o| o.0 == "params.get").flat_map(|o| o.1["values"].as_array().unwrap()).any(|v| v["param"] == 2);
    assert!(asked, "{out:?}");
}

// #909: a page or tab whose controls are all hidden is not among the tabs, by touch or by the page keys and the dial; the page
// shown stays the one shown while others go and come, and so does a table's selected row.
#[test]
fn a_tab_of_hidden_controls_alone_goes_and_the_page_shown_stays() {
    fit_to_window();
    let knob = |id: u64| json!({"element": "knob", "parameter": {"id": id}});
    let page = |title: &str, ids: &[u64]| json!({"id": title, "title": title, "elements": ids.iter().map(|&i| knob(i)).collect::<Vec<_>>()});
    let layout = json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 600, "height": 300}}, "pages": [
        page("Pedal", &[1, 3]),
        {"id": "g", "title": "Great", "pages": [page("Flues", &[11]), page("Reeds", &[12, 13]), page("Mixtures", &[21])]},
        {"id": "ops", "title": "Table", "elements": [
            {"element": "table", "id": "t", "rows": 2, "columns": [{"label": "Level", "parameter": reference("OP{i}", "operatorLevel", json!("{i}"))}]},
            {"element": "detail", "from": "t", "elements": [{"element": "knob", "parameter": reference("OP{i}", "attack", json!("{i}"))}]}]}]})
    .to_string();
    let tabs = |ui: &Shell| ui.global::<crate::GridState>().get_tabs().iter().map(|t| t.to_string()).collect::<Vec<_>>();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open_list(&mut s, vec![layout.clone()], hiding(list(), &[12, 13]));
    assert_eq!(pages(ui), ["Pedal", "Great", "Table"]);
    p.act(Action::Page(1));
    assert_eq!((tabs(ui), names(ui)), (vec!["Flues".into(), "Mixtures".into()], vec!["Level 1".to_string()]));
    p.act(Action::Page(1));
    assert_eq!(names(ui), ["Level 2"], "the page key passes the tab that is gone");
    // The tab comes back before the one shown, then the page before it goes.
    let relist = |p: &mut crate::params::Screen, hidden: &[u64]| {
        p.reply(Request::List, Ok(hiding(list(), hidden)));
        p.shown();
    };
    relist(&mut p, &[]);
    assert_eq!((tabs(ui).len(), names(ui)), (3, vec!["Level 2".to_string()]), "still Mixtures");
    relist(&mut p, &[1, 3]);
    assert_eq!((pages(ui), names(ui)), (vec!["Great".into(), "Table".into()], vec!["Level 2".to_string()]));
    // The table's second row, chosen by the cursor, stays chosen as the pages before it come back.
    p.act(Action::Page(1));
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(names(ui), ["Level 1", "Level 2", "Attack 2"]);
    relist(&mut p, &[]);
    assert_eq!((pages(ui).len(), names(ui)), (3, vec!["Level 1".into(), "Level 2".into(), "Attack 2".to_string()]));
    // The cursor on the last page's tab, which goes with its page: on the tab of the page shown.
    p.act(Action::Cancel(None));
    p.show_page(0);
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: -1 });
    p.act(Action::Move { pane: None, by: 2 });
    let g = ui.global::<crate::GridState>();
    assert_eq!(g.get_page_cursor(), 2);
    relist(&mut p, &[11, 12, 13, 21, 23]);
    assert_eq!((pages(ui), names(ui)), (vec!["Pedal".to_string()], vec!["Volume".into(), "Cutoff".to_string()]));
    assert_eq!(g.get_page_cursor(), -1, "one page has no row of tabs");
    // Nothing of the layout is left: the generated editor, with no line that says the display is too small.
    relist(&mut p, &[1, 3, 11, 12, 13, 21, 23]);
    assert_eq!((pages(ui), g.get_message().to_string()), (vec!["Out".into(), "Filter".into(), "OP2".to_string()], String::new()));
}

// #909: tabs named by their parameters' modules follow the model's: the plugin lists its parameters again and the tabs are
// renamed; the tab shown stays by its title, or by its place where that title is gone.
#[test]
fn tabs_titled_from_the_module_follow_it() {
    fit_to_window();
    let page = |id: u64| json!({"id": format!("div-{id}"), "title": format!("Division {id}"), "titleFromModule": true, "elements": [{"element": "switch", "parameter": {"id": id}}]});
    let layout = json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 600, "height": 300}},
        "pages": [{"id": "stops", "title": "Stops", "pages": [page(1), page(2), page(3)]}]})
    .to_string();
    let stops = |modules: [&str; 3]| {
        let ps: Vec<_> = modules.iter().zip(1..).map(|(m, id)| param(id, &format!("Stop {id}"), m, "", 0, 1., true)).collect();
        json!({"parameters": ps})
    };
    let tabs = |ui: &Shell| ui.global::<crate::GridState>().get_tabs().iter().map(|t| t.to_string()).collect::<Vec<_>>();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open_list(&mut s, vec![layout.clone()], stops(["Stops/Great", "Stops/Swell", ""]));
    assert_eq!(tabs(ui), ["Great", "Swell", "Division 3"]);
    p.act(Action::Page(1));
    assert_eq!(names(ui), ["Stop 2"]);
    let relist = |p: &mut crate::params::Screen, list: serde_json::Value| {
        p.reply(Request::List, Ok(list));
        p.shown();
    };
    relist(&mut p, stops(["Stops/Grand-Orgue", "Stops/Récit", "Stops/Pédale"]));
    assert_eq!((tabs(ui), names(ui)), (vec!["Grand-Orgue".into(), "Récit".into(), "Pédale".to_string()], vec!["Stop 2".to_string()]));
    relist(&mut p, stops(["Stops/Récit", "Stops/Positif", "Stops/Pédale"]));
    assert_eq!(names(ui), ["Stop 1"], "Récit is the first now");
    // A plugin of many parameters that gives no modules: those the generated editor makes from the names are not the plugin's.
    let many: Vec<_> = (1..=30).map(|id| param(id, &format!("Osc {id}"), "", "", u64::from(id), 1., true)).collect();
    let _p = open_list(&mut s, vec![layout], json!({"parameters": many}));
    assert_eq!(tabs(ui), ["Division 1", "Division 2", "Division 3"]);
}

// A row of cells whose controls are all hidden takes no room, as one hidden by its rules.
#[test]
fn a_placed_row_of_hidden_controls_takes_no_room() {
    fit_to_window();
    let at = |id: u64, y: u64| json!({"element": "knob", "parameter": {"id": id}, "place": {"x": 0, "y": y, "w": 3, "h": 1}});
    let layout = json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": "full", "min": {"width": 600, "height": 300}}, "pages": [
        {"id": "p", "title": "P", "elements": [at(1, 0), at(3, 1), at(11, 2)]}]})
    .to_string();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let gap = |ui: &Shell| {
        let tiles: Vec<_> = ui.global::<crate::GridState>().get_tiles().iter().collect();
        let (first, last) = (&tiles[0], &tiles[tiles.len() - 1]);
        last.y - first.y - first.h
    };
    let p = open(&mut s, vec![layout.clone()]);
    let whole = gap(ui);
    drop(p);
    let _p = open_list(&mut s, vec![layout], hiding(list(), &[3]));
    assert_eq!(names(ui), ["Volume", "Level 1"]);
    assert!(gap(ui) < 20. && whole > 80., "{} apart, {whole} with the row between", gap(ui));
}

// #908: On/Off buttons on one-line rows are one size and in one place in their tiles, whatever the names' lengths.
#[test]
fn switch_buttons_are_one_size_whatever_the_names() {
    fit_to_window();
    let stops = ["Oboe", "Contra Violone Celeste 16'", "Principal 8'"];
    let mut ps: Vec<_> = (0..36u64).map(|k| param(k as u32 + 1, stops[((k + k / 3) % 3) as usize], &format!("S{k}"), "", 0, 1., true)).collect();
    ps.iter_mut().for_each(|p| p["defaultValue"] = json!(1.0)); // no edited mark, which has the accent too
    let tiles: Vec<_> = (0..36u64).map(|k| json!({"element": "switch", "parameter": {"id": k + 1}, "place": {"x": k % 3 * 4, "y": k / 3, "w": 4, "h": 1}})).collect();
    let layout = json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": "full", "min": {"width": 600, "height": 300}, "grid": {"columns": 12, "rows": 12}}, "pages": [{"id": "s", "title": "Stops", "elements": tiles}]}).to_string();
    let mut s = Screen::new();
    let mut p = open_list(&mut s, vec![layout], json!({"parameters": ps}));
    let on: Vec<_> = (1..=36).map(|id| json!({"node": 2, "param": id, "value": 1.0})).collect();
    p.reply(Request::Values, Ok(json!({"values": on})));
    p.shown();
    s.frame();
    png(&s, "switch-tiles");
    let ui = &s.ui;
    let g = ui.global::<crate::GridState>();
    assert!(g.get_tiles().iter().all(|t| t.line && t.kind == 3 && t.on), "rows of lit switches, on a line each");
    // Where a picture row has the accent, from its first to its last pixel within each of the three columns.
    let accent = ui.global::<crate::Theme>().get_accent();
    let lit = |x: usize, y: usize| {
        let c = s.pixels[y * s.w + x];
        (c.r, c.g, c.b) == (accent.red(), accent.green(), accent.blue())
    };
    let tiles: Vec<_> = g.get_tiles().iter().collect();
    let left = (s.w as f32 - g.get_view_width()) / 2.;
    let mut spans = std::collections::BTreeMap::new();
    for y in 100..s.h {
        let row: Vec<Option<(usize, usize)>> = tiles[..3]
            .iter()
            .map(|t| {
                let from = (left + t.x).round() as usize;
                let on: Vec<usize> = (0..t.w as usize).filter(|dx| lit(from + dx, y)).collect();
                Some((*on.first()?, *on.last()?))
            })
            .collect();
        if row.iter().any(Option::is_some) {
            *spans.entry(row).or_insert(0) += 1;
        }
    }
    assert!(!spans.is_empty(), "no lit button found");
    for row in spans.keys() {
        let ends: Vec<(i32, i32)> = row.iter().map(|r| r.map_or((-99, -99), |(a, b)| (a as i32, b as i32))).collect();
        assert!(ends.iter().all(|e| (e.0 - ends[0].0).abs() <= 1 && (e.1 - ends[0].1).abs() <= 1), "the three columns differ: {row:?}");
    }
}

// A plugin's own UI as window.info reports it (RFC 0048 step 3): the pick for the page's room, the calm line when its
// screen is too large for the display, and the bar's toggle between it and the generated editor.
#[test]
fn the_plugins_own_screen_is_picked_for_the_room_and_toggled() {
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = open(&mut s, vec![]);
    let message = || ui.global::<crate::GridState>().get_message().to_string();
    let own = |tools: Vec<crate::topbar::Tool>| tools.into_iter().find(|t| t.label == "Plugin's screen").map(|t| t.on);
    assert_eq!(own(p.bar_tools()), None, "no UI of its own, no toggle");
    let block = json!({"modules": [{"platforms": [oscairn_package::rules::platform()], "path": "ui/{platform}/fm-ui"}], "modes": [{"id": "full", "min": [960, 560]}], "prefer": "custom"});
    // An answer for another node is not this page's.
    p.reply(Request::OwnUi(3), Ok(json!({"available": false, "ui": block, "uiModule": true})));
    assert_eq!(own(p.bar_tools()), None);
    p.reply(Request::OwnUi(2), Ok(json!({"available": false, "ui": block, "uiModule": true})));
    let at = |s: &mut Screen, p: &mut crate::params::Screen, w, h| {
        s.resize(w, h);
        s.frame();
        p.shown();
        s.frame();
    };
    at(&mut s, &mut p, 1920, 1080);
    assert!(matches!(p.own_pick(), oscairn_package::ui::Pick::Custom { mode: 0, module: 0 }), "{:?}", p.own_pick());
    assert_eq!(own(p.bar_tools()), Some(true));
    // Smaller than its only mode: the generated editor, and the calm line in its header.
    at(&mut s, &mut p, 640, 360);
    assert_eq!(p.own_pick(), oscairn_package::ui::Pick::Generated(oscairn_package::ui::Why::TooSmall));
    assert_eq!(message(), "This plugin's own screen needs a larger display.");
    // The bar's toggle: the generated editor by choice, no line; and back.
    let i = p.bar_tools().iter().position(|t| t.label == "Plugin's screen").unwrap();
    p.tool(i);
    assert_eq!((own(p.bar_tools()), message()), (Some(false), String::new()));
    p.tool(i);
    assert_eq!(message(), "This plugin's own screen needs a larger display.");
    // A block that breaks the rules is read as no UI of its own.
    p.reply(Request::OwnUi(2), Ok(json!({"ui": {"modules": block["modules"], "modes": [{"id": "full", "min": [0, 0]}]}})));
    assert_eq!((own(p.bar_tools()), message()), (None, String::new()));
}

/// #1035 (7): Two envelope ViewPanels with layout `"label"` values display their distinct labels ("Amp Env",
/// "Filter Env") instead of both showing hardcoded "Envelope".
#[test]
fn view_panels_display_distinct_layout_labels() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let env_params = |base_id: u32, module: &str, view: u64| -> Vec<serde_json::Value> {
        ["attack", "decay", "sustain", "release"]
            .iter()
            .enumerate()
            .map(|(k, f)| {
                let mut e = param(base_id + k as u32, f, module, f, 1, 1., false);
                e["view"] = json!(view);
                e
            })
            .collect()
    };
    let mut all = env_params(10, "Amp", 1);
    all.extend(env_params(20, "Filter", 2));
    let params_list = json!({"parameters": all});
    let text = json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 100, "height": 50}},
        "pages": [{"id": "envs", "title": "Envelopes", "elements": [
            {"element": "label", "text": "Amp Env"},
            {"element": "knob", "parameter": {"id": 10}},
            {"element": "knob", "parameter": {"id": 11}},
            {"element": "knob", "parameter": {"id": 12}},
            {"element": "knob", "parameter": {"id": 13}},
            {"element": "label", "text": "Filter Env"},
            {"element": "knob", "parameter": {"id": 20}},
            {"element": "knob", "parameter": {"id": 21}},
            {"element": "knob", "parameter": {"id": 22}},
            {"element": "knob", "parameter": {"id": 23}}]}]
    })
    .to_string();
    let _p = open_list(&mut s, vec![text], params_list);
    let titles: Vec<String> = ui.global::<crate::GridState>().get_panels().iter().map(|p| p.title.to_string()).collect();
    assert_eq!(titles, ["Amp Env", "Filter Env"], "each envelope ViewPanel must display its distinct label");

    // Also verify `"element": "view", "label": "Amp Env"` directly passes its label to ViewPanel.
    let view_text = json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 100, "height": 50}},
        "pages": [
            {"id": "a", "title": "Amp", "elements": [{"element": "view", "name": "envelope", "label": "Amp Env"}]},
            {"id": "f", "title": "Filter", "elements": [{"element": "view", "name": "envelope", "label": "Filter Env"}]}]
    })
    .to_string();
    let mut p = open_list(&mut s, vec![view_text], envelope_list());
    assert_eq!(ui.global::<crate::GridState>().get_panels().row_data(0).unwrap().title.as_str(), "Amp Env");
    p.show_page(1);
    s.frame();
    assert_eq!(ui.global::<crate::GridState>().get_panels().row_data(0).unwrap().title.as_str(), "Filter Env");
}

/// #1035 audit: A named Filter/LFO group preserves its dynamic `"  ·  ..."` suffix, and a multi-panel group keeps
/// distinct default panel titles rather than clobbering every panel with the group heading.
#[test]
fn view_panel_titles_preserve_dynamic_suffix_and_multi_panel_groups() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let params_list = json!({"parameters": [
        param(1, "Cutoff", "F", "", 0, 1., false),
        param(2, "Resonance", "F", "", 1, 1., false),
        param(3, "Filter Type", "F", "", 2, 3., true),
        param(4, "Wave", "L", "", 0, 3., true),
        param(5, "Rate", "L", "", 1, 1., false),
        param(6, "Cutoff", "M", "", 0, 1., false),
        param(7, "Resonance", "M", "", 1, 1., false),
        param(8, "Attack", "M", "", 2, 1., false),
        param(9, "Decay", "M", "", 3, 1., false),
        param(10, "Sustain", "M", "", 4, 1., false),
        param(11, "Release", "M", "", 5, 1., false),
    ]});
    let text = json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 100, "height": 50}},
        "pages": [
            {"id": "single", "title": "Single", "elements": [
                {"element": "label", "text": "Main Filter"},
                {"element": "knob", "parameter": {"id": 1}},
                {"element": "knob", "parameter": {"id": 2}},
                {"element": "list", "parameter": {"id": 3}},
                {"element": "label", "text": "Mod LFO"},
                {"element": "list", "parameter": {"id": 4}},
                {"element": "knob", "parameter": {"id": 5}}]},
            {"id": "multi", "title": "Multi", "elements": [
                {"element": "label", "text": "Voice"},
                {"element": "knob", "parameter": {"id": 6}},
                {"element": "knob", "parameter": {"id": 7}},
                {"element": "knob", "parameter": {"id": 8}},
                {"element": "knob", "parameter": {"id": 9}},
                {"element": "knob", "parameter": {"id": 10}},
                {"element": "knob", "parameter": {"id": 11}}]}]
    })
    .to_string();
    let mut p = open_list(&mut s, vec![text], params_list);
    p.reply(Request::Values, Ok(json!({"values": [{"node": 2, "param": 3, "value": 0.}, {"node": 2, "param": 4, "value": 0.}]})));
    p.reply(Request::Text(3, 0f64.to_bits()), Ok(json!({"text": "LP 12 dB"})));
    p.reply(Request::Text(4, 0f64.to_bits()), Ok(json!({"text": "Triangle"})));
    s.frame();
    let titles: Vec<String> = ui.global::<crate::GridState>().get_panels().iter().map(|p| p.title.to_string()).collect();
    assert_eq!(titles, ["Main Filter  \u{b7}  LP 12 dB", "Mod LFO  \u{b7}  Triangle"]);

    // Multi-panel group ("Voice" has both Filter and Envelope): keeps distinct panel titles instead of ["Voice", "Voice"].
    p.show_page(1);
    s.frame();
    let multi_titles: Vec<String> = ui.global::<crate::GridState>().get_panels().iter().map(|p| p.title.to_string()).collect();
    assert_eq!(multi_titles, ["Filter", "Envelope"]);
}
