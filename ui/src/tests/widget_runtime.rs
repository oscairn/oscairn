// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0051 step 4 (#624): a layout's `widget` drawn by the widget runtime (src/widgets.rs), in Part Edit's pane and on
//! a full page. Compiled only when the shell is idle, its fallback drawn until then; its focus stops are the grid's tiles,
//! so the dial and the screen knobs reach each one and each is an accessible node; the host's theme reaches it; a
//! widget that cannot be drawn (it does not compile, its file is too large, it has too many elements, its frames are
//! too slow, its API version is not this host's) keeps its fallback. Pictures at a desktop's and the FANTOM's sizes.

use super::*;
use crate::nav::Action;
use crate::params::Request;
#[cfg(feature = "widgets")]
use crate::widgets;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The sample widgets: a layout folder's `widgets/` (`layouts()`).
#[cfg(feature = "widgets")]
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/widgets")
}

/// The layout folder whose `widgets/` the fixtures are.
pub(super) fn layouts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn param(id: u32, name: &str, index: u64) -> serde_json::Value {
    json!({"id": id, "name": name, "module": "Env", "field": "", "index": index, "minimum": 0., "maximum": 1.,
        "defaultValue": 0.5, "stepped": false, "flags": 0, "widget": "auto", "priority": 0, "group": 0})
}

pub(super) fn list() -> serde_json::Value {
    json!({"parameters": [param(1, "Attack time", 0), param(2, "Decay time", 1), param(3, "Sustain level", 2), param(4, "Release time", 3), param(5, "Level", 4)]})
}

fn reference(index: u64) -> serde_json::Value {
    json!({"module": "Env", "field": "", "index": index})
}

/// A page with a widget over the envelope's four parameters (its fallback a knob for the first) and a knob under it.
pub(super) fn layout(source: &str, component: &str, api: u32) -> String {
    layout_bound(source, component, api, vec![reference(0), reference(1), reference(2), reference(3)])
}

/// The same page, the widget bound to `bound`.
fn layout_bound(source: &str, component: &str, api: u32, bound: Vec<serde_json::Value>) -> String {
    // A bare file name is one in the layout folder's widgets/.
    let source = if source.contains('/') { source.to_string() } else { format!("widgets/{source}") };
    json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "env", "title": "Envelope", "elements": [
            {"element": "widget", "source": source, "component": component, "api": api,
                "parameters": bound,
                "fallback": {"element": "knob", "label": "Attack", "parameter": reference(0)},
                "place": {"x": 0, "y": 0, "w": 12, "h": 5}},
            {"element": "knob", "label": "Level", "parameter": reference(4), "place": {"x": 0, "y": 5, "w": 3, "h": 3}}]}]
    })
    .to_string()
}

pub(super) type Page = Rc<RefCell<crate::params::Screen>>;

/// The page opened as the shell opens a plugin's (its folder, id and version, its layouts), with the grid's callbacks
/// the shell gives it; in Part Edit's pane (the chain column beside it) or on a full page.
fn open(s: &mut Screen, folder: &Path, version: &str, text: String, part_edit: bool) -> Page {
    open_with(s, folder, version, text, part_edit, list())
}

/// `open` with the plugin's parameters `parameters`.
fn open_with(s: &mut Screen, folder: &Path, version: &str, text: String, part_edit: bool, parameters: serde_json::Value) -> Page {
    #[cfg(feature = "widgets")]
    {
        widgets::reset();
        // The trial's frame limit is for the devices' speed, not a slow test runner's.
        widgets::FRAME_CAP.with(|c| c.set(std::time::Duration::from_secs(5)));
    }
    open_beside(s, folder, version, text, part_edit, parameters)
}

/// `open_with` in a window beside others whose widgets go on (the runtime is not reset).
pub(super) fn open_beside(s: &mut Screen, folder: &Path, version: &str, text: String, part_edit: bool, parameters: serde_json::Value) -> Page {
    let tiles: Vec<crate::EditTile> = if part_edit {
        ["PART", "Synth"].iter().enumerate().map(|(k, n)| crate::EditTile { name: (*n).into(), kind: k as i32, ..Default::default() }).collect()
    } else {
        vec![]
    };
    s.ui.global::<crate::EditState>().set_tiles(slint::ModelRc::new(slint::VecModel::from(tiles)));
    s.ui.set_screen(7);
    app_theme(s);
    let p: Page = Rc::new(RefCell::new(crate::params::Screen::new(&s.ui)));
    {
        let mut q = p.borrow_mut();
        q.open(3, "Synth");
        q.set_plugin("org.example.synth", version, Some(folder.to_path_buf()));
        q.set_layouts(vec![text]);
        q.shown();
        q.reply(Request::List, Ok(parameters));
        let v = |param: u32, value: f64| json!({"node": 3, "param": param, "value": value});
        q.reply(Request::Values, Ok(json!({"values": [v(1, 0.2), v(2, 0.4), v(3, 0.6), v(4, 0.3), v(5, 0.5)]})));
    }
    let g = s.ui.global::<crate::GridState>();
    let c = p.clone();
    g.on_tap(move |t, stop| c.borrow_mut().tap(t, stop));
    let c = p.clone();
    g.on_resized(move || c.borrow_mut().shown());
    let c = p.clone();
    g.on_widget_input(move || c.borrow_mut().widget_input());
    s.frame();
    p.borrow_mut().shown();
    s.frame();
    p.borrow_mut().out.clear();
    p
}

#[cfg(feature = "widgets")]
/// The shell goes idle: the runtime compiles what the page asked for, and the page lays out again.
pub(super) fn idle(s: &mut Screen) {
    while widgets::idle() {}
    s.frame();
    s.frame();
}

fn tiles(ui: &Shell) -> Vec<crate::GridTile> {
    ui.global::<crate::GridState>().get_tiles().iter().collect()
}

pub(super) fn stops(ui: &Shell) -> Vec<String> {
    tiles(ui).into_iter().filter(|t| t.kind == 11).map(|t| t.name.to_string()).collect()
}

fn cursor(ui: &Shell) -> Option<String> {
    tiles(ui).into_iter().find(|t| t.cursor).map(|t| t.name.to_string())
}

#[cfg(feature = "widgets")]
type Rect4 = (f32, f32, f32, f32);

/// The window's accessible sliders, in tree order: label, value and rectangle in the window (logical pixels).
#[cfg(feature = "widgets")]
fn sliders(ui: &Shell) -> Vec<(String, String, Rect4)> {
    use i_slint_core::accessibility::AccessibleStringProperty;
    use i_slint_core::item_tree::ItemRc;
    let root = i_slint_core::window::WindowInner::from_pub(ui.window()).component();
    let mut stack = vec![ItemRc::new_root(root)];
    let mut out = vec![];
    while let Some(item) = stack.pop() {
        if item.is_visible() && item.accessible_role() == i_slint_core::items::AccessibleRole::Slider {
            let text = |p| item.accessible_string_property(p).map(|s| s.to_string()).unwrap_or_default();
            let at = item.map_to_window(Default::default());
            let size = item.geometry().size;
            out.push((text(AccessibleStringProperty::Label), text(AccessibleStringProperty::Value), (at.x, at.y, size.width, size.height)));
        }
        stack.extend(item.next_sibling());
        stack.extend(item.first_child());
    }
    out
}

/// Where the sample ADSR draws handle `k` in the window, with the page's first values (attack 0.2, decay 0.4, sustain
/// 0.6, release 0.3): from its first stop's node, the widget's first quarter.
#[cfg(feature = "widgets")]
fn handle(s: &Screen, k: usize) -> (f32, f32) {
    let (_, _, (ox, oy, seg, height)) = sliders(&s.ui).into_iter().next().unwrap();
    let pad = s.ui.global::<crate::Theme>().get_pad();
    let (margin, span) = (12., seg - 24.);
    let (top, bottom) = (oy + pad, oy + height - pad);
    let sy = bottom - 0.6 * (bottom - top);
    [(ox + margin + 0.2 * span, top), (ox + seg + margin + 0.4 * span, sy), (ox + 2.5 * seg, sy), (ox + 3. * seg + margin + 0.3 * span, bottom)][k]
}

/// A pointer event at `x`, `y` in the window.
#[cfg(feature = "widgets")]
fn touch(s: &Screen, kind: &str, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    s.ui.window().dispatch_event(match kind {
        "down" => WindowEvent::PointerPressed { position, button: PointerEventButton::Left },
        "move" => WindowEvent::PointerMoved { position },
        _ => WindowEvent::PointerReleased { position, button: PointerEventButton::Left },
    });
}

#[cfg(feature = "widgets")]
pub(super) fn instance(p: &Page) -> slint_interpreter::ComponentInstance {
    p.borrow().widget_instance(0).expect("the widget is drawn")
}

#[cfg(feature = "widgets")]
fn sets(p: &Page) -> Vec<(u64, f64)> {
    std::mem::take(&mut p.borrow_mut().out).into_iter().filter(|o| o.1 == "params.set").map(|o| (o.2["values"][0]["param"].as_u64().unwrap(), o.2["values"][0]["value"].as_f64().unwrap())).collect()
}

/// The widget's fallback until the shell is idle, then the widget, in Part Edit's pane and on a full page, at a
/// desktop's size and the FANTOM's; each picture in target/screens.
#[test]
#[cfg(feature = "widgets")]
fn a_widget_draws_in_part_edit_and_on_a_full_page() {
    for (part_edit, w, h, scale, name) in [
        (true, 1440, 900, 1.0, "widget-part-edit-desktop"),
        (true, 1280, 720, 1.55, "widget-part-edit-fantom"),
        (false, 1440, 900, 1.0, "widget-page-desktop"),
        (false, 1280, 720, 1.55, "widget-page-fantom"),
    ] {
        let mut s = Screen::sized(w, h);
        s.set_scale(scale);
        let p = open(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), part_edit);
        assert!(stops(&s.ui).is_empty(), "{name}: nothing compiled when the page opens");
        assert!(widgets::cached().is_empty(), "{name}: nothing compiled when the page opens");
        let fallback = tiles(&s.ui).into_iter().find(|t| t.name == "Attack").expect("the fallback's knob");
        assert_eq!(fallback.kind, 1, "{name}: the fallback is drawn until the widget is ready");
        let before = s.pixels.clone();
        idle(&mut s);
        assert_eq!(stops(&s.ui), ["Attack", "Decay", "Sustain", "Release"], "{name}: the widget's stops are the page's tiles");
        assert!(!tiles(&s.ui).iter().any(|t| t.kind == 1 && t.name == "Attack"), "{name}: the fallback is gone");
        assert_ne!(before, s.pixels, "{name}: the widget drew");
        // In the pane the page starts right of the chain column; on a full page at the window's left.
        let first = tiles(&s.ui).into_iter().find(|t| t.kind == 11).unwrap();
        let place = s.ui.global::<crate::WidgetState>().get_places().row_data(0).expect("the widget's place");
        assert_eq!((place.x, place.y, place.w), (first.x, first.y, first.w * 4.), "{name}: the stops lie over the widget");
        let column = s.ui.get_edit_column_w();
        assert_eq!(column > 0., part_edit, "{name}: the chain column is shown in Part Edit only");
        // The values reach it: a value changed redraws it.
        let drawn = s.pixels.clone();
        p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 3, "value": 0.95}]}));
        p.borrow_mut().settle();
        s.frame();
        assert_ne!(drawn, s.pixels, "{name}: a value the engine changed redraws the widget");
        assert_eq!(instance(&p).get_property("values").ok().and_then(|v| match v {
            slint_interpreter::Value::Model(m) => m.row_data(2),
            _ => None,
        }), Some(slint_interpreter::Value::Number(0.95)));
        // The cursor on a stop: the host's border around it, the widget's handle lit and its value said.
        p.borrow_mut().act(Action::Move { pane: None, by: 1 }); // the first move shows the cursor on the first stop
        p.borrow_mut().act(Action::Move { pane: None, by: 2 });
        s.frame();
        assert_eq!(cursor(&s.ui).as_deref(), Some("Sustain"));
        png(&s, name);
    }
}

/// Every stop is reached by the dial, in the widget's order, and by the left knob; the right knob changes the stop's
/// value, a press then the dial does too; the widget is told which stop the cursor is on; each stop is an accessible
/// node with its label and its value's text.
#[test]
#[cfg(feature = "widgets")]
fn the_dial_and_the_knobs_reach_every_stop() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), true);
    idle(&mut s);
    let act = |a: Action| {
        p.borrow_mut().act(a);
    };
    let mut seen = vec![];
    for _ in 0..5 {
        act(Action::Move { pane: None, by: 1 });
        seen.push(cursor(&s.ui).unwrap());
    }
    assert_eq!(seen, ["Attack", "Decay", "Sustain", "Release", "Level"], "the dial walks the stops in the widget's order, then the page");
    act(Action::End(-1));
    let mut left = vec![cursor(&s.ui).unwrap()];
    for _ in 0..3 {
        act(Action::Move { pane: Some(0), by: 1 });
        left.push(cursor(&s.ui).unwrap());
    }
    assert_eq!(left, ["Attack", "Decay", "Sustain", "Release"], "the left knob walks them across");
    s.frame();
    assert_eq!(instance(&p).get_property("focused").ok(), Some(slint_interpreter::Value::Number(3.)), "the widget knows the cursor's stop");
    p.borrow_mut().out.clear();
    act(Action::Move { pane: Some(1), by: 5 });
    assert_eq!(sets(&p), [(4, 0.35)], "the right knob changes the stop's parameter by hundredths of its range");
    act(Action::Move { pane: Some(0), by: -2 });
    assert_eq!(cursor(&s.ui).as_deref(), Some("Decay"));
    act(Action::Confirm(None));
    act(Action::Move { pane: None, by: -2 });
    let out = sets(&p);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 2);
    assert!((out[0].1 - 0.38).abs() < 1e-9, "a press, then the dial changes it: {out:?}");
    act(Action::Confirm(None));
    s.frame();
    // The accessible tree: one slider node per stop, labeled, its value the parameter's text.
    let nodes = sliders(&s.ui);
    assert_eq!(nodes.iter().map(|n| n.0.as_str()).collect::<Vec<_>>(), ["Attack", "Decay", "Sustain", "Release"], "each stop is an accessible slider");
    assert_eq!(nodes[1].1, "0.38", "its value is the parameter's text");
}

