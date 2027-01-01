// SPDX-License-Identifier: AGPL-3.0-or-later
//! Non-touch (buttons, dial, encoders) reachability and editing across the four core plugin editors (#271, #289):
//! VA, Sampler, FM (both the layout pages and Option B operator-graph + element-table widgets), and Effects, on the
//! FANTOM-0 screen (800x480 at scale 1 and 1280x720 at scale 1.55 in Part Edit) and on desktop (1600x1000 at scale 1).

use super::tab_placement::{fixture, open, DESKTOP, FANTOM};
use super::*;
use crate::nav::Action;
#[cfg(feature = "widgets")]
use crate::params::Request;
use std::collections::HashSet;

const FANTOM_800: (usize, usize, f32) = (800, 480, 1.0);

fn list(name: &str) -> serde_json::Value {
    serde_json::from_str(&fixture(name)).unwrap()
}

/// A layout fixture with its minimum screen lowered to 640x340 (matching the shipping VA, Sampler, and Effects layouts).
fn layout_640(name: &str) -> String {
    let mut l: serde_json::Value = serde_json::from_str(&fixture(name)).unwrap();
    l["screen"]["min"] = json!({"width": 640, "height": 340});
    l.to_string()
}

fn page_names(ui: &Shell) -> Vec<String> {
    ui.global::<crate::GridState>().get_pages().iter().map(|p| p.to_string()).collect()
}

fn tiles(ui: &Shell) -> Vec<crate::GridTile> {
    ui.global::<crate::GridState>().get_tiles().iter().collect()
}

fn cursor_index(ui: &Shell) -> Option<usize> {
    tiles(ui).iter().position(|t| t.cursor)
}

/// Drains `p.out`, collecting `(param_id, value)` from `params.set` and parameter IDs published in `controllers.view`.
fn drain_out(p: &mut crate::params::Screen, published: &mut HashSet<u64>) -> Vec<(u64, f64)> {
    let mut sets = Vec::new();
    for (_, method, payload) in std::mem::take(&mut p.out) {
        if method == "params.set" {
            if let Some(arr) = payload["values"].as_array() {
                for v in arr {
                    if let (Some(id), Some(val)) = (v["param"].as_u64(), v["value"].as_f64()) {
                        sets.push((id, val));
                    }
                }
            }
        } else if method == "controllers.view" {
            if let Some(arr) = payload["screen"]["params"].as_array() {
                for entry in arr {
                    if let Some(id) = entry["param"].as_u64() {
                        published.insert(id);
                    }
                    if let Some(high) = entry["high"].as_u64() {
                        published.insert(high);
                    }
                }
            }
        }
    }
    sets
}

