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

fn list() -> serde_json::Value {
    json!({"parameters": [
        param(1, "Volume", "Master", "", 0, 1., false),
        param(2, "Output", "Out", "", 0, 1., true),
        param(3, "Cutoff", "Filter", "", 0, 1., false),
        param(4, "Mode", "Filter/Mode", "", 0, 3., true),
        param(11, "Level 1", "OP1", "operatorLevel", 1, 1., false),
        param(12, "Ratio 1", "OP1", "ratio", 1, 1., false),
        param(21, "Level 2", "OP2", "operatorLevel", 2, 1., false),
        param(22, "Ratio 2", "OP2", "ratio", 2, 1., false),
    ]})
}

fn reference(module: &str, field: &str, index: serde_json::Value) -> serde_json::Value {
    json!({"module": module, "field": field, "index": index})
}

/// Every element the renderer draws: a heading, the four controls, a value rule, a table.
fn full() -> String {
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

fn open(s: &mut Screen, layouts: Vec<String>) -> crate::params::Screen {
    s.ui.set_screen(7);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "FM");
    p.set_layouts(layouts);
    p.shown();
    sent(&mut p.out);
    p.reply(Request::List, Ok(list()));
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
    s.frame();
    png(&s, "plugin-layout-none");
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

#[test]
fn reading_a_layout_names_what_is_wrong() {
    let params = crate::grid::parse(&list());
    let err = |text: String| crate::plugin_layout::parse(&text, &params).unwrap_err();
    assert_eq!(err(full().replace("\"OP{i}\"", "\"OP9\"")), "no parameter OP9/operatorLevel/1");
    assert_eq!(err(full().replace("\"knob\"", "\"dial\"")), "unknown element \"dial\"");
    assert_eq!(err(full().replace("\"full\"", "\"huge\"")), "screen.mode is not full or compact");
    let l = crate::plugin_layout::parse(&full(), &params).unwrap();
    let c = crate::plugin_layout::parse(&compact(), &params).unwrap();
    let both = [c, l];
    assert_eq!(crate::plugin_layout::pick(&both, 1000., 500.), Some(1), "full first where it fits");
    assert_eq!(crate::plugin_layout::pick(&both, 500., 300.), Some(0));
    assert_eq!(crate::plugin_layout::pick(&both, 200., 100.), None);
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
    assert_eq!(one(reference("Pair", "", json!(0))).unwrap_err(), "parameter Pair/plain/0 is ambiguous: refer to it by id");
    assert_eq!(one(json!({"id": 6})), Ok(1));
    assert_eq!(one(json!({"id": 5})), Ok(0));
    assert_eq!(one(json!({"id": 7})).unwrap_err(), "no parameter with id 7");
}