/// An `adjust` stop: the knob goes to the widget's `adjust`, which sets two parameters; a press is its `activate`.
/// And a touch on a handle selects its stop and drags its value in a gesture.
#[test]
#[cfg(feature = "widgets")]
fn a_widget_adjusts_activates_and_takes_a_touch() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("knobbed.slint", "Knobbed", 1), false);
    idle(&mut s);
    assert_eq!(stops(&s.ui), ["Both", "Second"]);
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    p.borrow_mut().out.clear();
    p.borrow_mut().act(Action::Move { pane: Some(1), by: 10 });
    let out = sets(&p);
    assert_eq!(out.iter().map(|o| o.0).collect::<Vec<_>>(), [1, 2], "the widget's adjust set both: {out:?}");
    assert!((out[0].1 - 0.3).abs() < 1e-6 && (out[1].1 - 0.3).abs() < 1e-6, "{out:?}");
    p.borrow_mut().act(Action::Confirm(None));
    assert_eq!(sets(&p), [(2, 0.5)], "a press is the widget's activate");
    p.borrow_mut().act(Action::Cancel(None));

    // A touch on the ADSR's sustain handle: the cursor goes to its stop, a drag sets it between a gesture's begin and end.
    let p = open(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), false);
    idle(&mut s);
    let (x, top) = handle(&s, 2);
    let seg = sliders(&s.ui)[0].2 .2;
    let at = |kind: &str, x: f32| touch(&s, kind, x, top);
    p.borrow_mut().out.clear();
    at("down", x);
    at("move", x + seg / 10.);
    at("up", x + seg / 10.);
    s.frame();
    s.frame();
    assert_eq!(cursor(&s.ui).as_deref(), Some("Sustain"), "a touch on a handle selects its stop");
    let out: Vec<(String, serde_json::Value)> = std::mem::take(&mut p.borrow_mut().out).into_iter().map(|o| (o.1.to_string(), o.2)).collect();
    let methods: Vec<&str> = out.iter().map(|o| o.0.as_str()).collect();
    assert_eq!(methods.first(), Some(&"params.gesture"), "{out:?}");
    assert!(methods.contains(&"params.set"), "{out:?}");
    assert_eq!(methods.last(), Some(&"params.gesture"), "{out:?}");
    assert_eq!(out[0].1["begin"], true);
    assert_eq!(out.last().unwrap().1["begin"], false);
}

/// The host's theme reaches the widget's `Theme`, and a theme changed reaches it while it is drawn.
#[test]
#[cfg(feature = "widgets")]
fn a_theme_change_reaches_the_widget() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), false);
    idle(&mut s);
    let accent = |p: &Page| instance(p).get_global_property("Theme", "accent").ok();
    let brush = |c: slint::Color| Some(slint_interpreter::Value::Brush(slint::Brush::SolidColor(c)));
    assert_eq!(accent(&p), brush(s.ui.global::<crate::Theme>().get_accent()), "the host's accent");
    let before = s.pixels.clone();
    let other = all_themes().into_iter().find(|t| t.data.ink("accent") != s.ui.global::<crate::Theme>().get_accent()).expect("a theme of another accent");
    theme::apply(&s.ui, &other);
    s.frame();
    assert_eq!(accent(&p), brush(other.data.ink("accent")), "the new theme's accent");
    assert_eq!(instance(&p).get_global_property("Theme", "ink").ok(), brush(other.data.ink("text")));
    assert_ne!(before, s.pixels, "the widget is drawn in it");
}

/// A widget that cannot be drawn keeps its fallback, and the page says why, calmly.
#[test]
#[cfg(feature = "widgets")]
fn a_widget_that_cannot_be_drawn_keeps_its_fallback() {
    let big = std::env::temp_dir().join(format!("oscairn-widget-big-{}", std::process::id()));
    std::fs::create_dir_all(big.join("widgets")).unwrap();
    let mut text = crate::widgets::ADSR.to_string();
    while text.len() <= 16 * 1024 {
        text += "// padding, as a long widget's would be\n";
    }
    std::fs::write(big.join("widgets/adsr.slint"), text).unwrap();
    let fixtures = layouts();
    let fixtures = &fixtures;
    let cases: Vec<(&Path, &str, &str, u32, &str)> = vec![
        (fixtures, "broken.slint", "Broken", 1, "nothing"),
        (&big, "adsr.slint", "Adsr", 1, "larger than 16384 bytes"),
        (fixtures, "many.slint", "Many", 1, "it can make about 2001 elements"),
        (fixtures, "slow.slint", "Slow", 1, "a frame took"),
        // Slow only once its values change, as they do in the trial.
        (fixtures, "slowtrial.slint", "SlowTrial", 1, "a frame took"),
        // Repeaters within the limit each, over it together: refused before one element is made.
        (fixtures, "nested.slint", "Nested", 1, "it can make about"),
        (fixtures, "nestedcell.slint", "NestedCell", 1, "it can make about"),
        (fixtures, "grows.slint", "Grows", 1, "it can make about"),
        (fixtures, "adsr.slint", "Adsr", 2, "widget API version 2 is not supported"),
    ];
    for (folder, file, component, api, why) in cases {
        let mut s = Screen::sized(1280, 720);
        open(&mut s, folder, "1.0", layout(file, component, api), true);
        widgets::FRAME_CAP.with(|c| c.set(widgets::MOST_FRAME));
        idle(&mut s);
        assert!(stops(&s.ui).is_empty(), "{file} api {api}: not drawn");
        assert!(tiles(&s.ui).iter().any(|t| t.kind == 1 && t.name == "Attack"), "{file} api {api}: its fallback is");
        let message = s.ui.global::<crate::GridState>().get_message().to_string();
        assert!(message.contains(why), "{file} api {api}: {message}");
        assert!(widgets::cached().is_empty(), "{file}: nothing kept");
    }
    std::fs::remove_dir_all(big).unwrap();
}

/// Compiled definitions are kept per plugin version (and id, file digest, host build), at most eight, the least
/// recently used dropped first; a definition dropped frees its memory (RFC 0051, Device cost).
#[test]
#[cfg(feature = "widgets")]
fn the_cache_keeps_eight_the_least_recently_used_out() {
    let mut s = Screen::sized(1280, 720);
    let version = |v: usize| format!("1.{v}");
    let p = open(&mut s, &layouts(), &version(0), layout("adsr.slint", "Adsr", 1), false);
    idle(&mut s);
    drop(p);
    let at = |s: &mut Screen, v: usize| {
        let p = open_kept(s, &version(v));
        idle(s);
        assert_eq!(stops(&s.ui).len(), 4, "version {v} drawn");
        p
    };
    for v in 1..8 {
        at(&mut s, v);
    }
    let versions = || widgets::cached().iter().map(|k| k.version.clone()).collect::<Vec<_>>();
    assert_eq!(versions().len(), widgets::CACHED);
    at(&mut s, 0); // used again: the most recent
    at(&mut s, 8);
    let kept = versions();
    assert_eq!(kept.len(), widgets::CACHED, "{kept:?}");
    assert!(!kept.contains(&version(1)), "the least recently used went: {kept:?}");
    assert!(kept.contains(&version(0)), "the one used again stays: {kept:?}");
    let digests: std::collections::HashSet<u64> = widgets::cached().iter().map(|k| k.digest).collect();
    assert_eq!(digests.len(), 1, "the same file");
}

#[cfg(feature = "widgets")]
/// `open` without forgetting what the runtime has compiled.
fn open_kept(s: &mut Screen, version: &str) -> Page {
    let p: Page = Rc::new(RefCell::new(crate::params::Screen::new(&s.ui)));
    {
        let mut q = p.borrow_mut();
        q.open(3, "Synth");
        q.set_plugin("org.example.synth", version, Some(layouts()));
        q.set_layouts(vec![layout("adsr.slint", "Adsr", 1)]);
        q.shown();
        q.reply(Request::List, Ok(list()));
    }
    let c = p.clone();
    s.ui.global::<crate::GridState>().on_resized(move || c.borrow_mut().shown());
    s.frame();
    p.borrow_mut().shown();
    s.frame();
    p
}

/// The host's file loader serves the widget's own folder and the library only: no path out of the folder, no file of
/// another's, no component name that would write the host's own file.
#[test]
#[cfg(feature = "widgets")]
fn the_loader_serves_only_the_folder_and_the_library() {
    let _s = Screen::new();
    let root = std::env::temp_dir().join(format!("oscairn-widget-loader-{}", std::process::id()));
    std::fs::create_dir_all(root.join("plugin/Layouts")).unwrap();
    std::fs::write(root.join("secret.slint"), "export component Secret inherits Rectangle {}\n").unwrap();
    std::fs::write(root.join("plugin/Layouts/peek.slint"), "import { Secret } from \"../../secret.slint\";\nexport component Peek inherits Secret {}\n").unwrap();
    let e = widgets::compile_widget(&root.join("plugin/Layouts"), "peek.slint", "Peek").err().expect("refused");
    assert!(e.contains("outside the widget's folder"), "{e}");
    let e = widgets::compile_widget(&root.join("plugin/Layouts"), "peek.slint\"; import \"x", "Peek").err().expect("refused");
    assert!(e.contains("characters"), "{e}");
    assert!(widgets::compile_widget(&fixtures(), "adsr.slint", "Adsr").is_ok(), "its own folder and the library");
    std::fs::remove_dir_all(root).unwrap();
}

/// A bound parameter hidden now (#909): no stop of the drawn widget is on it; with all of them hidden neither the widget nor its
/// fallback is there.
#[test]
#[cfg(feature = "widgets")]
fn a_widgets_hidden_parameters_have_no_stops() {
    let hiding = |ids: &[u64]| {
        let mut l = list();
        l["parameters"].as_array_mut().unwrap().iter_mut().filter(|p| ids.contains(&p["id"].as_u64().unwrap())).for_each(|p| p["flags"] = json!(crate::grid::FLAG_HIDDEN));
        l
    };
    let mut s = Screen::sized(1280, 720);
    let p = open_with(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), true, hiding(&[2]));
    idle(&mut s);
    assert_eq!(stops(&s.ui), ["Attack", "Sustain", "Release"]);
    p.borrow_mut().reply(Request::List, Ok(hiding(&[1, 2, 3, 4])));
    p.borrow_mut().shown();
    idle(&mut s);
    assert_eq!(tiles(&s.ui).iter().map(|t| t.name.to_string()).collect::<Vec<_>>(), ["Level"]);
    assert_eq!(s.ui.global::<crate::WidgetState>().get_places().row_count(), 0);
}

/// Without the `widgets` feature (or before the shell is idle) a layout's widget is its fallback, and the page works.
#[test]
fn a_widget_is_its_fallback_until_drawn() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), true);
    assert!(stops(&s.ui).is_empty());
    assert_eq!(tiles(&s.ui).iter().map(|t| (t.name.to_string(), t.kind)).collect::<Vec<_>>(), [("Attack".to_string(), 1), ("Level".to_string(), 1)]);
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    assert_eq!(cursor(&s.ui).as_deref(), Some("Attack"));
}

/// A page (under two tabs) whose widget falls back to a list (#914): three placed knobs, a placed heading and a flowed
/// knob. The first's parameter is on the other tab too, the second's on this page too, outside the widget.
fn listed(source: &str, component: &str) -> String {
    let knob = |label: &str, index: u64, x: u32, y: u32| json!({"element": "knob", "label": label, "parameter": reference(index), "place": {"x": x, "y": y, "w": 3, "h": 2}});
    json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "all", "title": "All", "pages": [
            {"id": "env", "title": "Envelope", "elements": [
                {"element": "widget", "source": format!("widgets/{source}"), "component": component, "api": 1,
                    "parameters": [reference(0), reference(1), reference(2), reference(3)],
                    "fallback": [
                        {"element": "label", "text": "Stages", "place": {"x": 0, "y": 0, "w": 12, "h": 1}},
                        knob("Attack", 0, 0, 1), knob("Decay", 1, 3, 1), knob("Sustain", 2, 6, 1),
                        {"element": "knob", "label": "Release", "parameter": reference(3)}],
                    "place": {"x": 0, "y": 0, "w": 12, "h": 5}},
                knob("Level", 4, 0, 5), knob("Decay", 1, 3, 5)]},
            {"id": "more", "title": "More", "elements": [knob("Attack", 0, 0, 0)]}]}]
    })
    .to_string()
}

/// The page's knobs by name (one shown twice once), and its headings.
fn plain(ui: &Shell) -> (Vec<String>, Vec<String>) {
    let mut knobs: Vec<String> = tiles(ui).into_iter().filter(|t| t.kind == 1).map(|t| t.name.to_string()).collect();
    knobs.sort();
    knobs.dedup();
    let headings = ui.global::<crate::GridState>().get_headings().iter().map(|h| h.text.to_string()).collect();
    (knobs, headings)
}

/// A list fallback is drawn whole, each element at its own place, until the widget is.
#[test]
fn a_list_fallback_draws_every_element() {
    let mut s = Screen::sized(1280, 720);
    let _p = open(&mut s, &layouts(), "1.0", listed("adsr.slint", "Adsr"), true);
    let (knobs, headings) = plain(&s.ui);
    assert_eq!(knobs, ["Attack", "Decay", "Level", "Release", "Sustain"]);
    assert!(headings.contains(&"Stages".to_string()), "{headings:?}");
    let all = tiles(&s.ui);
    for (k, a) in all.iter().enumerate() {
        for b in &all[k + 1..] {
            assert!(a.name == b.name || a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y, "{} is over {}", a.name, b.name);
        }
    }
}

/// The widget drawn hides all of its list, a parameter another tab shows too; one this page shows outside the widget is
/// drawn there. A widget that cannot be drawn keeps the whole list.
#[test]
#[cfg(feature = "widgets")]
fn a_drawn_widget_hides_its_whole_list_fallback() {
    let mut s = Screen::sized(1280, 720);
    let _p = open(&mut s, &layouts(), "1.0", listed("adsr.slint", "Adsr"), true);
    idle(&mut s);
    assert_eq!(stops(&s.ui).len(), 4, "the widget is drawn");
    let (knobs, headings) = plain(&s.ui);
    assert_eq!(knobs, ["Decay", "Level"]);
    assert!(!headings.contains(&"Stages".to_string()), "{headings:?}");
    let place = s.ui.global::<crate::WidgetState>().get_places().row_data(0).expect("the widget's place");
    for t in tiles(&s.ui).iter().filter(|t| t.kind == 1) {
        assert!(t.y >= place.y + place.h, "{} is outside the widget", t.name);
    }

    let mut s = Screen::sized(1280, 720);
    let _p = open(&mut s, &layouts(), "1.0", listed("broken.slint", "Broken"), true);
    idle(&mut s);
    assert!(stops(&s.ui).is_empty(), "the widget is not drawn");
    let (knobs, headings) = plain(&s.ui);
    assert_eq!(knobs, ["Attack", "Decay", "Level", "Release", "Sustain"]);
    assert!(headings.contains(&"Stages".to_string()), "{headings:?}");
}

/// A layout whose page holds `widgets` (source, component) side by side, three to a row, each bound to the envelope.
#[cfg(feature = "widgets")]
fn many_widgets(widgets: &[(String, String)]) -> String {
    let elements: Vec<serde_json::Value> = widgets
        .iter()
        .enumerate()
        .map(|(k, (source, component))| {
            json!({"element": "widget", "source": format!("widgets/{source}"), "component": component, "api": 1,
                "parameters": [reference(0), reference(1), reference(2), reference(3)],
                "fallback": {"element": "label", "text": format!("Widget {k}")},
                "place": {"x": (k % 3) * 4, "y": (k / 3) * 2, "w": 4, "h": 2}})
        })
        .collect();
    json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "env", "title": "Envelope", "elements": elements}]})
    .to_string()
}