/// Walks every tile on the current page with the dial (`Action::Move { pane: None, by: 1 }`), edits each editable tile
/// without touch (buttons + dial), and records every edited parameter ID, published encoder parameter ID, and opened
/// item-picker ID.
fn walk_and_edit_page(
    s: &mut Screen,
    p: &mut crate::params::Screen,
    edited: &mut HashSet<u64>,
    published: &mut HashSet<u64>,
    pickers: &mut Vec<String>,
) {
    let ui = s.ui.clone_strong();
    let count = tiles(&ui).len();
    // Flush any pending controllers.view from opening/turning to this page.
    drain_out(p, published);
    if count == 0 {
        return;
    }
    for k in 0..count {
        p.act(Action::Move { pane: None, by: 1 });
        assert_eq!(cursor_index(&ui), Some(k), "dial reached tile {k} of {count}");
        let tile = tiles(&ui)[k].clone();
        drain_out(p, published);
        match tile.kind {
            // Switch or Button: Confirm toggles immediately.
            3 | 7 => {
                p.act(Action::Confirm(None));
                let sets = drain_out(p, published);
                assert!(!sets.is_empty(), "Confirm toggled switch/button tile {k} ({})", tile.name);
                for (id, _) in sets {
                    edited.insert(id);
                }
            }
            // List: Confirm opens the dropdown, dial moves one item, Confirm commits.
            4 => {
                p.act(Action::Confirm(None));
                assert!(ui.global::<crate::GridState>().get_list_open(), "Confirm opened list tile {k} ({})", tile.name);
                p.act(Action::Move { pane: None, by: 1 });
                p.act(Action::Confirm(None));
                let mut sets = drain_out(p, published);
                if sets.is_empty() {
                    // Already at the last item: move backward instead.
                    p.act(Action::Confirm(None));
                    p.act(Action::Move { pane: None, by: -1 });
                    p.act(Action::Confirm(None));
                    sets = drain_out(p, published);
                }
                assert!(!ui.global::<crate::GridState>().get_list_open(), "Confirm closed list tile {k} ({})", tile.name);
                assert!(!sets.is_empty(), "list tile {k} ({}) emitted params.set", tile.name);
                for (id, _) in sets {
                    edited.insert(id);
                }
            }
            // Item picker: Confirm opens the picker over the page.
            12 => {
                p.act(Action::Confirm(None));
                let pick = p.take_pick().unwrap_or_else(|| panic!("Confirm opened item picker {k} ({})", tile.name));
                pickers.push(pick.picker);
            }
            // Read-only value or keyboard display: skip editing.
            6 | 13 => {}
            // Slider (0), Knob (1), Buttons (2), Range (5), Drawbar (8), Stepper (9), etc.:
            // Confirm enters edit mode, dial moves +1 (or -1 if at max), Confirm commits.
            _ => {
                p.act(Action::Confirm(None));
                p.act(Action::Move { pane: None, by: 1 });
                let mut sets = drain_out(p, published);
                if sets.is_empty() {
                    p.act(Action::Move { pane: None, by: -1 });
                    sets = drain_out(p, published);
                }
                p.act(Action::Confirm(None));
                drain_out(p, published);
                assert!(!sets.is_empty(), "tile {k} ({}, kind {}) emitted params.set", tile.name, tile.kind);
                for (id, _) in sets {
                    edited.insert(id);
                }
            }
        }
    }
    // Also exercise 2D button arrows and left encoder on the page without panicking or losing focus.
    p.act(Action::Arrow { dx: -1, dy: 0 });
    p.act(Action::Move { pane: Some(0), by: 1 });
    assert!(cursor_index(&ui).is_some(), "arrow/encoder navigation keeps a valid cursor");
    s.frame();
}

/// Activates the top bar's "Generated editor" toggle via `Screen::tool`.
fn toggle_generated_editor(p: &mut crate::params::Screen) {
    let idx = p.bar_tools().iter().position(|t| t.label == "Generated editor").expect("Generated editor bar tool");
    p.tool(idx);
}

#[test]
fn va_editor_reaches_and_edits_every_parameter_without_touch_on_fantom_and_desktop() {
    let params = list("va-params.json");
    let expected: HashSet<u64> = params["parameters"].as_array().unwrap().iter().map(|q| q["id"].as_u64().unwrap()).collect();
    assert_eq!(expected.len(), 67, "VA fixture has 67 parameters");

    for (label, size, pane) in [("fantom-800", FANTOM_800, false), ("fantom-1280", FANTOM, true), ("desktop", DESKTOP, false)] {
        let (mut s, mut p) = open(&params, vec![layout_640("va-layout.json")], size, pane);
        let ui = s.ui.clone_strong();
        assert_eq!(page_names(&ui), ["Oscillators", "Filter", "Amp", "Envelopes", "LFOs", "Unison and mod"], "{label}: VA layout picked");

        let mut edited = HashSet::new();
        let mut published = HashSet::new();
        let mut pickers = Vec::new();
        let total_pages = page_names(&ui).len();
        for page in 0..total_pages {
            if page > 0 {
                p.act(Action::Page(1));
                s.frame();
            }
            walk_and_edit_page(&mut s, &mut p, &mut edited, &mut published, &mut pickers);
        }
        // Turn back to page 0 so its controllers.view is also captured (open() drains initial page 0 output).
        p.act(Action::Page(-(total_pages as i32)));
        drain_out(&mut p, &mut published);
        assert_eq!(edited, expected, "{label}: every VA parameter reached and edited without touch");
        assert_eq!(published, expected, "{label}: every VA parameter published to hardware encoders");

        // Verify Action::Reset restores a changed parameter back to its default.
        p.act(Action::Move { pane: None, by: 1 });
        p.act(Action::Reset);
        let resets = drain_out(&mut p, &mut published);
        assert!(!resets.is_empty(), "{label}: Reset restored the edited VA parameter");
    }
}

#[test]
fn sampler_editor_reaches_and_edits_every_parameter_without_touch_on_fantom_and_desktop() {
    let params = list("sampler-params.json");
    let all_ids: HashSet<u64> = params["parameters"].as_array().unwrap().iter().map(|q| q["id"].as_u64().unwrap()).collect();
    assert_eq!(all_ids.len(), 65, "Sampler fixture has 65 parameters");
    let layout_expected: HashSet<u64> = all_ids.iter().copied().filter(|&id| id != 26).collect();

    for (label, size, pane) in [("fantom-800", FANTOM_800, false), ("fantom-1280", FANTOM, true), ("desktop", DESKTOP, false)] {
        let (mut s, mut p) = open(&params, vec![layout_640("sampler-layout.json")], size, pane);
        let ui = s.ui.clone_strong();
        assert_eq!(page_names(&ui), ["Part", "Elements", "Filter", "Envelopes", "LFO", "Controllers"], "{label}: Sampler layout picked");

        let mut edited = HashSet::new();
        let mut published = HashSet::new();
        let mut pickers = Vec::new();
        let total_pages = page_names(&ui).len();
        for page in 0..total_pages {
            if page > 0 {
                p.act(Action::Page(1));
                s.frame();
            }
            walk_and_edit_page(&mut s, &mut p, &mut edited, &mut published, &mut pickers);
        }
        p.act(Action::Page(-(total_pages as i32)));
        drain_out(&mut p, &mut published);
        assert_eq!(edited, layout_expected, "{label}: all 64 Sampler layout parameters (including 32 element drawbars) edited without touch");
        assert_eq!(published, layout_expected, "{label}: all 64 Sampler layout parameters published to hardware encoders");

        // Toggle to Generated editor and confirm the remaining diagnostic parameter (id 26, Late Stream Sheds) is reachable too.
        toggle_generated_editor(&mut p);
        s.frame();
        assert!(
            tiles(&ui).iter().any(|t| t.name == "Late Stream Sheds"),
            "{label}: remaining Sampler parameter reachable in Generated editor"
        );
    }
}

#[test]
fn fm_editor_opens_operators_and_reaches_every_page_without_touch_on_fantom_and_desktop() {
    let params = list("fm-0.6.7-params.json");
    let fm_full = fixture("fm-layout.json");
    let fm_compact = fixture("fm-layout-compact.json");

    // Collect the 53 parameter IDs explicitly placed on Voice, Filter, and Part pages.
    let parsed_layout: serde_json::Value = serde_json::from_str(&fm_full).unwrap();
    let mut non_op_expected = HashSet::new();
    for page in &parsed_layout["pages"].as_array().unwrap()[1..] {
        for el in page["elements"].as_array().unwrap() {
            if let Some(id) = el["parameter"]["id"].as_u64() {
                non_op_expected.insert(id);
            }
        }
    }
    assert_eq!(non_op_expected.len(), 53, "FM Voice/Filter/Part pages hold 53 parameters");

    for (label, size, pane) in [("fantom-800", FANTOM_800, false), ("fantom-1280", FANTOM, true), ("desktop", DESKTOP, false)] {
        let (mut s, mut p) = open(&params, vec![fm_compact.clone(), fm_full.clone()], size, pane);
        let ui = s.ui.clone_strong();
        assert_eq!(page_names(&ui), ["Operators", "Voice", "Filter", "Part"], "{label}: FM opens on Operators with other pages one step away");
        assert_eq!(ui.global::<crate::GridState>().get_page(), 0, "{label}: starts on Operators page");

        // At rest on Operators: no unnecessary repaints and no engine spam.
        let mut published = HashSet::new();
        drain_out(&mut p, &mut published);
        s.frame();
        assert!(s.frame().is_none(), "{label}: FM Operators page does not repaint at rest");
        assert!(p.out.is_empty(), "{label}: FM Operators page sends zero engine requests at rest");

        // Step through Voice, Filter, and Part using Action::Page(1) and edit every parameter without touch.
        let mut edited = HashSet::new();
        let mut pickers = Vec::new();
        for _ in 1..4 {
            p.act(Action::Page(1));
            s.frame();
            walk_and_edit_page(&mut s, &mut p, &mut edited, &mut published, &mut pickers);
        }
        assert_eq!(edited, non_op_expected, "{label}: every FM Voice/Filter/Part parameter reached and edited without touch");
        assert!(non_op_expected.is_subset(&published), "{label}: every FM Voice/Filter/Part parameter published to encoders");

        // Toggle to Generated editor and confirm remaining FM parameters (e.g. Pitch EG / Operator details) are reachable.
        toggle_generated_editor(&mut p);
        s.frame();
        assert!(page_names(&ui).len() > 4, "{label}: Generated editor exposes all remaining FM parameter groups");
    }
}