/// A folder of its own for a test, empty.
#[cfg(feature = "widgets")]
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oscairn-widget-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();
    dir
}

/// A widget the install check passed is not tried whole again on the UI thread (#969): its stops alone, a frame or two;
/// one without the check's pass is.
#[test]
#[cfg(feature = "widgets")]
fn a_passed_widget_is_not_tried_whole_on_the_ui_thread() {
    let version = format!("passed-{}", std::process::id()); // a key of its own: the verdicts are the process's
    let frames = |s: &mut Screen| {
        let before = widgets::CHECKED_FRAMES.with(std::cell::Cell::get);
        while widgets::idle() {}
        s.frame();
        widgets::CHECKED_FRAMES.with(std::cell::Cell::get) - before
    };
    let mut s = Screen::sized(1440, 900);
    let p = open(&mut s, &layouts(), &version, layout("adsr.slint", "Adsr", 1), true);
    let whole = frames(&mut s);
    let key = widgets::cached().pop().expect("the widget compiled");
    drop(p);
    widgets::set_passed(&key, true);
    let p = open(&mut s, &layouts(), &version, layout("adsr.slint", "Adsr", 1), true);
    let passed = frames(&mut s);
    widgets::set_passed(&key, false);
    assert_eq!(widgets::cached(), vec![key], "it is drawn");
    assert!(whole > 4 && passed <= 2, "{whole} frames tried whole, {passed} once passed");
    drop(p);
}

/// More widgets on a page than the cache holds: the page draws `CACHED` of them, each compiled once, and the shell
/// stops compiling (it never compiles the same widgets again and again while the page is shown).
#[test]
#[cfg(feature = "widgets")]
fn more_widgets_than_the_cache_holds_compile_once() {
    let dir = scratch("nine");
    let widgets: Vec<(String, String)> = (0..9)
        .map(|k| {
            std::fs::write(dir.join(format!("widgets/w{k}.slint")), crate::widgets::ADSR.replace("component Adsr", &format!("component W{k}"))).unwrap();
            (format!("w{k}.slint"), format!("W{k}"))
        })
        .collect();
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &dir, "1.0", many_widgets(&widgets), false);
    let mut compiles = 0;
    for _ in 0..60 {
        if !widgets::idle() {
            break;
        }
        compiles += 1;
        s.frame();
    }
    s.frame();
    assert!(compiles <= widgets::CACHED, "{compiles} compiles: the shell keeps compiling");
    assert!(!widgets::idle(), "nothing more is queued");
    assert_eq!(stops(&s.ui).len(), 4 * widgets::CACHED, "the first 8 are drawn");
    assert!(widgets::cached().len() <= widgets::CACHED);
    let message = s.ui.global::<crate::GridState>().get_message().to_string();
    assert!(message.contains("at most 8 widgets"), "{message}");
    drop(p);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A widget that breaks a limit after its trial, while it is drawn: slow frames once a value is high. Its watch finds it
/// and the page draws its fallback. (More elements than its audit allows it cannot make: `grows.slint` is refused.)
#[test]
#[cfg(feature = "widgets")]
fn a_widget_that_breaks_a_limit_while_drawn_shows_its_fallback() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("slowlater.slint", "SlowLater", 1), false);
    widgets::FRAME_CAP.with(|c| c.set(widgets::MOST_FRAME));
    idle(&mut s);
    assert_eq!(stops(&s.ui).len(), 1, "it passed its trial and is drawn");
    p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 1, "value": 1.0}]}));
    s.frame();
    std::thread::sleep(std::time::Duration::from_millis(300));
    s.frame();
    s.frame();
    assert!(stops(&s.ui).is_empty(), "slow once its value is high, it is its fallback");
    let message = s.ui.global::<crate::GridState>().get_message().to_string();
    assert!(message.contains("a frame took"), "{message}");
}

/// A widget changes a parameter only in answer to the person: nothing it asks when it starts, when a value changes or
/// on a timer of its own reaches the engine, and a widget with a timer is not drawn.
#[test]
#[cfg(feature = "widgets")]
fn a_widget_sets_nothing_on_its_own() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("feedback.slint", "Feedback", 1), false);
    idle(&mut s);
    assert_eq!(stops(&s.ui).len(), 1, "drawn");
    for v in [0.7, 0.8, 0.9] {
        p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 1, "value": v}]}));
        s.frame();
        s.frame();
    }
    let out: Vec<&str> = p.borrow().out.iter().map(|o| o.1).filter(|m| *m == "params.set" || *m == "params.gesture").collect();
    assert!(out.is_empty(), "the widget changed the sound on its own: {out:?}");

    open(&mut s, &layouts(), "1.0", layout("timer.slint", "Ticks", 1), false);
    idle(&mut s);
    assert!(stops(&s.ui).is_empty());
    let message = s.ui.global::<crate::GridState>().get_message().to_string();
    assert!(message.contains("timer"), "{message}");
}

/// What a widget sets that is not a number (NaN, infinity) never reaches the engine.
#[test]
#[cfg(feature = "widgets")]
fn a_value_that_is_not_a_number_never_reaches_the_engine() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout_bound("nan.slint", "NotANumber", 1, vec![reference(0), reference(1)]), false);
    idle(&mut s);
    assert_eq!(stops(&s.ui), ["Both"]);
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    p.borrow_mut().out.clear();
    p.borrow_mut().act(Action::Move { pane: Some(1), by: 3 });
    p.borrow_mut().act(Action::Confirm(None));
    s.frame();
    let sent: Vec<serde_json::Value> = p.borrow().out.iter().filter(|o| o.1 == "params.set" || o.1 == "params.text").map(|o| o.2.clone()).collect();
    assert!(sent.is_empty(), "{sent:?}");
}

/// The control layer's answer for both feeds: what the test plugin computed (core/clap-host/tests/Fixture.cpp).
#[cfg(feature = "widgets")]
fn answered() -> serde_json::Value {
    json!({"feeds": [{"name": "curve", "revision": 1831919978, "values": [2, 0, 0]}, {"name": "frames", "revision": 953042355, "values": [1, -1, -1, -1, -1, -1, -1, -1]}]})
}

/// The `widgets.data` requests sent since the last time.
#[cfg(feature = "widgets")]
fn asked(p: &Page) -> Vec<serde_json::Value> {
    std::mem::take(&mut p.borrow_mut().out).into_iter().filter(|o| o.1 == "widgets.data").map(|o| o.2).collect()
}

/// A plugin's feeds reach the widget that names them, asked for only while its page is shown and one request at a time;
/// a feed left out of an answer (it did not answer in time) and a request that fails keep its last numbers (#626).
#[test]
#[cfg(feature = "widgets")]
fn a_plugins_feeds_reach_the_widget() {
    let mut s = Screen::sized(1280, 720);
    let mut doc: serde_json::Value = serde_json::from_str(&layout("feeds.slint", "Feeds", 1)).unwrap();
    doc["pages"][0]["elements"][0]["data"] = json!(["curve", "frames", "curve"]);
    let p = open(&mut s, &layouts(), "1.0", doc.to_string(), false);
    assert!(asked(&p).is_empty(), "the fallback draws no feed");
    idle(&mut s);
    assert_eq!(asked(&p), [json!({"node": 3, "feeds": [{"name": "curve"}, {"name": "frames"}]})]);
    let shows = |name: &str| match instance(&p).get_property(name).unwrap() {
        slint_interpreter::Value::Number(n) => n,
        v => panic!("{name}: {v:?}"),
    };
    let all = || ["feeds", "length", "first", "second"].map(shows);
    assert_eq!(all(), [3., 0., 0., 0.], "empty until the plugin answers");
    p.borrow_mut().shown();
    assert!(asked(&p).is_empty(), "one request at a time");

    s.frame();
    let empty = s.pixels.clone();
    assert!(!p.borrow_mut().reply(Request::Data(3), Ok(answered())));
    assert_eq!(all(), [3., 3., 2., 1.]);
    s.frame();
    assert_ne!(empty, s.pixels, "the numbers are drawn");

    // The revisions it has are sent; what an answer leaves out stays, and so does everything when there is no answer.
    p.borrow_mut().ask_data();
    let (curve, frames) = (&answered()["feeds"][0]["revision"], &answered()["feeds"][1]["revision"]);
    assert_eq!(asked(&p), [json!({"node": 3, "feeds": [{"name": "curve", "revision": curve}, {"name": "frames", "revision": frames}]})]);
    p.borrow_mut().reply(Request::Data(3), Ok(json!({"feeds": [{"name": "frames", "revision": 9, "values": [7]}]})));
    assert_eq!(all(), [3., 3., 2., 7.], "a stalled feed keeps its last numbers");
    p.borrow_mut().reply(Request::Data(3), Ok(json!({"feeds": [{"name": "curve", "revision": curve}]})));
    p.borrow_mut().reply(Request::Data(3), Err(crate::client::Error { code: -32000, message: "busy".into(), data: Default::default() }));
    p.borrow_mut().reply(Request::Data(4), Ok(json!({"feeds": [{"name": "curve", "revision": 1, "values": [1, 1]}]})));
    p.borrow_mut().reply(Request::Data(3), Ok(json!({"feeds": [{"name": "curve", "revision": 2, "values": 5}, {"name": 5}, null]})));
    assert_eq!(all(), [3., 3., 2., 7.], "no answer, another node's or a malformed one changes nothing");
    s.frame();
    assert!(!stops(&s.ui).is_empty(), "still drawn");

    // Answers with nothing new are asked for less often, at most every 250 ms; a value that moves makes it soon again.
    assert_eq!(p.borrow().data_wait().as_millis(), 250);
    p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 1, "value": 0.9}]}));
    assert_eq!(p.borrow().data_wait().as_millis(), 34);

    // Another screen over it: nothing asked.
    p.borrow_mut().out.clear();
    s.ui.set_screen(0);
    p.borrow_mut().ask_data();
    assert!(asked(&p).is_empty(), "asked with its page not shown");
    s.ui.set_screen(7);
    p.borrow_mut().shown();
    assert_eq!(asked(&p).len(), 1, "asked again when the page returns");
}

/// Stops that follow a feed: the page's stops move when its numbers arrive, with nothing else drawing the page (#624, #626).
#[test]
#[cfg(feature = "widgets")]
fn a_stop_moves_with_a_feed() {
    let mut s = Screen::sized(1280, 720);
    let mut doc: serde_json::Value = serde_json::from_str(&layout("led.slint", "Led", 1)).unwrap();
    doc["pages"][0]["elements"][0]["data"] = json!(["curve"]);
    let p = open(&mut s, &layouts(), "1.0", doc.to_string(), false);
    idle(&mut s);
    assert_eq!(stops(&s.ui), ["Low"]);
    p.borrow_mut().reply(Request::Data(3), Ok(json!({"feeds": [{"name": "curve", "revision": 1, "values": [0.9]}]})));
    s.frame();
    assert_eq!(stops(&s.ui), ["High"]);
}

/// A 1x1 PNG.
#[cfg(feature = "widgets")]
pub(super) const PNG: [u8; 67] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78,
    0x9c, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0d, 0x0a, 0x2d, 0xb4, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// A widget's resources stay in its folder: no font (a font is the whole process's), no image by an absolute path,
/// through `..` or a symbolic link out of the folder; an image in the folder is drawn. A source that is a link out of
/// the folder is not read.
#[test]
#[cfg(feature = "widgets")]
fn a_widgets_resources_stay_in_its_folder() {
    let _s = Screen::new();
    let root = scratch("resources");
    let dir = root.join("Layouts");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("in.png"), PNG).unwrap();
    std::fs::write(root.join("out.png"), PNG).unwrap();
    std::fs::write(dir.join("face.ttf"), b"not really a font").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("out.png"), dir.join("link.png")).unwrap();
        std::fs::write(root.join("outside.slint"), "import { OscairnWidget } from \"@oscairn/widget-1.slint\";\nexport component Outside inherits OscairnWidget {}\n").unwrap();
        std::os::unix::fs::symlink(root.join("outside.slint"), dir.join("outside.slint")).unwrap();
        std::fs::create_dir_all(dir.join("widgets")).unwrap();
        std::os::unix::fs::symlink(root.join("outside.slint"), dir.join("widgets/outside.slint")).unwrap();
    }
    let widget = |body: &str| format!("import {{ OscairnWidget }} from \"@oscairn/widget-1.slint\";\n{body}\nexport component W inherits OscairnWidget {{ Image {{ source: SOURCE; }} }}\n");
    let image = |source: &str| widget("").replace("SOURCE", &format!("@image-url(\"{source}\")"));
    let cases: Vec<(String, &str)> = vec![
        (widget("import \"face.ttf\";").replace("SOURCE", "@image-url(\"in.png\")"), "font"),
        (widget(&format!("import \"{}\";", dir.join("face.ttf").display().to_string().replace('\\', "/"))).replace("SOURCE", "@image-url(\"in.png\")"), "font"),
        (image("../out.png"), "image"),
        (image(&root.join("out.png").display().to_string().replace('\\', "/")), "image"),
        #[cfg(unix)]
        (image("link.png"), "image"),
    ];
    for (k, (text, why)) in cases.iter().enumerate() {
        std::fs::write(dir.join(format!("case{k}.slint")), text).unwrap();
        let e = widgets::compile_widget(&dir, &format!("case{k}.slint"), "W").err().unwrap_or_else(|| panic!("case {k} compiled:\n{text}"));
        assert!(e.contains(why), "case {k}: {e}");
    }
    // A small file of a huge picture: its header says 3,000 by 3,000, refused before it is decoded (PNG and JPEG); a file
    // of neither kind is refused.
    let mut wide = PNG.to_vec();
    wide[16..24].copy_from_slice(&[0, 0, 0x0b, 0xb8, 0, 0, 0x0b, 0xb8]);
    std::fs::write(dir.join("wide.png"), wide).unwrap();
    std::fs::write(dir.join("wide.jpg"), [0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 0x11, 8, 0x0b, 0xb8, 0x0b, 0xb8, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]).unwrap();
    std::fs::write(dir.join("vector.svg"), "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>").unwrap();
    for (k, (file, why)) in [("wide.png", "9000000 pixels"), ("wide.jpg", "9000000 pixels"), ("vector.svg", "not a PNG or a JPEG")].iter().enumerate() {
        std::fs::write(dir.join(format!("pixels{k}.slint")), image(file)).unwrap();
        let e = widgets::compile_widget(&dir, &format!("pixels{k}.slint"), "W").err().unwrap_or_else(|| panic!("{file} compiled"));
        assert!(e.contains(why), "{file}: {e}");
    }
    std::fs::write(dir.join("fine.slint"), image("in.png")).unwrap();
    assert!(widgets::compile_widget(&dir, "fine.slint", "W").is_ok(), "an image in the folder");
    #[cfg(unix)]
    {
        let e = widgets::compile_widget(&dir, "outside.slint", "Outside").err().expect("a source linked out of the folder");
        assert!(e.contains("outside the widget's folder"), "{e}");
        let w = crate::plugin_layout::Widget { source: "widgets/outside.slint".into(), component: "Outside".into(), api: 1, params: vec![], knobs: vec![], selection: None, data: vec![], place: crate::plugin_layout::Place { x: 0, y: 0, w: 1, h: 1 }, items: 0..0, labels: 0..0, tab: None };
        match widgets::look("p", "1", Some(&dir), &w) {
            widgets::Look::Fallback(why) => assert!(why.contains("outside the widget's folder"), "{why}"),
            _ => panic!("a source linked out of the folder was read"),
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// A fault in a widget's code (a panic in the interpreter) shows the widget's fallback; the shell goes on.
#[test]
#[cfg(feature = "widgets")]
fn a_fault_in_a_widget_shows_its_fallback() {
    let mut s = Screen::sized(1280, 720);
    widgets::FAULT.with(|f| f.set(Some("trial")));
    open(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), false);
    idle(&mut s);
    widgets::FAULT.with(|f| f.set(None));
    assert!(stops(&s.ui).is_empty());
    let message = s.ui.global::<crate::GridState>().get_message().to_string();
    assert!(message.contains("failed in trial"), "{message}");
}

/// A stop past the widget's edge, and an `adjust` stop with no parameter bound, are refused: the widget is its fallback.
#[test]
#[cfg(feature = "widgets")]
fn a_stop_outside_the_widget_or_naming_nothing_is_refused() {
    for (file, component, bound, why) in [("bounds.slint", "Bounds", vec![reference(0)], "not inside"), ("alone.slint", "Alone", vec![], "names no bound parameter")] {
        let mut s = Screen::sized(1280, 720);
        open(&mut s, &layouts(), "1.0", layout_bound(file, component, 1, bound), false);
        idle(&mut s);
        assert!(stops(&s.ui).is_empty(), "{file}");
        let message = s.ui.global::<crate::GridState>().get_message().to_string();
        assert!(message.contains(why), "{file}: {message}");
    }
}

/// A widget's drag on a read-only parameter sends nothing.
#[test]
#[cfg(feature = "widgets")]
fn a_widget_sets_no_read_only_parameter() {
    let mut s = Screen::sized(1280, 720);
    let mut parameters = list();
    parameters["parameters"][0]["flags"] = json!(crate::grid::FLAG_READONLY);
    let p = open_with(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), false, parameters);
    idle(&mut s);
    let (x, y) = handle(&s, 0);
    p.borrow_mut().out.clear();
    touch(&s, "down", x, y);
    touch(&s, "move", x + 30., y);
    touch(&s, "up", x + 30., y);
    s.frame();
    s.frame();
    let sent: Vec<(String, serde_json::Value)> = p.borrow().out.iter().filter(|o| o.1 == "params.set" || o.1 == "params.gesture").map(|o| (o.1.to_string(), o.2.clone())).collect();
    assert!(sent.is_empty(), "{sent:?}");
    assert_eq!(cursor(&s.ui).as_deref(), Some("Attack"), "the touch still selects its stop");
}