#[test]
fn effects_editor_reaches_and_edits_every_parameter_without_touch_on_fantom_and_desktop() {
    let p = |id: u32, name: &str, max: f64, default: f64, stepped: bool| {
        json!({
            "id": id, "name": name, "module": "Effects", "field": "", "index": 0,
            "minimum": 0.0, "maximum": max, "defaultValue": default, "stepped": stepped,
            "flags": 0, "widget": "auto", "priority": 0, "group": 0
        })
    };
    let params = json!({"parameters": [
        // Reverb page (modeled on effects-rs/Layouts/org.oscairn.effects.reverb/layout.json)
        p(2, "Type", 3.0, 0.0, true),
        p(256, "Rev Time", 1.0, 0.4, false),
        p(257, "Initial Delay", 1.0, 0.1, false),
        p(258, "HPF", 1.0, 0.2, false),
        p(259, "LPF", 1.0, 0.8, false),
        p(260, "Mix", 1.0, 0.3, false),
        p(261, "Mod Enable", 1.0, 0.0, true),
        p(262, "Mod Depth", 1.0, 0.5, false),
        // EQ page
        p(512, "Low Gain", 1.0, 0.5, false),
        p(513, "Mid Freq", 1.0, 0.5, false),
        p(514, "Mid Gain", 1.0, 0.5, false),
        p(515, "High Gain", 1.0, 0.5, false),
        // Delay page
        p(768, "Tempo Sync", 1.0, 0.0, true),
        p(769, "Note Division", 5.0, 1.0, true),
        p(770, "Feedback", 1.0, 0.35, false),
        p(771, "Wet", 1.0, 0.25, false),
    ]});
    let expected: HashSet<u64> = params["parameters"].as_array().unwrap().iter().map(|q| q["id"].as_u64().unwrap()).collect();

    let layout = json!({
        "format": "oscairn.layout",
        "version": 1,
        "screen": {"mode": "full", "min": {"width": 640, "height": 340}},
        "pages": [
            {"id": "reverb", "title": "Reverb", "elements": [
                {"element": "list", "parameter": {"id": 2}},
                {"element": "item-picker", "id": "model", "type": "org.oscairn.effects.reverb-model", "label": "Model", "none": "Oscairn", "maxVersion": 1, "filter": {"field": "type", "param": 2}},
                {"element": "slider", "parameter": {"id": 256}},
                {"element": "slider", "parameter": {"id": 257}},
                {"element": "slider", "parameter": {"id": 258}},
                {"element": "slider", "parameter": {"id": 259}},
                {"element": "knob", "parameter": {"id": 260}},
                {"element": "switch", "parameter": {"id": 261}},
                {"element": "knob", "parameter": {"id": 262}, "visible": {"parameter": {"id": 261}, "value": 1}}
            ]},
            {"id": "eq", "title": "EQ", "elements": [
                {"element": "knob", "parameter": {"id": 512}},
                {"element": "knob", "parameter": {"id": 513}},
                {"element": "knob", "parameter": {"id": 514}},
                {"element": "slider", "parameter": {"id": 515}}
            ]},
            {"id": "delay", "title": "Delay", "elements": [
                {"element": "switch", "parameter": {"id": 768}},
                {"element": "list", "parameter": {"id": 769}},
                {"element": "slider", "parameter": {"id": 770}},
                {"element": "slider", "parameter": {"id": 771}}
            ]}
        ]
    })
    .to_string();

    for (label, size, pane) in [("fantom-800", FANTOM_800, false), ("fantom-1280", FANTOM, true), ("desktop", DESKTOP, false)] {
        let (mut s, mut p) = open(&params, vec![layout.clone()], size, pane);
        let ui = s.ui.clone_strong();
        assert_eq!(page_names(&ui), ["Reverb", "EQ", "Delay"], "{label}: Effects layout picked");

        let mut edited = HashSet::new();
        let mut published = HashSet::new();
        let mut pickers = Vec::new();

        // Reverb page: initially Mod Enable (261) is 0, so Mod Depth (262) is hidden by its visibility rule.
        assert!(!tiles(&ui).iter().any(|t| t.name == "Mod Depth"), "{label}: Mod Depth hidden while Mod Enable is off");
        walk_and_edit_page(&mut s, &mut p, &mut edited, &mut published, &mut pickers);
        assert_eq!(pickers, ["model"], "{label}: item-picker opened via Confirm");

        // Toggling Mod Enable to 1 in the UI immediately revealed Mod Depth (without waiting for an external params.changed).
        s.frame();
        let mod_depth_idx = tiles(&ui).iter().position(|t| t.name == "Mod Depth").expect("Mod Depth revealed when Mod Enable is on");
        while cursor_index(&ui) != Some(mod_depth_idx) {
            let cur = cursor_index(&ui).unwrap_or(0);
            let dir = if cur < mod_depth_idx { 1 } else { -1 };
            p.act(Action::Move { pane: None, by: dir });
        }
        p.act(Action::Confirm(None));
        p.act(Action::Move { pane: None, by: 2 });
        p.act(Action::Confirm(None));
        for (id, _) in drain_out(&mut p, &mut published) {
            edited.insert(id);
        }

        // EQ and Delay pages via Action::Page(1).
        for _ in 1..3 {
            p.act(Action::Page(1));
            s.frame();
            walk_and_edit_page(&mut s, &mut p, &mut edited, &mut published, &mut pickers);
        }
        p.act(Action::Page(-3));
        drain_out(&mut p, &mut published);

        assert_eq!(edited, expected, "{label}: every Effects parameter reached and edited without touch");
        assert_eq!(published, expected, "{label}: every Effects parameter published to hardware encoders");

        // Reset restores a changed parameter to its default.
        p.act(Action::Move { pane: None, by: 1 });
        p.act(Action::Reset);
        let resets = drain_out(&mut p, &mut published);
        assert!(!resets.is_empty(), "{label}: Reset restored the edited Effects parameter");
    }
}