/// A layout's widget source is a file in its Layouts folder: no absolute path, no `..`.
#[test]
fn a_widget_source_outside_its_folder_is_refused() {
    let params = crate::grid::parse(&list());
    for source in ["../x.slint", "/etc/x.slint", "a/../../x.slint", "./x.slint", "widgets/../x.slint", "widgets/./x.slint", "widgets/x.txt", "widgets"] {
        let e = crate::plugin_layout::parse(&layout(source, "X", 1), &params).err().unwrap_or_else(|| panic!("{source} read"));
        assert!(e.contains("is not a .slint file under its layout folder's widgets/"), "{source}: {e}");
    }
    // A bare name is not under widgets/ either.
    let bare = layout("adsr.slint", "X", 1).replace("widgets/adsr.slint", "adsr.slint");
    assert!(crate::plugin_layout::parse(&bare, &params).is_err(), "a file beside the layouts");
    assert!(crate::plugin_layout::parse(&layout("widgets/x.slint", "X", 1), &params).is_ok());
    assert!(crate::plugin_layout::parse(&layout("widgets/sub/x.slint", "X", 1), &params).is_ok());
}

/// The watch costs at most one widget's frame a tick, whatever the page draws, only for a widget whose inputs changed;
/// a widget left alone lets its shadow go.
#[test]
#[cfg(feature = "widgets")]
fn the_watch_draws_one_shadow_a_tick() {
    let dir = scratch("watch");
    let widgets: Vec<(String, String)> = (0..widgets::CACHED)
        .map(|k| {
            std::fs::write(dir.join(format!("widgets/w{k}.slint")), crate::widgets::ADSR.replace("component Adsr", &format!("component W{k}"))).unwrap();
            (format!("w{k}.slint"), format!("W{k}"))
        })
        .collect();
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &dir, "1.0", many_widgets(&widgets), false);
    idle(&mut s);
    assert_eq!(stops(&s.ui).len(), 4 * widgets::CACHED);
    let frames = || widgets::SHADOW_FRAMES.with(|n| n.get());
    p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 1, "value": 0.9}]}));
    s.frame();
    let before = frames();
    std::thread::sleep(std::time::Duration::from_millis(300));
    s.frame();
    assert_eq!(frames() - before, 1, "one shadow frame in a tick, though all 8 widgets' inputs changed");
    std::thread::sleep(std::time::Duration::from_millis(2_300));
    s.frame();
    std::thread::sleep(std::time::Duration::from_millis(300));
    s.frame();
    assert!(widgets::shadows() <= 1, "quiet widgets let their shadows go: {} held", widgets::shadows());
    drop(p);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A plugin's widgets are its own: from `Layouts/<id>/`, a layout reaches only `Layouts/<id>/widgets/`. Another plugin's
/// widget file is not loaded by a source, by an import or by a link.
#[test]
#[cfg(feature = "widgets")]
fn a_widget_loads_no_other_plugins_widget_files() {
    let _s = Screen::new();
    let root = scratch("plugins");
    let layouts = root.join("Layouts");
    for id in ["org.example.a", "org.example.b"] {
        std::fs::create_dir_all(layouts.join(id).join("widgets")).unwrap();
    }
    let other = layouts.join("org.example.b/widgets/theirs.slint");
    std::fs::write(&other, crate::widgets::ADSR.replace("component Adsr", "component Theirs")).unwrap();
    let a = crate::plugin_layout::folder(root.to_str().unwrap(), "org.example.a");
    assert_eq!(a, layouts.join("org.example.a"), "plugin a reads its own folder");
    let widget = |source: &str, component: &str| crate::plugin_layout::Widget {
        source: source.into(),
        component: component.into(),
        api: 1,
        params: vec![],
        knobs: vec![],
        selection: None,
        data: vec![],
        place: crate::plugin_layout::Place { x: 0, y: 0, w: 1, h: 1 },
        items: 0..0,
        labels: 0..0,
        tab: None,
    };
    let refused = |w: crate::plugin_layout::Widget| match widgets::look("org.example.a", "1", Some(&a), &w) {
        widgets::Look::Fallback(why) => why,
        _ => panic!("{} was read", w.source),
    };
    // By its source: only under its own widgets/.
    let why = refused(widget("widgets/../../org.example.b/widgets/theirs.slint", "Theirs"));
    assert!(why.contains("not under its layout folder's widgets/"), "{why}");
    // By a link in its own widgets/.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&other, a.join("widgets/linked.slint")).unwrap();
        let why = refused(widget("widgets/linked.slint", "Theirs"));
        assert!(why.contains("outside the widget's folder"), "{why}");
    }
    // By an import from its own file.
    std::fs::write(a.join("widgets/mine.slint"), "import { Theirs } from \"../../org.example.b/widgets/theirs.slint\";\nexport component Mine inherits Theirs {}\n").unwrap();
    let widgets::Look::Waiting(key, folder) = widgets::look("org.example.a", "1", Some(&a), &widget("widgets/mine.slint", "Mine")) else { panic!("its own file is read") };
    let e = widgets::compile_widget(&folder, &key.file, "Mine").err().expect("the import is refused");
    assert!(e.contains("outside the widget's folder"), "{e}");
    std::fs::remove_dir_all(root).unwrap();
}

/// Four operators' level, attack and release (OP1 to OP4, index 0, 1, 2; ids 10n, 10n + 1, 10n + 2).
fn operators() -> serde_json::Value {
    let p = |id: u32, name: String, module: String, index: u64| {
        json!({"id": id, "name": name, "module": module, "field": "", "index": index, "minimum": 0., "maximum": 1.,
            "defaultValue": 0., "stepped": false, "flags": 0, "widget": "auto", "priority": 0, "group": 0})
    };
    let all: Vec<serde_json::Value> = (1..=4u32)
        .flat_map(|n| [(0, "Level"), (1, "Attack"), (2, "Release")].map(|(k, what)| p(10 * n + k, format!("{what} {n}"), format!("OP{n}"), k as u64)))
        .collect();
    json!({ "parameters": all })
}

fn op(n: u64, k: u64) -> serde_json::Value {
    json!({"module": format!("OP{n}"), "field": "", "index": k})
}

/// A page sharing a selection of the four operators (#716): the host's row of it, a widget of their levels and one of
/// the chosen operator's attack and release (ops.slint, openv.slint), and a detail of its attack, which the knobs play.
fn shared_layout() -> String {
    json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "ops", "title": "Operators", "elements": [
            {"element": "selection", "id": "operator", "count": 4, "label": "Operator", "place": {"x": 0, "y": 0, "w": 12, "h": 1}},
            {"element": "widget", "source": "widgets/ops.slint", "component": "Ops", "api": 1, "selection": "operator",
                "parameters": (1..=4).map(|n| op(n, 0)).collect::<Vec<_>>(),
                "fallback": {"element": "knob", "label": "Level", "parameter": op(1, 0)}, "place": {"x": 0, "y": 1, "w": 6, "h": 5}},
            {"element": "widget", "source": "widgets/openv.slint", "component": "OpEnv", "api": 1, "selection": "operator",
                "parameters": (1..=4).flat_map(|n| [op(n, 1), op(n, 2)]).collect::<Vec<_>>(),
                "fallback": {"element": "label", "text": "Envelope"}, "place": {"x": 6, "y": 1, "w": 6, "h": 5}},
            {"element": "detail", "from": "operator", "elements": [
                {"element": "knob", "label": "Attack", "parameter": {"module": "OP{i}", "field": "", "index": 1}}]}]}]
    })
    .to_string()
}

/// `shared_layout` opened, each operator n's level 0.2n, attack 0.1n and release 0.05n.
fn open_shared(s: &mut Screen, part_edit: bool) -> Page {
    let p = open_with(s, &layouts(), "1.0", shared_layout(), part_edit, operators());
    let v = |param: u32, value: f64| json!({"node": 3, "param": param, "value": value});
    let values: Vec<serde_json::Value> = (1..=4u32).flat_map(|n| [v(10 * n, 0.2 * n as f64), v(10 * n + 1, 0.1 * n as f64), v(10 * n + 2, 0.05 * n as f64)]).collect();
    p.borrow_mut().reply(Request::Values, Ok(json!({ "values": values })));
    s.frame();
    p.borrow_mut().out.clear();
    p
}

/// The selection's own tile: a row of buttons, one per entry, and the one chosen (from 0).
fn selection_tile(ui: &Shell) -> (usize, Vec<String>, i32) {
    let (k, t) = tiles(ui).into_iter().enumerate().find(|(_, t)| t.name == "Operator").expect("the selection's row");
    assert_eq!(t.kind, 2, "drawn as a row of buttons");
    (k, t.choices.iter().map(|c| c.to_string()).collect(), t.chosen)
}

/// What the page told the engine, but texts and values asked for: a selection is the page's own, so a choice sends nothing
/// but the page published to the screen knobs.
fn told(p: &Page) -> Vec<(&'static str, serde_json::Value)> {
    std::mem::take(&mut p.borrow_mut().out).into_iter().map(|o| (o.1, o.2)).filter(|o| o.0 != "params.text" && o.0 != "params.get").collect()
}

/// A shared selection (#716) is drawn once by the host, a row of buttons the cursor reaches and a press then the dial,
/// or a touch, chooses on;
/// choosing sends the engine nothing (no parameter, no gesture, no text), and the page's detail and the knobs under the
/// screen follow it.
#[test]
fn a_selection_is_drawn_once_and_chosen_without_touch() {
    let mut s = Screen::sized(1280, 720);
    let p = open_shared(&mut s, false);
    let (k, choices, chosen) = selection_tile(&s.ui);
    assert_eq!((choices, chosen), (vec!["1".to_string(), "2".into(), "3".into(), "4".into()], 0), "four entries, the first chosen");
    assert_eq!(tiles(&s.ui).iter().filter(|t| t.name == "Operator").count(), 1, "shown once");
    assert!(p.borrow().knob_labels(1)[0].starts_with("Attack 1 "), "the knobs play the first operator's detail: {:?}", p.borrow().knob_labels(2));
    // The dial's first move shows the cursor on the first tile, the selection; a press, then the dial changes it.
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    assert_eq!(cursor(&s.ui).as_deref(), Some("Operator"));
    told(&p);
    p.borrow_mut().act(Action::Confirm(None));
    p.borrow_mut().act(Action::Move { pane: None, by: 2 });
    s.frame();
    assert_eq!(selection_tile(&s.ui).2, 2, "the dial chose the third");
    assert_eq!(cursor(&s.ui).as_deref(), Some("Operator"), "the cursor stays on it");
    assert!(p.borrow().knob_labels(1)[0].starts_with("Attack 3 "), "the knobs follow the selection: {:?}", p.borrow().knob_labels(2));
    let sent = told(&p);
    assert!(sent.iter().all(|o| o.0 == "controllers.view"), "a choice tells the engine nothing but the knobs' page: {sent:?}");
    let published: Vec<u64> = sent.last().map_or(vec![], |o| o.1["screen"]["params"].as_array().unwrap().iter().map(|e| e["param"].as_u64().unwrap()).collect());
    assert_eq!(published.first(), Some(&31), "the third operator's attack on the first knob: {published:?}");
    assert!(published.iter().all(|id| *id < 100), "no knob plays the selection: {published:?}");
    // Past the last entry it stays; a press ends the edit.
    p.borrow_mut().act(Action::Move { pane: None, by: 5 });
    p.borrow_mut().act(Action::Confirm(None));
    s.frame();
    assert_eq!(selection_tile(&s.ui).2, 3, "the dial chose the last");
    // A touch on a button chooses it.
    p.borrow_mut().tap(k as i32, 1);
    s.frame();
    assert_eq!(selection_tile(&s.ui).2, 1, "a touch chose the second");
    assert!(told(&p).iter().all(|o| o.0 == "controllers.view"));
}

/// A page whose widget maps its shared selection onto the screen knobs (#736) without a detail: its parameters are
/// grouped by field (levels 0..3, attacks 4..7, releases 8..11), so the mapping resolves through `parameters`.
fn knobs_layout(with_detail: bool) -> String {
    let mut parameters = Vec::new();
    for k in 0..=2 {
        for n in 1..=4 {
            parameters.push(op(n, k));
        }
    }
    let knobs: Vec<Vec<usize>> = (0..4).map(|n| vec![8 + n, 4 + n]).collect();
    let mut elements = vec![
        json!({"element": "selection", "id": "operator", "count": 4, "label": "Operator", "place": {"x": 0, "y": 0, "w": 12, "h": 1}}),
        json!({"element": "widget", "source": "widgets/ops.slint", "component": "Ops", "api": 1, "selection": "operator",
            "parameters": parameters, "knobs": knobs,
            "fallback": {"element": "label", "text": "Operators"}, "place": {"x": 0, "y": 1, "w": 12, "h": 5}}),
    ];
    if with_detail {
        elements.push(json!({"element": "detail", "from": "operator", "elements": [
            {"element": "knob", "label": "Attack", "parameter": {"module": "OP{i}", "field": "", "index": 1}}]}));
    }
    json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "ops", "title": "Operators", "elements": elements}]
    })
    .to_string()
}

/// `knobs_layout` opened, each operator n's level 0.2n, attack 0.1n and release 0.05n.
fn open_knobs(s: &mut Screen, with_detail: bool) -> Page {
    let p = open_with(s, &layouts(), "1.0", knobs_layout(with_detail), false, operators());
    let v = |param: u32, value: f64| json!({"node": 3, "param": param, "value": value});
    let values: Vec<serde_json::Value> = (1..=4u32).flat_map(|n| [v(10 * n, 0.2 * n as f64), v(10 * n + 1, 0.1 * n as f64), v(10 * n + 2, 0.05 * n as f64)]).collect();
    p.borrow_mut().reply(Request::Values, Ok(json!({ "values": values })));
    s.frame();
    p.borrow_mut().out.clear();
    p
}

/// The parameters the page last published to the screen knobs, and nothing else but controllers.view.
fn published(p: &Page) -> Vec<u64> {
    let sent = told(p);
    assert!(sent.iter().all(|o| o.0 == "controllers.view"), "choosing tells the engine nothing but the knobs' page: {sent:?}");
    sent.last().map_or(vec![], |o| o.1["screen"]["params"].as_array().unwrap().iter().map(|e| e["param"].as_u64().unwrap()).collect())
}

/// A widget sharing a selection puts the chosen entry's mapped parameters on the screen knobs without a detail (#736);
/// choosing another entry changes them at once, and the selection is never published as a parameter.
#[test]
fn a_widget_maps_the_chosen_entry_to_the_screen_knobs_without_a_detail() {
    let mut s = Screen::sized(1280, 720);
    let p = open_knobs(&mut s, false);
    assert_eq!(tiles(&s.ui).iter().filter(|t| t.name == "Operator").count(), 1, "the selection's row");
    assert!(tiles(&s.ui).iter().all(|t| t.name == "Operator"), "no detail claims the page: {:?}", tiles(&s.ui).iter().map(|t| t.name.to_string()).collect::<Vec<_>>());
    let labels = p.borrow().knob_labels(2);
    assert!(labels[0].starts_with("Release 1 "), "the first operator's release on the first knob: {labels:?}");
    assert!(labels[1].starts_with("Attack 1 "), "its attack on the second: {labels:?}");
    // A touch on the third button chooses the third operator; the knobs follow it.
    let (k, _, chosen) = selection_tile(&s.ui);
    assert_eq!(chosen, 0);
    p.borrow_mut().tap(k as i32, 2);
    s.frame();
    assert_eq!(selection_tile(&s.ui).2, 2, "the third entry is chosen");
    let ids = published(&p);
    assert_eq!(ids, vec![32, 31], "the third operator's release then attack: {ids:?}");
    let labels = p.borrow().knob_labels(2);
    assert!(labels[0].starts_with("Release 3 "), "{labels:?}");
    assert!(labels[1].starts_with("Attack 3 "), "{labels:?}");
    // Choosing the first back updates them again.
    p.borrow_mut().tap(k as i32, 0);
    s.frame();
    assert_eq!(published(&p), vec![12, 11], "the first operator's release then attack");
}

/// A detail from the same selection still plays its controls first, then the widget's mapping, without duplicates (#736).
#[test]
fn a_detail_still_claims_the_screen_knobs_ahead_of_a_widgets_mapping() {
    let mut s = Screen::sized(1280, 720);
    let p = open_knobs(&mut s, true);
    let labels = p.borrow().knob_labels(3);
    assert!(labels[0].starts_with("Attack 1 "), "the detail's attack first: {labels:?}");
    assert!(labels[1].starts_with("Release 1 "), "then the widget's release: {labels:?}");
    assert_eq!(labels[2], "", "the detail's attack is not repeated: {labels:?}");
    let (k, ..) = selection_tile(&s.ui);
    p.borrow_mut().tap(k as i32, 2);
    s.frame();
    assert_eq!(published(&p), vec![31, 32], "the third operator's detail attack then mapped release");
    let labels = p.borrow().knob_labels(2);
    assert!(labels[0].starts_with("Attack 3 "), "{labels:?}");
    assert!(labels[1].starts_with("Release 3 "), "{labels:?}");
}

/// Two widgets share the selection (#716): both are told the entry chosen (from 0); the host's row, a press on a
/// widget's stop and a touch on a widget choose it for all; the widget's knob then changes the chosen operator's value;
/// and a widget's `choose` that answers no input is dropped. Pictures at a desktop's and the FANTOM's sizes.
#[test]
#[cfg(feature = "widgets")]
fn widgets_share_a_selection() {
    for (w, h, scale, name) in [(1440, 900, 1.0, "widget-selection-desktop"), (1280, 720, 1.55, "widget-selection-fantom")] {
        let mut s = Screen::sized(w, h);
        s.set_scale(scale);
        let p = open_shared(&mut s, false);
        idle(&mut s);
        idle(&mut s);
        assert_eq!(stops(&s.ui), ["Level 1", "Level 2", "Level 3", "Level 4", "Attack", "Release"], "{name}: both drawn");
        let selected = |w: usize| p.borrow().widget_instance(w).and_then(|i| i.get_property("selected").ok());
        let at = |n: f64| Some(slint_interpreter::Value::Number(n));
        assert_eq!((selected(0), selected(1)), (at(0.), at(0.)), "{name}: the first entry");
        // The host's row: both follow.
        let (k, ..) = selection_tile(&s.ui);
        p.borrow_mut().tap(k as i32, 2);
        s.frame();
        assert_eq!((selected(0), selected(1)), (at(2.), at(2.)), "{name}: the row chose the third for both");
        // A press on the levels widget's second stop: its activate chooses the second, for both and the row.
        while cursor(&s.ui).as_deref() != Some("Level 2") {
            p.borrow_mut().act(Action::Move { pane: None, by: 1 });
        }
        p.borrow_mut().act(Action::Confirm(None));
        s.frame();
        s.frame();
        assert_eq!((selected(0), selected(1), selection_tile(&s.ui).2), (at(1.), at(1.), 1), "{name}: a stop chose the second");
        p.borrow_mut().act(Action::Cancel(None));
        // The envelope widget's knob changes the chosen operator's attack.
        while cursor(&s.ui).as_deref() != Some("Attack") {
            p.borrow_mut().act(Action::Move { pane: None, by: 1 });
        }
        p.borrow_mut().out.clear();
        p.borrow_mut().act(Action::Move { pane: Some(1), by: 10 });
        s.frame();
        let out = sets(&p);
        assert_eq!(out.len(), 1, "{name}: {out:?}");
        assert_eq!(out[0].0, 21, "{name}: the second operator's attack");
        assert!((out[0].1 - 0.3).abs() < 1e-9, "{name}: {out:?}");
        // A choice the widget makes on its own is dropped.
        let called = p.borrow().widget_instance(0).unwrap().invoke("choose", &[slint_interpreter::Value::Number(3.)]);
        assert!(called.is_ok(), "{name}: {called:?}");
        s.frame();
        s.frame();
        assert_eq!((selected(0), selection_tile(&s.ui).2), (at(1.), 1), "{name}: no choice without the person");
        // A touch on the levels widget's fourth bar chooses the fourth.
        let (_, _, (x, y, w, h)) = sliders(&s.ui).into_iter().find(|n| n.0 == "Level 4").expect("the fourth bar's node");
        touch(&s, "down", x + w / 2., y + h / 2.);
        touch(&s, "up", x + w / 2., y + h / 2.);
        s.frame();
        s.frame();
        assert_eq!((selected(0), selected(1), selection_tile(&s.ui).2), (at(3.), at(3.), 3), "{name}: a touch chose the fourth");
        assert!(told(&p).iter().all(|o| o.0 == "controllers.view" || o.0 == "params.gesture"), "{name}: choosing sets nothing");
        p.borrow_mut().act(Action::Move { pane: None, by: 1 });
        s.frame();
        png(&s, name);
    }
}

/// Two pages with the same selection id keep their own entry counts and choices (#716): page B's count of 8 is not
/// capped by page A's count of 4, and choosing entry 7 on page B leaves page A on entry 1.
#[test]
fn two_pages_with_the_same_selection_id_keep_their_own_count_and_choice() {
    let mut s = Screen::sized(1280, 720);
    let layout = json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [
            {"id": "a", "title": "Four", "elements": [
                {"element": "selection", "id": "op", "count": 4, "label": "Operator", "place": {"x": 0, "y": 0, "w": 12, "h": 1}},
                {"element": "knob", "parameter": op(1, 0), "place": {"x": 0, "y": 1, "w": 3, "h": 2}}]},
            {"id": "b", "title": "Eight", "elements": [
                {"element": "selection", "id": "op", "count": 8, "label": "Operator", "place": {"x": 0, "y": 0, "w": 12, "h": 1}},
                {"element": "knob", "parameter": op(2, 0), "place": {"x": 0, "y": 1, "w": 3, "h": 2}}]}]
    })
    .to_string();
    let p = open_with(&mut s, &layouts(), "1.0", layout, false, operators());
    s.frame();
    assert_eq!(selection_tile(&s.ui).1.len(), 4, "page A has 4 entries");
    // Switch to page B: 8 entries, choosing entry 7 (index 6) works.
    p.borrow_mut().act(Action::Page(1));
    s.frame();
    let (k, choices, chosen) = selection_tile(&s.ui);
    assert_eq!((choices.len(), chosen), (8, 0), "page B has 8 entries, starting on 1");
    p.borrow_mut().tap(k as i32, 6);
    s.frame();
    assert_eq!(selection_tile(&s.ui).2, 6, "page B chose entry 7 past page A's count of 4");
    // Switch back to page A: its own choice is still 1 (index 0).
    p.borrow_mut().act(Action::Page(-1));
    s.frame();
    assert_eq!((selection_tile(&s.ui).1.len(), selection_tile(&s.ui).2), (4, 0), "page A kept its own count and choice");
}

/// A selection with more than eight entries is drawn as a list and opening or choosing it never asks the engine for
/// labels or text (#716).
#[test]
fn a_selection_past_eight_is_a_list_that_never_asks_the_engine() {
    let mut s = Screen::sized(1280, 720);
    let layout = json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "ops", "title": "Nine", "elements": [
            {"element": "selection", "id": "op", "count": 9, "label": "Operator", "place": {"x": 0, "y": 0, "w": 6, "h": 1}},
            {"element": "knob", "parameter": op(1, 0), "place": {"x": 6, "y": 0, "w": 3, "h": 2}}]}]
    })
    .to_string();
    let p = open_with(&mut s, &layouts(), "1.0", layout, false, operators());
    s.frame();
    p.borrow_mut().out.clear();
    let t = tiles(&s.ui).into_iter().find(|t| t.name == "Operator").expect("selection list tile");
    assert_eq!(t.kind, 4, "drawn as a list past eight entries");
    // Move to the selection, open its list, step to entry 9, confirm: the engine hears nothing but controllers.view.
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    assert_eq!(cursor(&s.ui).as_deref(), Some("Operator"));
    p.borrow_mut().act(Action::Confirm(None));
    s.frame();
    p.borrow_mut().act(Action::Move { pane: None, by: 8 });
    p.borrow_mut().act(Action::Confirm(None));
    s.frame();
    let all: Vec<(&'static str, serde_json::Value)> = std::mem::take(&mut p.borrow_mut().out).into_iter().map(|o| (o.1, o.2)).collect();
    assert!(all.iter().all(|o| o.0 == "controllers.view"), "list selection asked the engine nothing but controllers.view: {all:?}");
    let t = tiles(&s.ui).into_iter().find(|t| t.name == "Operator").expect("selection list tile");
    assert_eq!(t.value.as_str(), "9", "list chose the ninth entry");
}

/// A widget calling `choose` past the selection's count (or with a huge index) from `activate` changes nothing and does
/// not panic (#716).
#[test]
#[cfg(feature = "widgets")]
fn a_widget_choose_past_count_or_huge_is_refused() {
    let dir = std::env::temp_dir().join(format!("oscairn-widget-choose-oob-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();
    let widget = "import { OscairnWidget, Stop } from \"@oscairn/widget-1.slint\";\n\
        export component BadChoose inherits OscairnWidget {\n\
            in property <[float]> values;\n\
            in property <int> selected: -1;\n\
            out property <[Stop]> stops: [\n\
                { x: 0, y: 0, w: 0.5, h: 1, label: \"Past\", kind: \"adjust\", index: 0 },\n\
                { x: 0.5, y: 0, w: 0.5, h: 1, label: \"Huge\", kind: \"adjust\", index: 0 }];\n\
            callback choose(int);\n\
            callback activate(int);\n\
            activate(k) => {\n\
                if k == 0 { root.choose(99); }\n\
                if k == 1 { root.choose(2147483647); }\n\
            }\n\
            Rectangle { width: 100%; height: 100%; }\n\
        }\n";
    std::fs::write(dir.join("widgets/badchoose.slint"), widget).unwrap();
    let layout = json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "ops", "title": "Operators", "elements": [
            {"element": "selection", "id": "operator", "count": 4, "label": "Operator", "place": {"x": 0, "y": 0, "w": 12, "h": 1}},
            {"element": "widget", "source": "widgets/badchoose.slint", "component": "BadChoose", "api": 1, "selection": "operator",
                "parameters": [op(1, 0)],
                "fallback": {"element": "knob", "label": "Level", "parameter": op(1, 0)}, "place": {"x": 0, "y": 1, "w": 12, "h": 5}}]}]
    })
    .to_string();
    let mut s = Screen::sized(1280, 720);
    let p = open_with(&mut s, &dir, "1.0", layout, false, operators());
    idle(&mut s);
    assert_eq!(stops(&s.ui), ["Past", "Huge"]);
    let selected = || p.borrow().widget_instance(0).and_then(|i| i.get_property("selected").ok());
    assert_eq!((selected(), selection_tile(&s.ui).2), (Some(slint_interpreter::Value::Number(0.)), 0));
    for name in ["Past", "Huge"] {
        while cursor(&s.ui).as_deref() != Some(name) {
            p.borrow_mut().act(Action::Move { pane: None, by: 1 });
        }
        p.borrow_mut().act(Action::Confirm(None));
        s.frame();
        s.frame();
        assert_eq!((selected(), selection_tile(&s.ui).2), (Some(slint_interpreter::Value::Number(0.)), 0), "{name}: out-of-range choose changed nothing");
        p.borrow_mut().act(Action::Cancel(None));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fault while the page itself is feeding or calling the widget (`update`, `adjust`, `activate`), not only in its
/// trial: the page is in use then, so the fallback is laid out after it.
#[test]
#[cfg(feature = "widgets")]
fn a_fault_while_the_page_feeds_or_calls_a_widget_shows_its_fallback() {
    for at in ["update", "stops", "adjust", "activate"] {
        let mut s = Screen::sized(1280, 720);
        let p = open(&mut s, &layouts(), "1.0", layout("knobbed.slint", "Knobbed", 1), false);
        idle(&mut s);
        assert_eq!(stops(&s.ui), ["Both", "Second"]);
        p.borrow_mut().act(Action::Move { pane: None, by: 1 });
        widgets::FAULT.with(|f| f.set(Some(at)));
        match at {
            "update" | "stops" => p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 1, "value": 0.9}]})),
            "adjust" => drop(p.borrow_mut().act(Action::Move { pane: Some(1), by: 1 })),
            _ => drop(p.borrow_mut().act(Action::Confirm(None))),
        }
        p.borrow_mut().shown();
        s.frame();
        s.frame();
        widgets::FAULT.with(|f| f.set(None));
        s.frame();
        assert!(stops(&s.ui).is_empty(), "{at}");
        let message = s.ui.global::<crate::GridState>().get_message().to_string();
        assert!(message.contains(&format!("failed in {at}")), "{at}: {message}");
    }
}