#[cfg(feature = "widgets")]
#[test]
fn fm_operator_graph_and_element_table_widgets_work_without_touch_and_stay_quiet_at_rest() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct RestoreCap;
    impl Drop for RestoreCap {
        fn drop(&mut self) {
            crate::widgets::FRAME_CAP.with(|c| c.set(crate::widgets::MOST_FRAME));
        }
    }
    crate::widgets::FRAME_CAP.with(|c| c.set(std::time::Duration::from_secs(5)));
    let _restore = RestoreCap;
    crate::widgets::reset();

    let dir = std::env::temp_dir().join(format!("oscairn-fm-widgets-reach-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();

    // Operator graph widget modeled on oscairn/fm Layouts/widgets/algorithm.slint (#431, #289).
    let algorithm_slint = r#"import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
export component Algorithm inherits OscairnWidget {
    in property <[float]> values;
    in property <[string]> texts;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: 0.5, h: 0.25, label: "Algorithm", kind: "value", index: 0 },
        { x: 0.5, y: 0, w: 0.5, h: 0.25, label: "Feedback", kind: "value", index: 1 }
    ];
    Rectangle { background: Theme.surface; border-radius: Theme.radius; }
    Text { x: 4px; y: 4px; text: "Alg " + root.texts[0]; color: Theme.ink; }
    Text { x: root.width / 2; y: 4px; text: "FB " + root.texts[1]; color: Theme.ink; }
}
"#;

    // 8-row operator element table widget modeled on oscairn/fm Layouts/widgets/operators.slint (#431, #289).
    let operators_slint = r#"import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
export component Operators inherits OscairnWidget {
    in property <[float]> values;
    in property <[string]> texts;
    in property <[int]> steps;
    in property <int> selected: -1;
    out property <[Stop]> stops: [
        { x: 0, y: 0.0, w: 1, h: 0.125, label: "Operator 1", kind: "adjust", index: 0 },
        { x: 0, y: 0.125, w: 1, h: 0.125, label: "Operator 2", kind: "adjust", index: 2 },
        { x: 0, y: 0.25, w: 1, h: 0.125, label: "Operator 3", kind: "adjust", index: 4 },
        { x: 0, y: 0.375, w: 1, h: 0.125, label: "Operator 4", kind: "adjust", index: 6 },
        { x: 0, y: 0.5, w: 1, h: 0.125, label: "Operator 5", kind: "adjust", index: 8 },
        { x: 0, y: 0.625, w: 1, h: 0.125, label: "Operator 6", kind: "adjust", index: 10 },
        { x: 0, y: 0.75, w: 1, h: 0.125, label: "Operator 7", kind: "adjust", index: 12 },
        { x: 0, y: 0.875, w: 1, h: 0.125, label: "Operator 8", kind: "adjust", index: 14 }
    ];
    callback begin(int);
    callback set(int, float);
    callback end(int);
    callback choose(int);
    callback adjust(int, int);
    callback activate(int);
    property <int> armed: 0;
    adjust(stop, delta) => {
        root.choose(stop);
        root.begin(stop * 2 + root.armed);
        root.set(stop * 2 + root.armed, max(0, min(1, root.values[stop * 2 + root.armed] + delta * 0.05)));
        root.end(stop * 2 + root.armed);
    }
    activate(stop) => {
        if (root.selected == stop) { root.armed = Math.mod(root.armed + 1, 2); }
        root.choose(stop);
    }
    Rectangle { background: Theme.surface; border-radius: Theme.radius; }
}
"#;
    std::fs::write(dir.join("widgets/algorithm.slint"), algorithm_slint).unwrap();
    std::fs::write(dir.join("widgets/operators.slint"), operators_slint).unwrap();

    // Parameters: Algorithm (1), Feedback (2), 8 operators x (Level, Ratio) (10..26), Voice LFO Speed (30).
    let mut plist = vec![
        json!({"id": 1, "name": "Algorithm", "module": "FM", "minimum": 1.0, "maximum": 88.0, "defaultValue": 1.0, "stepped": true, "flags": 0, "widget": "auto", "priority": 0, "group": 0}),
        json!({"id": 2, "name": "Feedback", "module": "FM", "minimum": 0.0, "maximum": 7.0, "defaultValue": 0.0, "stepped": true, "flags": 0, "widget": "auto", "priority": 0, "group": 0}),
    ];
    let mut op_refs = Vec::new();
    for op in 0..8u32 {
        let lvl = 10 + op * 2;
        let ratio = 11 + op * 2;
        plist.push(json!({"id": lvl, "name": format!("Op {} Level", op + 1), "module": "Operators", "minimum": 0.0, "maximum": 99.0, "defaultValue": 50.0, "stepped": false, "flags": 0, "widget": "auto", "priority": 0, "group": 0}));
        plist.push(json!({"id": ratio, "name": format!("Op {} Ratio", op + 1), "module": "Operators", "minimum": 0.0, "maximum": 31.0, "defaultValue": 1.0, "stepped": true, "flags": 0, "widget": "auto", "priority": 0, "group": 0}));
        op_refs.push(json!({"id": lvl}));
        op_refs.push(json!({"id": ratio}));
    }
    plist.push(json!({"id": 30, "name": "LFO Speed", "module": "Voice", "minimum": 0.0, "maximum": 99.0, "defaultValue": 30.0, "stepped": false, "flags": 0, "widget": "auto", "priority": 0, "group": 0}));
    let parameters = json!({"parameters": plist});

    let layout = json!({
        "format": "oscairn.layout",
        "version": 2,
        "screen": {"mode": "compact", "min": {"width": 480, "height": 270}, "grid": {"columns": 12, "rows": 6}},
        "pages": [
            {"id": "operators", "title": "Operators", "elements": [
                {"element": "selection", "id": "operator", "count": 8, "label": "Operator", "place": {"x": 0, "y": 5, "w": 1, "h": 1}, "visible": {"parameter": {"id": 30}, "value": -1}},
                {"element": "widget", "source": "widgets/algorithm.slint", "component": "Algorithm", "api": 1,
                 "parameters": [{"id": 1}, {"id": 2}],
                 "fallback": {"element": "knob", "parameter": {"id": 1}},
                 "place": {"x": 0, "y": 0, "w": 6, "h": 6}},
                {"element": "widget", "source": "widgets/operators.slint", "component": "Operators", "api": 1, "selection": "operator",
                 "parameters": op_refs,
                 "fallback": {"element": "knob", "parameter": {"id": 10}},
                 "place": {"x": 6, "y": 0, "w": 6, "h": 6}}
            ]},
            {"id": "voice", "title": "Voice", "elements": [
                {"element": "knob", "label": "LFO Speed", "parameter": {"id": 30}, "place": {"x": 0, "y": 0, "w": 3, "h": 2}}
            ]}
        ]
    })
    .to_string();

    for (label, (w, h, scale), part_edit) in [("fantom-800", FANTOM_800, true), ("desktop", DESKTOP, false)] {
        crate::widgets::reset();
        let mut s = Screen::sized(w, h);
        s.set_scale(scale);
        let edit_tiles: Vec<crate::EditTile> = if part_edit {
            ["PART", "FM"].iter().enumerate().map(|(k, n)| crate::EditTile { name: (*n).into(), kind: k as i32, ..Default::default() }).collect()
        } else {
            vec![]
        };
        s.ui.global::<crate::EditState>().set_tiles(slint::ModelRc::new(slint::VecModel::from(edit_tiles)));
        s.ui.set_screen(7);
        app_theme(&s);
        let p = Rc::new(RefCell::new(crate::params::Screen::new(&s.ui)));
        {
            let mut q = p.borrow_mut();
            q.open(3, "FM");
            q.set_plugin("org.oscairn.fm", "0.7.1", Some(dir.clone()));
            q.set_layouts(vec![layout.clone()]);
            q.shown();
            q.reply(Request::List, Ok(parameters.clone()));
            let vals: Vec<serde_json::Value> = parameters["parameters"].as_array().unwrap().iter().map(|q| json!({"node": 3, "param": q["id"], "value": q["defaultValue"]})).collect();
            q.reply(Request::Values, Ok(json!({"values": vals})));
        }
        let g = s.ui.global::<crate::GridState>();
        let c = p.clone();
        g.on_resized(move || c.borrow_mut().shown());
        let c = p.clone();
        g.on_widget_input(move || c.borrow_mut().widget_input());
        s.frame();
        p.borrow_mut().shown();
        while crate::widgets::idle() {}
        s.frame();
        s.frame();
        p.borrow_mut().out.clear();

        // Opening FM shows Operators first, and stays completely quiet at rest.
        assert_eq!(page_names(&s.ui), ["Operators", "Voice"], "{label}: opens on Operators");
        assert!(s.frame().is_none(), "{label}: zero repaints at rest with FM widgets");
        assert!(p.borrow().out.is_empty(), "{label}: zero engine requests at rest with FM widgets");

        // Walk every stop on the Operators page with the dial: Algorithm, Feedback, Operator 1..8.
        let mut seen = Vec::new();
        for _ in 0..10 {
            p.borrow_mut().act(Action::Move { pane: None, by: 1 });
            let cur = tiles(&s.ui).into_iter().find(|t| t.cursor).expect("cursor on widget stop");
            seen.push(cur.name.to_string());
        }
        assert_eq!(
            seen,
            ["Algorithm", "Feedback", "Operator 1", "Operator 2", "Operator 3", "Operator 4", "Operator 5", "Operator 6", "Operator 7", "Operator 8"],
            "{label}: dial reaches operator graph and every row of the element table"
        );

        // Right encoder edits Operator 8 Level directly; Confirm cycles armed column to Ratio, and dial edits Ratio.
        let mut published = HashSet::new();
        p.borrow_mut().out.clear();
        p.borrow_mut().act(Action::Move { pane: Some(1), by: 1 });
        let sets_lvl = drain_out(&mut p.borrow_mut(), &mut published);
        assert!(sets_lvl.iter().any(|(id, _)| *id == 24), "{label}: right encoder edited Operator 8 Level (24): {sets_lvl:?}");

        // Press Confirm on already-selected Operator 8 -> arms Ratio (column 1), then dial edits Ratio (25).
        p.borrow_mut().act(Action::Confirm(None));
        p.borrow_mut().act(Action::Move { pane: None, by: 1 });
        p.borrow_mut().act(Action::Confirm(None));
        let sets_ratio = drain_out(&mut p.borrow_mut(), &mut published);
        assert!(sets_ratio.iter().any(|(id, _)| *id == 25), "{label}: Confirm + dial edited Operator 8 Ratio (25): {sets_ratio:?}");

        // One step away: Page(1) opens Voice and edits LFO Speed (30) without touch.
        p.borrow_mut().act(Action::Page(1));
        s.frame();
        p.borrow_mut().act(Action::Move { pane: None, by: 1 });
        p.borrow_mut().act(Action::Confirm(None));
        p.borrow_mut().act(Action::Move { pane: None, by: 2 });
        p.borrow_mut().act(Action::Confirm(None));
        let voice_sets = drain_out(&mut p.borrow_mut(), &mut published);
        assert!(voice_sets.iter().any(|(id, _)| *id == 30), "{label}: Voice page one step away and editable: {voice_sets:?}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}