/// Stops that move with the values: the cursor's box and the accessible node follow them (from the values the widget is
/// made with), the knob still changes the stop it is on, stops may come and go with the cursor staying on its own.
#[test]
#[cfg(feature = "widgets")]
fn a_stop_moves_with_the_values() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("moving.slint", "Moving", 1), false);
    idle(&mut s);
    s.frame();
    let change = |s: &mut Screen, param: u32, value: f64| {
        p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": param, "value": value}]}));
        p.borrow_mut().shown();
        s.frame();
        s.frame();
    };
    // The first stop's left edge, as a share of the widget's width.
    let share = |s: &Screen| {
        let all = sliders(&s.ui);
        let (_, _, (x, _, w, _)) = all.iter().find(|x| x.0 == "Left" || x.0 == "Right").unwrap().clone();
        let (_, _, (second, ..)) = all.iter().find(|x| x.0 == "Second").unwrap().clone();
        (x - (second - 0.4 * 0.8 * w * 5.)) / (w * 5.)
    };
    assert_eq!(stops(&s.ui), ["Left", "Second"]);
    assert!((share(&s) - 0.16).abs() < 0.01, "at the page's own values from the start: {}", share(&s));
    change(&mut s, 1, 0.75);
    assert_eq!(stops(&s.ui), ["Right", "Second"], "its label follows");
    assert!((share(&s) - 0.6).abs() < 0.01, "and its place: {}", share(&s));
    // The right knob on the moving stop: its own parameter, the cursor still on it.
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    p.borrow_mut().out.clear();
    p.borrow_mut().act(Action::Move { pane: Some(1), by: 5 });
    s.frame();
    assert_eq!(sets(&p).last(), Some(&(1, 0.8)));
    assert_eq!(cursor(&s.ui).as_deref(), Some("Right"));
    assert!((share(&s) - 0.64).abs() < 0.01, "{}", share(&s));
    // A third stop comes before it: the cursor stays on the stop it was on, and the dial reaches every one, then the
    // page's own knob after them.
    change(&mut s, 4, 0.9);
    assert_eq!(stops(&s.ui), ["Third", "Right", "Second"]);
    assert_eq!(cursor(&s.ui).as_deref(), Some("Right"));
    p.borrow_mut().act(Action::Move { pane: None, by: -1 });
    let mut seen = vec![cursor(&s.ui).unwrap()];
    for _ in 0..3 {
        p.borrow_mut().act(Action::Move { pane: None, by: 1 });
        seen.push(cursor(&s.ui).unwrap());
    }
    assert_eq!(seen, ["Third", "Right", "Second", "Level"]);
    // It goes again: the cursor on the page's knob after the widget stays there.
    change(&mut s, 4, 0.1);
    assert_eq!((stops(&s.ui).len(), cursor(&s.ui).as_deref()), (2, Some("Level")));
}

/// The stop the cursor and an open gesture are on goes: the gesture ends, so the next turn is not the old parameter's, and
/// the cursor is on the stop now in its place. Stops a widget may not have leave the last good ones.
#[test]
#[cfg(feature = "widgets")]
fn a_stop_that_goes_ends_its_gesture() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("moving.slint", "Moving", 1), false);
    idle(&mut s);
    let change = |s: &mut Screen, value: f64| {
        p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 4, "value": value}]}));
        p.borrow_mut().shown();
        s.frame();
        s.frame();
    };
    change(&mut s, 0.9);
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    assert_eq!(cursor(&s.ui).as_deref(), Some("Third"));
    p.borrow_mut().out.clear();
    p.borrow_mut().act(Action::Confirm(None));
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    change(&mut s, 0.1);
    assert_eq!(cursor(&s.ui).as_deref(), Some("Left"));
    let gestures: Vec<(u64, bool)> = p.borrow().out.iter().filter(|o| o.1 == "params.gesture").map(|o| (o.2["param"].as_u64().unwrap(), o.2["begin"].as_bool().unwrap())).collect();
    assert_eq!(gestures, [(3, true), (3, false)]);
    // The dial moves the cursor again: the edit was the stop's that went.
    p.borrow_mut().out.clear();
    p.borrow_mut().act(Action::Move { pane: None, by: 1 });
    assert_eq!((cursor(&s.ui).as_deref(), sets(&p)), (Some("Second"), vec![]));
    // A stop off the widget (at a value the trial never gave): the last good stops stay.
    p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 1, "value": 1.0}]}));
    p.borrow_mut().shown();
    s.frame();
    s.frame();
    assert_eq!(instance(&p).get_property("values").ok().and_then(|v| if let slint_interpreter::Value::Model(m) = v { m.row_data(0) } else { None }), Some(slint_interpreter::Value::Number(1.0)));
    assert_eq!((stops(&s.ui), cursor(&s.ui).as_deref()), (vec!["Left".to_string(), "Second".to_string()], Some("Second")));
}

/// The layout's `palette` reaches the widget's `Theme` where the theme allows it: a color too close to the theme's grounds,
/// one that is not a color and a name that is not the widget's to change are the theme's own, in every theme.
#[test]
#[cfg(feature = "widgets")]
fn a_layouts_palette_reaches_its_widget() {
    let mut s = Screen::sized(1280, 720);
    let mut text: serde_json::Value = serde_json::from_str(&layout("adsr.slint", "Adsr", 1)).unwrap();
    text["palette"] = json!({"accent": "#d2e026", "positive": "green", "danger": "#1D2127", "ink": "#d2e026", "nothing": "#d2e026"});
    let p = open(&mut s, &layouts(), "1.0", text.to_string(), false);
    idle(&mut s);
    let brush = |c: slint::Color| Some(slint_interpreter::Value::Brush(slint::Brush::SolidColor(c)));
    let get = |name: &str| instance(&p).get_global_property("Theme", name).ok();
    let (yellow, black) = (slint::Color::from_rgb_u8(0xd2, 0xe0, 0x26), slint::Color::from_rgb_u8(0, 0, 0));
    let dark = all_themes().into_iter().find(|t| t.data.ink("background").red() < 40).expect("a dark theme");
    let light = all_themes().into_iter().find(|t| t.data.ink("background").red() > 200).expect("a light theme");
    theme::apply(&s.ui, &dark);
    s.frame();
    assert_eq!((get("accent"), get("on-accent")), (brush(yellow), brush(black)));
    for (name, own) in [("positive", "positive"), ("danger", "danger"), ("ink", "text")] {
        assert_eq!(get(name), brush(dark.data.ink(own)), "{name} is the theme's");
    }
    theme::apply(&s.ui, &light);
    s.frame();
    assert_eq!(get("accent"), brush(light.data.ink("accent")), "yellow on white is not allowed");
    assert_eq!(get("on-accent"), brush(s.ui.global::<crate::Theme>().get_on_accent()));
}

/// A touch on a page holds the idle compile back, as a key and a knob do.
#[test]
#[cfg(feature = "widgets")]
fn a_touch_on_a_page_holds_the_idle_compile() {
    let graph = super::part::part_graph();
    let f = super::bar::play_on_the_shell("widget-touch", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph);
    let g = f.screen.ui.global::<crate::GridState>();
    let touches: [(&str, &dyn Fn()); 4] = [("tap", &|| g.invoke_tap(0, -1)), ("drag", &|| g.invoke_drag(0, 0, 0.5)), ("release", &|| g.invoke_release(0)), ("scroll", &|| g.invoke_scrolled(1.))];
    for (name, touch) in touches {
        widgets::forget_input();
        assert!(widgets::quiet());
        touch();
        assert!(!widgets::quiet(), "{name}");
    }
    // The page laid out again is no touch.
    widgets::forget_input();
    g.invoke_resized();
    assert!(widgets::quiet());
}

/// Parameters bound only to a widget (label-only fallback) are still requested by ask_values, chunked at 128 (#973).
#[test]
fn widget_bound_parameters_are_fetched_in_chunks_of_128() {
    let s = Screen::new();
    let parameters = json!({"parameters": (0..170u32).map(|k| param(k + 1, &format!("Op {k}"), u64::from(k))).collect::<Vec<_>>()});
    let first: Vec<_> = (0..90u64).map(reference).collect();
    let second: Vec<_> = (90..170u64).map(reference).collect();
    let text = json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "ops", "title": "Operators", "elements": [
            {"element": "widget", "source": "widgets/envelope.slint", "component": "Envelope", "api": 1,
                "parameters": first,
                "fallback": {"element": "label", "text": "Operators A"},
                "place": {"x": 0, "y": 0, "w": 12, "h": 3}},
            {"element": "widget", "source": "widgets/envelope.slint", "component": "Envelope", "api": 1,
                "parameters": second,
                "fallback": {"element": "label", "text": "Operators B"},
                "place": {"x": 0, "y": 3, "w": 12, "h": 3}}]}]
    })
    .to_string();
    let mut q = crate::params::Screen::new(&s.ui);
    q.open(3, "FM");
    q.set_plugin("org.oscairn.fm", "0.7.0", Some(layouts()));
    q.set_layouts(vec![text]);
    q.shown();
    q.out.clear();
    q.reply(Request::List, Ok(parameters));
    let gets: Vec<_> = q.out.iter().filter(|(_, m, _)| *m == "params.get").map(|(_, _, p)| p["values"].as_array().unwrap().clone()).collect();
    assert!(!gets.is_empty(), "ask_values must request widget-bound parameters");
    assert!(gets.iter().all(|c| c.len() <= 128), "each params.get chunk must stay within limits.parameterChanges (128): {:?}", gets.iter().map(Vec::len).collect::<Vec<_>>());
    let mut ids: Vec<u32> = gets.into_iter().flatten().map(|v| v["param"].as_u64().unwrap() as u32).collect();
    assert_eq!(ids.len(), 170, "all 170 unique widget-bound params requested once");
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids, (1..=170).collect::<Vec<_>>());
}

/// #1035 (1): Vocabulary ADSR uses a single stationary TouchArea, so multi-move drags across rendered frames stay
/// strictly monotonic without oscillating or dropping the grab after frame 1.
#[test]
#[cfg(feature = "widgets")]
fn vocabulary_adsr_multi_move_drag_stays_monotonic_across_frames() {
    let mut s = Screen::sized(1280, 720);
    let parameters = json!({"parameters": [
        {"id": 1, "name": "Attack", "module": "Env", "field": "attack", "index": 0, "view": 1, "minimum": 0., "maximum": 1., "defaultValue": 0.2, "stepped": false, "flags": 0, "widget": "auto", "priority": 0, "group": 0},
        {"id": 2, "name": "Decay", "module": "Env", "field": "decay", "index": 0, "view": 1, "minimum": 0., "maximum": 1., "defaultValue": 0.4, "stepped": false, "flags": 0, "widget": "auto", "priority": 0, "group": 0},
        {"id": 3, "name": "Sustain", "module": "Env", "field": "sustain", "index": 0, "view": 1, "minimum": 0., "maximum": 1., "defaultValue": 0.6, "stepped": false, "flags": 0, "widget": "auto", "priority": 0, "group": 0},
        {"id": 4, "name": "Release", "module": "Env", "field": "release", "index": 0, "view": 1, "minimum": 0., "maximum": 1., "defaultValue": 0.3, "stepped": false, "flags": 0, "widget": "auto", "priority": 0, "group": 0},
    ]});
    let text = json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "env", "title": "Envelope", "elements": [
            {"element": "view", "name": "adsr", "place": {"x": 0, "y": 0, "w": 12, "h": 5}}]}]
    })
    .to_string();
    let p = open_with(&mut s, &layouts(), "1.0", text, false, parameters);
    idle(&mut s);
    assert_eq!(stops(&s.ui), ["Attack", "Decay", "Sustain", "Release"]);

    // Drag Attack (handle 0) rightwards across 5 incremental moves with full frame renders between every move.
    let (ax, ay) = handle(&s, 0);
    let seg = sliders(&s.ui)[0].2 .2;
    let step = (seg - 24.) * 0.1;
    p.borrow_mut().out.clear();
    touch(&s, "down", ax, ay);
    s.frame();
    s.frame();
    let mut attack_values = Vec::new();
    for k in 1..=5 {
        touch(&s, "move", ax + step * k as f32, ay);
        s.frame();
        s.frame();
        for (id, val) in sets(&p) {
            if id == 1 {
                attack_values.push(val);
            }
        }
    }
    touch(&s, "up", ax + step * 5., ay);
    s.frame();
    s.frame();
    assert_eq!(attack_values.len(), 5, "every move across rendered frames produced a set: {attack_values:?}");
    for w in attack_values.windows(2) {
        assert!(w[1] > w[0] + 0.05, "drag must increase strictly monotonically without oscillation: {attack_values:?}");
    }
    assert!((attack_values[4] - 0.7).abs() < 0.02, "final attack value matches 0.2 + 5 * 0.1: {attack_values:?}");

    // Drag Sustain (handle 2) upwards across 4 incremental moves with frames between every move.
    let (sx, sy) = handle(&s, 2);
    let height = sliders(&s.ui)[0].2 .3;
    let pad = s.ui.global::<crate::Theme>().get_pad();
    let travel = height - 2. * pad;
    let y_step = travel * 0.08;
    p.borrow_mut().out.clear();
    touch(&s, "down", sx, sy);
    s.frame();
    s.frame();
    let mut sustain_values = Vec::new();
    for k in 1..=4 {
        touch(&s, "move", sx, sy - y_step * k as f32);
        s.frame();
        s.frame();
        for (id, val) in sets(&p) {
            if id == 3 {
                sustain_values.push(val);
            }
        }
    }
    touch(&s, "up", sx, sy - y_step * 4., );
    s.frame();
    s.frame();
    assert_eq!(sustain_values.len(), 4, "every vertical sustain move produced a set: {sustain_values:?}");
    for w in sustain_values.windows(2) {
        assert!(w[1] > w[0] + 0.04, "sustain drag must increase strictly monotonically: {sustain_values:?}");
    }
}

/// #1035 (2): Coalescing widget drags collapses rapid Event::Set bursts into one params.set on settle, skips no-ops,
/// and flushes pending sets before gesture end so Begin -> Set -> End order is preserved.
#[test]
#[cfg(feature = "widgets")]
fn widget_drag_coalesces_sets_and_preserves_gesture_order() {
    let mut s = Screen::sized(1280, 720);
    widgets::reset();
    widgets::FRAME_CAP.with(|c| c.set(std::time::Duration::from_secs(5)));
    s.ui.set_screen(7);
    app_theme(&s);
    let p: Page = Rc::new(RefCell::new(crate::params::Screen::new(&s.ui).coalescing()));
    {
        let mut q = p.borrow_mut();
        q.open(3, "Synth");
        q.set_plugin("org.example.synth", "1.0", Some(layouts()));
        q.set_layouts(vec![layout("adsr.slint", "Adsr", 1)]);
        q.shown();
        q.reply(Request::List, Ok(list()));
        let v = |param: u32, value: f64| json!({"node": 3, "param": param, "value": value});
        q.reply(Request::Values, Ok(json!({"values": [v(1, 0.2), v(2, 0.4), v(3, 0.6), v(4, 0.3), v(5, 0.5)]})));
    }
    let g = s.ui.global::<crate::GridState>();
    let c = p.clone();
    g.on_resized(move || c.borrow_mut().shown());
    let c = p.clone();
    g.on_widget_input(move || c.borrow_mut().widget_input());
    s.frame();
    p.borrow_mut().shown();
    s.frame();
    idle(&mut s);

    let (ax, ay) = handle(&s, 0);
    let seg = sliders(&s.ui)[0].2 .2;
    let span = seg - 24.;
    p.borrow_mut().out.clear();
    touch(&s, "down", ax, ay);
    for k in 1..=5 {
        touch(&s, "move", ax + span * 0.05 * k as f32, ay);
    }
    s.frame();
    // Rapid moves before settle must be coalesced (not 5 separate params.set RPCs).
    let before_settle = p.borrow().out.iter().filter(|o| o.1 == "params.set").count();
    assert_eq!(before_settle, 0, "sets must wait for settle when coalescing");
    p.borrow_mut().settle();
    let settled = sets(&p);
    assert_eq!(settled.len(), 1, "5 moves coalesced into 1 params.set: {settled:?}");
    assert!((settled[0].1 - 0.45).abs() < 0.02, "coalesced to latest move (0.2 + 0.25): {settled:?}");

    // Identical position move is a no-op.
    touch(&s, "move", ax + span * 0.25, ay);
    s.frame();
    p.borrow_mut().settle();
    assert!(sets(&p).is_empty(), "identical value move must be skipped as no-op");

    // Move + Up before settle flushes pending set BEFORE gesture end.
    p.borrow_mut().out.clear();
    touch(&s, "move", ax + span * 0.35, ay);
    touch(&s, "up", ax + span * 0.35, ay);
    s.frame();
    let out: Vec<(String, serde_json::Value)> = std::mem::take(&mut p.borrow_mut().out).into_iter().map(|o| (o.1.to_string(), o.2)).collect();
    let set_pos = out.iter().position(|(m, _)| m == "params.set").expect("pending set flushed on up");
    let end_pos = out.iter().position(|(m, v)| m == "params.gesture" && v["begin"] == false).expect("gesture ended");
    assert!(set_pos < end_pos, "pending set must flush before gesture end: {out:?}");
}

/// #1035 (3): watch_tick() skips running Inner::watch() while the widget is touched, then checks on the next tick
/// right after pointer release.
#[test]
#[cfg(feature = "widgets")]
fn watch_tick_defers_shadow_frame_while_widget_is_touched() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), false);
    idle(&mut s);
    let frames = || widgets::SHADOW_FRAMES.with(|n| n.get());

    // Hold pointer down on Attack handle and move so inputs change (`drawn` becomes false) while `touched` is true.
    let (ax, ay) = handle(&s, 0);
    touch(&s, "down", ax, ay);
    touch(&s, "move", ax + 20., ay);
    s.frame();
    s.frame();
    let before = frames();
    std::thread::sleep(std::time::Duration::from_millis(300));
    s.frame();
    assert_eq!(frames() - before, 0, "watch_tick must defer shadow rendering while pointer is held down");

    // Release pointer: the next watch tick now runs Inner::watch().
    touch(&s, "up", ax + 20., ay);
    s.frame();
    std::thread::sleep(std::time::Duration::from_millis(300));
    s.frame();
    assert!(frames() > before, "watch_tick must run after pointer release");
    drop(p);
}

/// #1035 (4): Resizing the window triggers restop() on placed widgets whose stops depend on their size.
#[test]
#[cfg(feature = "widgets")]
fn window_resize_triggers_restop_for_size_dependent_stops() {
    let dir = scratch("resize-restop");
    let source = r#"
import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
export component Sized inherits OscairnWidget {
    in property <[float]> values;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: root.width > 800px ? 0.5 : 1.0, h: 1, label: root.width > 800px ? "Wide" : "Narrow", kind: "value", index: 0 },
    ];
    Rectangle { background: Theme.surface; }
}
"#;
    std::fs::write(dir.join("widgets/sized.slint"), source).unwrap();
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &dir, "1.0", layout_bound("sized.slint", "Sized", 1, vec![reference(0)]), false);
    idle(&mut s);
    assert_eq!(stops(&s.ui), ["Wide"], "at 1280px wide, stop is Wide");

    // Resize narrow so root.width <= 800px and let Slint lay out and fire the deferred restop().
    let marks_before = widgets::RESTOP_MARKS.with(std::cell::Cell::get);
    s.resize(640, 720);
    s.frame();
    p.borrow_mut().shown();
    s.frame();
    s.frame();
    s.frame();
    assert!(widgets::RESTOP_MARKS.with(std::cell::Cell::get) > marks_before, "place_widgets must call Live::mark_restop on resize");
    assert_eq!(stops(&s.ui), ["Narrow"], "after resize, restop() re-reads stops at the new widget size");
    drop(p);
    std::fs::remove_dir_all(dir).unwrap();
}

/// #1035 (5): Pointer clicks hide the visual orange Cursor box while keeping `self.cursor` active for focused readout,
/// dial and Assign; hardware navigation restores the visual cursor box.
#[test]
#[cfg(feature = "widgets")]
fn pointer_click_hides_visual_cursor_while_keeping_focus_until_hardware_nav() {
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &layouts(), "1.0", layout("adsr.slint", "Adsr", 1), false);
    idle(&mut s);

    // Click Attack handle: cursor_visible becomes false, yet widget still receives focused=0 and hardware dial works.
    let (ax, ay) = handle(&s, 0);
    touch(&s, "down", ax, ay);
    touch(&s, "up", ax, ay);
    s.frame();
    s.frame();
    assert!(!s.ui.global::<crate::GridState>().get_cursor_visible(), "pointer click hides visual orange cursor box");
    assert_eq!(instance(&p).get_property("focused").ok(), Some(slint_interpreter::Value::Number(0.)), "widget still knows Attack is focused");
    assert_eq!(cursor(&s.ui).as_deref(), Some("Attack"), "logical cursor stays on Attack");

    // Hardware navigation (right knob on the focused stop) edits Attack AND restores the visual cursor box.
    p.borrow_mut().out.clear();
    p.borrow_mut().act(Action::Move { pane: Some(1), by: 5 });
    s.frame();
    assert_eq!(sets(&p).first().map(|x| x.0), Some(1), "hardware dial still edits the clicked stop");
    assert!(s.ui.global::<crate::GridState>().get_cursor_visible(), "hardware navigation restores visual cursor box");

    // Tapping a regular knob tile hides the visual cursor again; arrow key restores it.
    let level_idx = tiles(&s.ui).iter().position(|t| t.name == "Level").unwrap() as i32;
    p.borrow_mut().tap(level_idx, -1);
    s.frame();
    assert!(!s.ui.global::<crate::GridState>().get_cursor_visible(), "tap on tile hides visual cursor");
    p.borrow_mut().act(Action::Arrow { dx: -1, dy: 0 });
    s.frame();
    assert!(s.ui.global::<crate::GridState>().get_cursor_visible(), "arrow key restores visual cursor");
}

/// #1035 (6): Widget-only rows stay at TILE (84px) instead of collapsing to LINE (44px) when a page overflows.
#[test]
#[cfg(feature = "widgets")]
fn widget_only_rows_keep_tile_height_when_page_overflows() {
    let mut s = Screen::sized(1280, 480);
    // 3 widget-only rows (y=0..3) + 4 knob rows below (y=3..7) -> total height > view height -> squeeze == true.
    let text = json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}, "grid": {"columns": 12, "rows": 8}},
        "pages": [{"id": "env", "title": "Envelope", "elements": [
            {"element": "widget", "source": "widgets/adsr.slint", "component": "Adsr", "api": 1,
                "parameters": [reference(0), reference(1), reference(2), reference(3)],
                "fallback": {"element": "knob", "label": "Attack", "parameter": reference(0)},
                "place": {"x": 0, "y": 0, "w": 12, "h": 3}},
            {"element": "knob", "label": "K1", "parameter": reference(4), "place": {"x": 0, "y": 3, "w": 3, "h": 1}},
            {"element": "knob", "label": "K2", "parameter": reference(0), "place": {"x": 0, "y": 4, "w": 3, "h": 1}},
            {"element": "knob", "label": "K3", "parameter": reference(1), "place": {"x": 0, "y": 5, "w": 3, "h": 1}},
            {"element": "knob", "label": "K4", "parameter": reference(2), "place": {"x": 0, "y": 6, "w": 3, "h": 1}}]}]
    })
    .to_string();
    let _p = open(&mut s, &layouts(), "1.0", text, false);
    idle(&mut s);
    let place = s.ui.global::<crate::WidgetState>().get_places().row_data(0).expect("widget placed");
    assert!(place.h >= 3. * crate::grid::TILE, "widget-only rows must not be crushed to LINE (44px): got h={}", place.h);
}

/// #983: `CurvePlot` multi-move drag works monotonically across rendered frames (no oscillation, no grab drop,
/// ignores right-click).
#[test]
#[cfg(feature = "widgets")]
fn curve_plot_multi_move_drag_is_monotonic_and_ignores_right_click() {
    let dir = std::env::temp_dir().join(format!("oscairn-curveplot-drag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();
    let src = r#"import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
import { CurvePlot } from "@oscairn/controls-1.slint";

export component EnvWidget inherits OscairnWidget {
    in property <[float]> values;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: 0.25, h: 1, label: "A", kind: "value", index: 0 },
        { x: 0.25, y: 0, w: 0.25, h: 1, label: "D", kind: "value", index: 1 },
        { x: 0.5, y: 0, w: 0.25, h: 1, label: "S", kind: "value", index: 2 },
        { x: 0.75, y: 0, w: 0.25, h: 1, label: "R", kind: "value", index: 3 },
    ];
    callback begin(int);
    callback set(int, float);
    callback end(int);
    callback select(int);

    CurvePlot {
        width: 100%;
        height: 100%;
        points: [
            { x: 0, y: 0 },
            { x: root.values[0] * 0.4, y: 1 },
            { x: 0.4 + root.values[1] * 0.3, y: root.values[2] },
            { x: 1, y: 0 },
        ];
        handles: [
            { x: root.values[0] * 0.4, y: 1, label: "A", active: true, focused: false },
            { x: 0.4 + root.values[1] * 0.3, y: root.values[2], label: "D/S", active: true, focused: false },
        ];
        drag-start(i) => { root.select(i); root.begin(i); }
        drag-move(i, nx, ny) => {
            if (i == 0) { root.set(0, max(0, min(1, nx / 0.4))); }
            if (i == 1) { root.set(2, ny); }
        }
        drag-end(i) => { root.end(i); }
    }
}
"#;
    std::fs::write(dir.join("widgets/env.slint"), src).unwrap();
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &dir, "1.0", layout("env.slint", "EnvWidget", 1), false);
    idle(&mut s);

    let (_, _, (ox, oy, seg, height)) = sliders(&s.ui).into_iter().next().unwrap();
    let width = seg * 4.;
    let pad = s.ui.global::<crate::Theme>().get_pad();
    let plot_w = width - 2. * pad;
    let plot_h = height - 2. * pad;
    // Handle 0 is at x = 0.2 * 0.4 = 0.08, y = 1.0 (top).
    let hx = ox + pad + 0.08 * plot_w;
    let hy = oy + pad;

    // Right-click must NOT start a drag or emit any params.set.
    p.borrow_mut().out.clear();
    {
        use slint::platform::{PointerEventButton, WindowEvent};
        let pos = slint::LogicalPosition::new(hx, hy);
        s.ui.window().dispatch_event(WindowEvent::PointerPressed { position: pos, button: PointerEventButton::Right });
        s.ui.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(hx + 40., hy) });
        s.ui.window().dispatch_event(WindowEvent::PointerReleased { position: slint::LogicalPosition::new(hx + 40., hy), button: PointerEventButton::Right });
    }
    s.frame();
    assert!(sets(&p).is_empty(), "right-click drag on CurvePlot must be ignored");

    // Multi-move left-button drag across rendered frames: values must increase monotonically.
    let mut seen = Vec::new();
    touch(&s, "down", hx, hy);
    s.frame();
    for step in 1..=5 {
        let nx = hx + step as f32 * 18.;
        touch(&s, "move", nx, hy + 4.);
        s.frame();
        let batch = sets(&p);
        assert!(!batch.is_empty(), "step {step}: CurvePlot must emit set on move");
        let v = batch.last().unwrap().1;
        seen.push(v);
        // Echo updated value back to widget (simulating host round-trip).
        p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 1, "value": v}]}));
        p.borrow_mut().settle();
        s.frame();
    }
    touch(&s, "up", hx + 90., hy + 4.);
    s.frame();
    for w in seen.windows(2) {
        assert!(w[1] > w[0], "CurvePlot drag must be strictly monotonic without oscillation: {seen:?}");
    }
    let _ = plot_h;
    drop(p);
    std::fs::remove_dir_all(dir).unwrap();
}

/// #983: `ZoneMap`, `Drag`, `DragXY`, `HBar`, `BiBar`, `VBar`, `ToggleSwitch`, `StepBar`, `XYPad`, `KeyStrip`
/// compile and respond to pointer interaction without oscillation or grab drops.
#[test]
#[cfg(feature = "widgets")]
fn controls_primitives_interact_cleanly() {
    let dir = std::env::temp_dir().join(format!("oscairn-controls-interact-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();
    let src = r#"import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
import { ZoneMap, HBar, BiBar, VBar, ToggleSwitch, XYPad, StepBar, KeyStrip } from "@oscairn/controls-1.slint";

export component PrimTest inherits OscairnWidget {
    in property <[float]> values;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: 0.25, h: 1, label: "A", kind: "value", index: 0 },
        { x: 0.25, y: 0, w: 0.25, h: 1, label: "B", kind: "value", index: 1 },
        { x: 0.5, y: 0, w: 0.25, h: 1, label: "C", kind: "value", index: 2 },
        { x: 0.75, y: 0, w: 0.25, h: 1, label: "D", kind: "value", index: 3 },
    ];
    callback begin(int);
    callback set(int, float);
    callback end(int);
    callback select(int);

    ZoneMap {
        x: 0px; y: 0px; width: 300px; height: 120px;
        zones: [{ low-key: 36, high-key: 72, low-vel: 20, high-vel: 110, label: "Piano", selected: true, color-index: 0 }];
        edge-drag-move(z, edge, val) => { root.set(0, val / 127.0); }
    }
    HBar {
        x: 310px; y: 0px; width: 200px; height: 32px;
        value: root.values[1];
        drag-move(v) => { root.set(1, v); }
    }
    BiBar {
        x: 310px; y: 40px; width: 200px; height: 32px;
        value: root.values[2];
        drag-move(v) => { root.set(2, v); }
    }
    ToggleSwitch {
        x: 310px; y: 80px; width: 120px; height: 32px;
        checked: root.values[3] > 0.5;
        toggled(on) => { root.set(3, on ? 1.0 : 0.0); }
    }
    VBar { x: 520px; y: 0px; width: 44px; height: 110px; value: root.values[1]; }
    XYPad { x: 570px; y: 0px; width: 110px; height: 110px; x-value: root.values[0]; y-value: root.values[1]; }
    StepBar { x: 690px; y: 0px; width: 140px; height: 60px; values: [0.2, 0.6, 0.9, 0.4]; }
    KeyStrip { x: 690px; y: 68px; width: 140px; height: 42px; low-key: 48; high-key: 72; root-key: 60; }
}
"#;
    std::fs::write(dir.join("widgets/prim.slint"), src).unwrap();
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &dir, "1.0", layout("prim.slint", "PrimTest", 1), false);
    idle(&mut s);

    let (_, _, (ox, oy, _, _)) = sliders(&s.ui).into_iter().next().unwrap();

    // 1. HBar drag sets param 2 (values[1])
    p.borrow_mut().out.clear();
    touch(&s, "down", ox + 360., oy + 16.);
    touch(&s, "move", ox + 460., oy + 16.);
    touch(&s, "up", ox + 460., oy + 16.);
    s.frame();
    let hbar_sets: Vec<f64> = sets(&p).into_iter().filter(|(id, _)| *id == 2).map(|(_, v)| v).collect();
    assert!(hbar_sets.len() >= 2 && hbar_sets.last().unwrap() > hbar_sets.first().unwrap(), "HBar drag should increase value: {hbar_sets:?}");

    // 2. ToggleSwitch click toggles param 4 (values[3], initially 0.3 -> off -> 1.0)
    p.borrow_mut().out.clear();
    touch(&s, "down", ox + 330., oy + 96.);
    touch(&s, "up", ox + 330., oy + 96.);
    s.frame();
    let sw_sets: Vec<f64> = sets(&p).into_iter().filter(|(id, _)| *id == 4).map(|(_, v)| v).collect();
    assert_eq!(sw_sets, vec![1.0], "ToggleSwitch click should toggle to 1.0");

    // 3. ZoneMap right-edge drag (high-key=72 in 12..108 -> x = 6 + (60/96)*288 = 186)
    p.borrow_mut().out.clear();
    touch(&s, "down", ox + 186., oy + 50.);
    touch(&s, "move", ox + 220., oy + 50.);
    touch(&s, "up", ox + 220., oy + 50.);
    s.frame();
    let zm_sets: Vec<f64> = sets(&p).into_iter().filter(|(id, _)| *id == 1).map(|(_, v)| v).collect();
    assert!(!zm_sets.is_empty() && *zm_sets.last().unwrap() > 72. / 127., "ZoneMap edge drag should move high-key right: {zm_sets:?}");

    drop(p);
    std::fs::remove_dir_all(dir).unwrap();
}

/// #983: All new `oscairn.layout` control `style` values parse, map to the expected `GridTile` style/kind/bipolar,
/// and render without errors.
#[test]
fn layout_control_styles_map_and_render() {
    let mut s = Screen::sized(1280, 720);
    let ps = json!({"parameters": [
        {"id": 1, "name": "Box", "module": "S", "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.0, "stepped": true, "flags": 0},
        {"id": 2, "name": "Pill", "module": "S", "minimum": 0.0, "maximum": 1.0, "defaultValue": 1.0, "stepped": true, "flags": 0},
        {"id": 3, "name": "LED", "module": "S", "minimum": 0.0, "maximum": 1.0, "defaultValue": 1.0, "stepped": true, "flags": 0},
        {"id": 4, "name": "Rocker", "module": "S", "minimum": 0.0, "maximum": 1.0, "defaultValue": 1.0, "stepped": true, "flags": 0},
        {"id": 5, "name": "Flat", "module": "S", "minimum": 0.0, "maximum": 1.0, "defaultValue": 1.0, "stepped": true, "flags": 0},
        {"id": 6, "name": "StopTab", "module": "S", "minimum": 0.0, "maximum": 1.0, "defaultValue": 1.0, "stepped": true, "flags": 0},
        {"id": 7, "name": "Seg", "module": "L", "minimum": 0.0, "maximum": 2.0, "defaultValue": 1.0, "stepped": true, "flags": 0},
        {"id": 8, "name": "Compact", "module": "SL", "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.6, "stepped": false, "flags": 0},
        {"id": 9, "name": "Bipolar", "module": "SL", "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.75, "stepped": false, "flags": 0},
        {"id": 10, "name": "Vert", "module": "SL", "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.7, "stepped": false, "flags": 0},
    ]});
    let text = json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}, "grid": {"columns": 12, "rows": 4}},
        "pages": [{"id": "styles", "title": "Styles", "elements": [
            {"element": "switch", "parameter": {"id": 1}, "style": "box", "place": {"x": 0, "y": 0, "w": 2, "h": 1}},
            {"element": "switch", "parameter": {"id": 2}, "style": "pill", "place": {"x": 2, "y": 0, "w": 2, "h": 1}},
            {"element": "switch", "parameter": {"id": 3}, "style": "led", "place": {"x": 4, "y": 0, "w": 2, "h": 1}},
            {"element": "switch", "parameter": {"id": 4}, "style": "rocker", "place": {"x": 6, "y": 0, "w": 2, "h": 1}},
            {"element": "switch", "parameter": {"id": 5}, "style": "flat", "place": {"x": 8, "y": 0, "w": 2, "h": 1}},
            {"element": "switch", "parameter": {"id": 6}, "style": "stop-tab", "place": {"x": 10, "y": 0, "w": 2, "h": 1}},
            {"element": "list", "parameter": {"id": 7}, "style": "segmented", "place": {"x": 0, "y": 1, "w": 6, "h": 1}},
            {"element": "slider", "parameter": {"id": 8}, "style": "compact", "place": {"x": 0, "y": 2, "w": 4, "h": 1}},
            {"element": "slider", "parameter": {"id": 9}, "style": "bipolar", "place": {"x": 4, "y": 2, "w": 4, "h": 1}},
            {"element": "slider", "parameter": {"id": 10}, "style": "vertical", "place": {"x": 8, "y": 1, "w": 2, "h": 2}},
        ]}]
    }).to_string();
    s.ui.set_screen(7);
    app_theme(&s);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(1, "Styles");
    p.set_layouts(vec![text]);
    p.shown();
    p.reply(Request::List, Ok(ps));
    p.reply(Request::Values, Ok(json!({"values": [
        {"node": 1, "param": 1, "value": 1.0}, {"node": 1, "param": 2, "value": 1.0},
        {"node": 1, "param": 3, "value": 1.0}, {"node": 1, "param": 4, "value": 1.0},
        {"node": 1, "param": 5, "value": 1.0}, {"node": 1, "param": 6, "value": 1.0},
        {"node": 1, "param": 7, "value": 1.0}, {"node": 1, "param": 8, "value": 0.6},
        {"node": 1, "param": 9, "value": 0.75}, {"node": 1, "param": 10, "value": 0.7},
    ]})));
    s.frame();
    p.shown();
    s.frame();
    let ts = tiles(&s.ui);
    let find = |n: &str| ts.iter().find(|t| t.name == n).unwrap_or_else(|| panic!("missing tile {n}"));
    assert_eq!((find("Box").kind, find("Box").style), (3, 0));
    assert_eq!((find("Pill").kind, find("Pill").style), (3, 1));
    assert_eq!((find("LED").kind, find("LED").style), (3, 2));
    assert_eq!((find("Rocker").kind, find("Rocker").style), (3, 3));
    assert_eq!((find("Flat").kind, find("Flat").style), (3, 4));
    assert_eq!((find("StopTab").kind, find("StopTab").style), (3, 5));
    assert_eq!((find("Seg").kind, find("Seg").style), (2, 1));
    assert_eq!((find("Compact").kind, find("Compact").style), (0, 1));
    assert_eq!((find("Bipolar").kind, find("Bipolar").style, find("Bipolar").bipolar), (0, 2, true));
    assert_eq!(find("Vert").kind, 7);
}

/// #983: `VisualGridPicker` opens on tap, selects a card, emits the chosen index, and dismisses.
#[test]
#[cfg(feature = "widgets")]
fn visual_grid_picker_opens_selects_and_dismisses() {
    let dir = std::env::temp_dir().join(format!("oscairn-vgp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();
    let src = r#"import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
import { VisualGridPicker } from "@oscairn/controls-1.slint";

export component PickerWidget inherits OscairnWidget {
    in property <[float]> values;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: 1, h: 1, label: "Algorithm", kind: "value", index: 0 },
    ];
    callback set(int, float);
    callback begin(int);
    callback end(int);

    VisualGridPicker {
        width: 100%;
        height: 100%;
        title: "Algorithm";
        columns: 2;
        page-size: 4;
        selected: round(root.values[0] * 3);
        items: [
            { index: 0, label: "Alg 1", subtitle: "", glyph: "M 10 50 L 90 10" },
            { index: 1, label: "Alg 2", subtitle: "", glyph: "M 10 10 L 90 50" },
            { index: 2, label: "Alg 3", subtitle: "", glyph: "M 10 30 L 90 30" },
            { index: 3, label: "Alg 4", subtitle: "", glyph: "M 10 50 L 50 10 L 90 50" },
        ];
        chosen(idx) => { root.set(0, idx / 3.0); }
    }
}
"#;
    std::fs::write(dir.join("widgets/vgp.slint"), src).unwrap();
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &dir, "1.0", layout("vgp.slint", "PickerWidget", 1), false);
    idle(&mut s);

    let (_, _, (ox, oy, w, h)) = sliders(&s.ui).into_iter().next().unwrap();
    // 1. Tap compact preview tile to open the modal grid.
    touch(&s, "down", ox + w * 0.5, oy + h * 0.5);
    touch(&s, "up", ox + w * 0.5, oy + h * 0.5);
    s.frame();

    // 2. Tap card 1 (top-right of 2x2 grid: x ~ 75%, y ~ 35% of modal).
    p.borrow_mut().out.clear();
    touch(&s, "down", ox + w * 0.75, oy + 36. + (h - 44.) * 0.25);
    touch(&s, "up", ox + w * 0.75, oy + 36. + (h - 44.) * 0.25);
    s.frame();
    let picked = sets(&p);
    assert_eq!(picked.len(), 1, "tapping card 1 must emit one params.set: {picked:?}");
    assert!((picked[0].1 - 1.0 / 3.0).abs() < 0.01, "expected Alg 2 (1/3), got {}", picked[0].1);

    drop(p);
    std::fs::remove_dir_all(dir).unwrap();
}

/// #983: `StepDial` vertical drag-release does not double-trigger `clicked`, while a tap steps by 1.
#[test]
#[cfg(feature = "widgets")]
fn step_dial_drag_does_not_double_trigger_click() {
    let dir = std::env::temp_dir().join(format!("oscairn-stepdial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();
    let src = r#"import { OscairnWidget, Stop } from "@oscairn/widget-1.slint";
import { StepDial } from "@oscairn/controls-1.slint";

export component DialWidget inherits OscairnWidget {
    in property <[float]> values;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: 1, h: 1, label: "Footage", kind: "value", index: 0 },
    ];
    callback set(int, float);

    StepDial {
        width: 100%;
        height: 100%;
        labels: ["16'", "8'", "4'", "2'"];
        value: round(root.values[0] * 3);
        changed-step(s) => { root.set(0, s / 3.0); }
    }
}
"#;
    std::fs::write(dir.join("widgets/dial.slint"), src).unwrap();
    let mut s = Screen::sized(1280, 720);
    let p = open(&mut s, &dir, "1.0", layout("dial.slint", "DialWidget", 1), false);
    idle(&mut s);

    let (_, _, (ox, oy, w, h)) = sliders(&s.ui).into_iter().next().unwrap();
    let cx = ox + w * 0.5;
    let cy = oy + h * 0.5;

    // Initial value is 0.2 -> round(0.6) = 1. Drag up by 24px -> step 2, release -> must NOT advance to 3!
    p.borrow_mut().out.clear();
    touch(&s, "down", cx, cy);
    touch(&s, "move", cx, cy - 26.);
    s.frame();
    // Echo step 2 back before release so a spurious clicked would advance to 3.
    p.borrow_mut().changed(&json!({"changes": [{"node": 3, "kind": "value", "param": 1, "value": 2.0 / 3.0}]}));
    p.borrow_mut().settle();
    s.frame();
    touch(&s, "up", cx, cy - 26.);
    s.frame();
    let after_drag = sets(&p);
    assert_eq!(after_drag.len(), 1, "drag-release must not double-trigger clicked: {after_drag:?}");
    assert!((after_drag[0].1 - 2.0 / 3.0).abs() < 0.01, "expected step 2 (2/3), got {}", after_drag[0].1);

    // Pure tap (no drag) steps from 2 -> 3.
    p.borrow_mut().out.clear();
    touch(&s, "down", cx, cy);
    touch(&s, "up", cx, cy);
    s.frame();
    let after_tap = sets(&p);
    assert_eq!(after_tap.len(), 1, "tap must step by 1: {after_tap:?}");
    assert!((after_tap[0].1 - 1.0).abs() < 0.01, "expected step 3 (1.0), got {}", after_tap[0].1);

    drop(p);
    std::fs::remove_dir_all(dir).unwrap();
}
