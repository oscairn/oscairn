// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0052's device picker, by buttons alone: a layout's `item-picker` drawn as the Library's item row with what it plays
//! and its changed or missing mark, reached by the dial and opened by a press; the Library's list for its type with the
//! built-in pinned first under search, tags and the filter's value, a calm loading row while the list is asked, Enter
//! choosing and Back changing nothing; and a list of 1000 items building only the page of rows the window shows.

use super::library::{labels, rows};
use super::*;
use crate::library::{Outcome, Pick, Screen as Library};
use crate::params::Request;
use crate::{LibraryState, PartState};
use serde_json::Value;

fn param(id: u32, name: &str, module: &str, max: f64, stepped: bool) -> Value {
    json!({"id": id, "name": name, "module": module, "field": "", "index": 0, "minimum": 0.0, "maximum": max, "defaultValue": 0.0, "stepped": stepped, "flags": 0, "widget": "auto", "priority": 0, "group": 0})
}

/// A reverb with a mode (a stepped parameter, id 4) and a model picker filtered by it.
fn layout() -> String {
    json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "main", "title": "Main", "elements": [
            {"element": "knob", "parameter": {"module": "Master", "field": "", "index": 0}},
            {"element": "list", "parameter": {"module": "Mode", "field": "", "index": 0}},
            {"element": "item-picker", "id": "reverb", "type": "org.example.reverb-model", "label": "Model", "maxVersion": 2,
             "filter": {"field": "mode", "param": 4}}]}]
    })
    .to_string()
}

fn tiles(ui: &Shell) -> Vec<crate::GridTile> {
    ui.global::<crate::GridState>().get_tiles().iter().collect()
}

fn picker_tile(ui: &Shell) -> crate::GridTile {
    let all = tiles(ui);
    let found = all.iter().find(|t| t.kind == 12).cloned();
    assert!(found.is_some(), "an item picker among {:?}", all.iter().map(|t| (t.name.to_string(), t.kind)).collect::<Vec<_>>());
    found.unwrap_or_default()
}

fn slint_marks(ui: &Shell) -> (Vec<String>, Vec<String>) {
    use slint::private_unstable_api::re_exports::{AccessibleStringProperty, ComplexText, ItemRc, SimpleText, WindowInner};
    fn walk(item: ItemRc, labels: &mut Vec<String>, texts: &mut Vec<String>) {
        if item.is_accessible() {
            if let Some(label) = item.accessible_string_property(AccessibleStringProperty::Label) {
                labels.push(label.to_string());
            }
        }
        if item.is_visible() {
            if let Some(text) = item.downcast::<ComplexText>() {
                texts.push(text.as_pin_ref().text().to_string());
            }
            if let Some(text) = item.downcast::<SimpleText>() {
                texts.push(text.as_pin_ref().text().to_string());
            }
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            walk(c, labels, texts);
            child = next;
        }
    }
    let root = WindowInner::from_pub(ui.window()).try_component().expect("the window's component");
    let (mut labels, mut texts) = (vec![], vec![]);
    walk(ItemRc::new_root(root), &mut labels, &mut texts);
    (labels, texts)
}

/// Visible text and its window rectangle, for checking that a compact row really draws its status.
pub(super) fn slint_text_rects(ui: &Shell) -> Vec<(String, (f32, f32, f32, f32))> {
    use slint::private_unstable_api::re_exports::{ComplexText, ItemRc, SimpleText, WindowInner};
    let root = WindowInner::from_pub(ui.window()).try_component().expect("the window's component");
    let mut stack = vec![ItemRc::new_root(root)];
    let mut out = vec![];
    while let Some(item) = stack.pop() {
        if item.is_visible() {
            let text = item.downcast::<ComplexText>().map(|text| text.as_pin_ref().text().to_string()).or_else(|| {
                item.downcast::<SimpleText>().map(|text| text.as_pin_ref().text().to_string())
            });
            if let Some(text) = text {
                let at = item.map_to_window(Default::default());
                let size = item.geometry().size;
                out.push((text, (at.x, at.y, size.width, size.height)));
            }
        }
        stack.extend(item.next_sibling());
        stack.extend(item.first_child());
    }
    out
}

fn methods(out: &mut Vec<crate::params::Out>) -> Vec<(&'static str, Value)> {
    std::mem::take(out).into_iter().map(|(_, m, p)| (m, p)).collect()
}

fn answer_chosen(p: &mut crate::params::Screen, result: Value) {
    let request = p.chosen_request();
    p.reply(request, Ok(result));
}

fn chosen_filter_hash(state: &str, id: &str, sha256: &str, name: &str, filter: i64) -> Value {
    json!({"choices": [{"picker": "reverb", "type": "org.example.reverb-model", "id": id, "sha256": sha256, "name": name, "builtIn": id.is_empty(), "state": state, "filterValue": filter}]})
}

fn chosen_filter(state: &str, id: &str, name: &str, filter: i64) -> Value {
    chosen_filter_hash(state, id, if id.is_empty() { "" } else { "ab" }, name, filter)
}

fn chosen(state: &str, id: &str, name: &str) -> Value {
    chosen_filter(state, id, name, 1)
}

/// The page opened on the layout, its parameters listed and the mode at 1.
fn page(s: &mut Screen) -> crate::params::Screen {
    s.ui.set_screen(7);
    app_theme(s);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "Reverb");
    p.set_layouts(vec![layout()]);
    p.shown();
    methods(&mut p.out);
    p.reply(Request::List, Ok(json!({"parameters": [param(1, "Mix", "Master", 1., false), param(4, "Mode", "Mode", 3., true)]})));
    p.reply(Request::Values, Ok(json!({"values": [{"node": 2, "param": 4, "value": 1.0}]})));
    s.frame();
    p
}

// The element is one tile drawn as the Library's item row: its label, the built-in's name until `assets.chosen` answers,
// then what plays, marked when the load rule found a different item or none.
#[test]
fn the_element_shows_what_plays_and_its_marks() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = page(&mut s);
    // Listing the parameters asked what each picker plays (the page asked nothing of the plugin itself).
    let asked = methods(&mut p.out);
    assert!(asked.iter().any(|(m, a)| *m == "assets.chosen" && a == &json!({"node": 2})), "{asked:?}");
    let t = picker_tile(ui);
    assert_eq!((t.name.as_str(), t.value.as_str(), t.symbol), ("Model", "Oscairn", 0), "the built-in's name before the answer");
    answer_chosen(&mut p, chosen("ok", "hall", "Hall Plate"));
    s.frame();
    let t = picker_tile(ui);
    assert_eq!((t.value.as_str(), t.symbol), ("Hall Plate", 0));
    assert_eq!(t.accessible.as_str(), "Model: Hall Plate");
    png(&s, "item-picker-element");
    answer_chosen(&mut p, chosen("changed", "hall", "Hall Plate"));
    s.frame();
    let t = picker_tile(ui);
    assert_eq!(t.symbol, 1, "changed: a different version plays");
    assert_eq!(t.accessible.as_str(), "Model: Hall Plate, Changed: a different version plays");
    assert!(!t.accessible.as_str().contains("does not fit this device"));
    let (labels, texts) = slint_marks(ui);
    assert!(texts.iter().any(|t| t == "Changed"), "the Row draws the Changed status: {texts:?}");
    assert!(labels.iter().any(|l| l == "Model: Hall Plate, Changed: a different version plays"), "the Row exposes the Changed accessible label: {labels:?}");
    png(&s, "item-picker-element-changed");
    answer_chosen(&mut p, chosen("missing", "", "Oscairn"));
    s.frame();
    let t = picker_tile(ui);
    assert_eq!((t.value.as_str(), t.symbol), ("Oscairn", 2), "missing: the built-in plays");
    assert_eq!(t.accessible.as_str(), "Model: Oscairn, Missing: not installed; the built-in plays");
    assert!(!t.accessible.as_str().contains("does not fit this device"));
    let (labels, texts) = slint_marks(ui);
    assert!(texts.iter().any(|t| t == "Missing"), "the Row draws the Missing status: {texts:?}");
    assert!(labels.iter().any(|l| l == "Model: Oscairn, Missing: not installed; the built-in plays"), "the Row exposes the Missing accessible label: {labels:?}");
    // The element never reaches the engine as a parameter: no screen knob plays it, no value is asked or set for it.
    assert!(methods(&mut p.out).iter().all(|(m, _)| *m != "params.set"));
}

#[test]
fn changed_and_missing_are_drawn_on_a_compact_row() {
    fit_to_window();
    let mut s = Screen::sized(320, 480);
    let ui = s.ui.clone_strong();
    let _p = shot_page(&mut s);
    s.frame();
    s.frame();
    let rects = slint_text_rects(&ui);
    let muted = ui.global::<crate::Theme>().get_muted();
    let ink = slint::Rgb8Pixel { r: muted.red(), g: muted.green(), b: muted.blue() };
    for status in ["Changed", "Missing"] {
        let (_, rect) = rects.iter().find(|(text, _)| text == status).unwrap_or_else(|| panic!("{status} is not a visible text node: {rects:?}"));
        let (x, y, w, h) = *rect;
        assert!(w > 0. && h > 0., "{status} has no drawn geometry: {:?}", (x, y, w, h));
        assert!(x >= 0. && y >= 0. && x + w <= s.w as f32 && y + h <= s.h as f32, "{status} is outside the compact window: {:?}", (x, y, w, h));
        let mut found_ink = false;
        for py in y.floor().max(0.) as usize..(y + h).ceil().min(s.h as f32) as usize {
            for px in x.floor().max(0.) as usize..(x + w).ceil().min(s.w as f32) as usize {
                found_ink |= s.pixels[py * s.w + px] == ink;
            }
        }
        assert!(found_ink, "{status} has no muted text pixels in its rendered rectangle: {:?}", (x, y, w, h));
    }
}

// The dial reaches the element like any tile and a press opens the picker for its type, its cap, its filter's value now
// and the item playing; nothing is sent. A move of the filter's parameter asks `assets.chosen` again.
#[test]
fn the_dial_reaches_it_and_a_press_opens_the_picker() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = page(&mut s);
    answer_chosen(&mut p, chosen("ok", "hall", "Hall Plate"));
    methods(&mut p.out);
    let at = tiles(ui).iter().position(|t| t.kind == 12).unwrap_or(99) as i32;
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: at });
    assert!(picker_tile(ui).cursor, "the border cursor on the element");
    assert_eq!(p.take_pick(), None, "nothing opens before the press");
    p.act(Action::Confirm(None));
    let pick = p.take_pick();
    assert_eq!(
        pick,
        Some(Pick { node: 2, picker: "reverb".into(), item_type: "org.example.reverb-model".into(), label: "Model".into(), none: "Oscairn".into(), max_version: 2, filter: Some("mode".into()), fits: Some(("mode".into(), 1)), chosen: "hall".into(), chosen_hash: "ab".into() })
    );
    assert!(methods(&mut p.out).iter().all(|(m, _)| *m != "params.set" && *m != "assets.choose"), "a press only opens the picker");
    // The mode moves: the host may have reset the choice, so the page asks again, and the picker filters by the new value.
    p.changed(&json!({"changes": [{"node": 2, "param": 4, "kind": "value", "value": 3.0}]}));
    assert!(methods(&mut p.out).iter().any(|(m, _)| *m == "assets.chosen"));
    assert_eq!(p.fits_now("reverb"), Some(3));
}

#[test]
fn picker_focus_is_restored_when_the_page_is_shown_again() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = page(&mut s);
    let at = tiles(ui).iter().position(|t| t.kind == 12).unwrap_or(99) as i32;
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: at });
    p.act(Action::Confirm(None));
    assert!(p.take_pick().is_some(), "the press opened the picker");
    assert!(p.picker_return_pending(), "opening remembers the picker stop");
    p.hidden();
    // A grid resize while the Library is open must not consume the return stop or put its cursor back.
    s.ui.set_screen(13);
    p.shown();
    assert!(p.picker_return_pending(), "a resize behind the picker does not consume the return stop");
    // Part Edit changes the grid area too; the same transient callback is harmless there.
    super::tab_placement::in_part_edit(&mut s, true);
    p.shown();
    assert!(p.picker_return_pending(), "Part Edit's resize does not consume the return stop");
    s.ui.set_screen(7);
    p.shown();
    assert!(picker_tile(ui).cursor, "Back and Picked both return to the stop that opened the picker");
    assert!(!p.picker_return_pending(), "the actual Params return consumes the pending stop");
}

fn relayout_layout(mode: &str, min_width: u32, reverse: bool) -> String {
    let mut pickers = vec![
        json!({"element": "item-picker", "id": "reverb", "type": "org.example.reverb-model", "label": "Model", "maxVersion": 2, "filter": {"field": "mode", "param": 4}}),
        json!({"element": "item-picker", "id": "other", "type": "org.example.other-model", "label": "Other model"}),
    ];
    if reverse {
        pickers.reverse();
    }
    let mut elements = vec![
        json!({"element": "knob", "parameter": {"module": "Master", "field": "", "index": 0}}),
        json!({"element": "list", "parameter": {"module": "Mode", "field": "", "index": 0}}),
    ];
    elements.extend(pickers);
    json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": mode, "min": {"width": min_width, "height": 150}}, "pages": [{"id": "main", "title": "Main", "elements": elements}]}).to_string()
}

#[test]
fn picker_focus_follows_the_picker_identity_across_relayout() {
    fit_to_window();
    let mut s = Screen::sized(800, 480);
    s.ui.set_screen(7);
    app_theme(&s);
    let ui = s.ui.clone_strong();
    let grid = ui.global::<crate::GridState>();
    grid.set_view_width(800.);
    grid.set_view_height(480.);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "Reverb");
    // At 800 the narrow layout is second; at 1000 the wide layout is first and its picker order is reversed.
    p.set_layouts(vec![relayout_layout("full", 900, true), relayout_layout("full", 300, false)]);
    p.shown();
    methods(&mut p.out);
    p.reply(Request::List, Ok(json!({"parameters": [param(1, "Mix", "Master", 1., false), param(4, "Mode", "Mode", 3., true)]})));
    p.reply(Request::Values, Ok(json!({"values": [{"node": 2, "param": 4, "value": 1.0}]})));
    methods(&mut p.out);
    s.frame();
    let at = tiles(&ui).iter().position(|t| t.kind == 12 && t.name.as_str() == "Model").unwrap() as i32;
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: at });
    p.act(Action::Confirm(None));
    assert_eq!(p.take_pick().map(|p| p.picker), Some("reverb".into()), "the press opened reverb");
    p.hidden();
    s.ui.set_screen(13);
    grid.set_view_width(1000.);
    p.shown();
    assert!(p.picker_return_pending(), "the transient resize keeps the return identity");
    s.ui.set_screen(7);
    p.shown();
    let focused = tiles(&ui).iter().find(|t| t.cursor).map(|t| t.name.to_string());
    assert_eq!(focused.as_deref(), Some("Model"), "the same picker ID is found after its host parameter ID changes: {focused:?}");
    assert!(!p.picker_return_pending());
}

#[test]
fn chosen_replies_keep_their_node_picker_and_filter_generation() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    let mut p = page(&mut s);
    let old = p.chosen_request();
    methods(&mut p.out); // the page-wide request is in flight
    let at = tiles(&ui).iter().position(|t| t.kind == 12).unwrap() as i32;
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: at });
    p.act(Action::Confirm(None));
    let pick = p.take_pick().unwrap();
    p.reply(old.clone(), Ok(chosen("ok", "initial", "Initial")));
    s.frame();
    assert_eq!(picker_tile(&ui).value.as_str(), "Initial", "a page-wide answer may arrive after the picker opens");
    methods(&mut p.out);
    p.changed(&json!({"changes": [{"node": 2, "param": 4, "kind": "value", "value": 3.0}]}));
    let middle = p.chosen_request();
    assert!(matches!(&middle, Request::Chosen(r) if r.pick.as_ref().is_some_and(|p| p.fits == Some(("mode".into(), 3)))));
    methods(&mut p.out); // the mode-3 request is in flight too
    p.changed(&json!({"changes": [{"node": 2, "param": 4, "kind": "value", "value": 2.0}]}));
    let newest = p.chosen_request();
    assert!(matches!(&newest, Request::Chosen(r) if r.pick.as_ref().is_some_and(|p| p.fits == Some(("mode".into(), 2)))));
    methods(&mut p.out);
    let mut current_pick = pick.clone();
    current_pick.fits = Some(("mode".into(), 2));
    match &newest {
        Request::Chosen(r) => assert!(p.chosen_request_matches_pick(r, &current_pick), "the shell gate accepts the current picker and filter"),
        _ => panic!("assets.chosen request"),
    }
    p.reply(newest.clone(), Ok(chosen_filter("ok", "current", "Current", 2)));
    s.frame();
    assert_eq!(picker_tile(&ui).value.as_str(), "Current");
    // Late answers for the old page read, the older mode, another node, or another filter cannot overwrite it.
    p.reply(middle, Ok(chosen_filter("ok", "middle", "Middle", 3)));
    p.reply(old, Ok(chosen_filter("ok", "old", "Old", 1)));
    let mut wrong_node = newest.clone();
    if let Request::Chosen(r) = &mut wrong_node {
        r.node = 99;
    }
    p.reply(wrong_node, Ok(chosen_filter("ok", "wrong-node", "Wrong node", 2)));
    let mut wrong_filter = newest.clone();
    if let Request::Chosen(r) = &mut wrong_filter {
        r.pick.as_mut().unwrap().fits = Some(("mode".into(), 3));
    }
    p.reply(wrong_filter, Ok(chosen_filter("ok", "wrong-filter", "Wrong filter", 3)));
    s.frame();
    assert_eq!(picker_tile(&ui).value.as_str(), "Current", "only the current request's answer is applied");
}

#[test]
fn non_back_picker_exit_clears_the_return_stop() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    let mut p = page(&mut s);
    let at = tiles(&ui).iter().position(|t| t.kind == 12).unwrap() as i32;
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: at });
    p.act(Action::Confirm(None));
    assert!(p.take_pick().is_some());
    p.hidden();
    // The shell calls this for Home and every other exit except Back and Picked.
    p.cancel_pick_return();
    s.ui.set_screen(7);
    p.shown();
    assert!(!picker_tile(&ui).cursor, "a non-Back/Picked exit leaves no old stop to restore");
    assert!(!p.picker_return_pending());
}

// A choice is one `assets.choose`; when it is taken the page asks what plays again; a refusal is said on the page.
#[test]
fn a_choice_is_one_request_and_a_refusal_is_said() {
    let mut s = Screen::new();
    let mut p = page(&mut s);
    methods(&mut p.out);
    p.choose_item("reverb", "hall", "ab");
    let choose = p.out.last().expect("the choose request").0.clone();
    assert_eq!(methods(&mut p.out), [("assets.choose", json!({"node": 2, "picker": "reverb", "id": "hall", "sha256": "ab"}))]);
    p.reply(choose, Ok(json!({"accepted": true})));
    assert_eq!(methods(&mut p.out).iter().map(|o| o.0).collect::<Vec<_>>(), ["assets.chosen"]);
    p.choose_item("reverb", "hall", "ab");
    let refusal = p.out.last().expect("the second choose request").0.clone();
    methods(&mut p.out);
    p.reply(refusal, Err(crate::client::Error { code: -32003, message: "the model does not fit Plate".into(), data: Value::Null }));
    s.frame();
    let rest = methods(&mut p.out);
    assert!(rest.is_empty(), "a refusal asks nothing more: {rest:?}");
}

/// The picker's items: an id, a name, its tags, the modes it fits and its content hash (none: every mode).
type Stock = (String, String, Vec<&'static str>, Option<Vec<i64>>, String);

fn stock(n: usize) -> Vec<Stock> {
    (0..n).map(|i| (format!("m{i:04}"), format!("Model {i:04}"), if i % 2 == 0 { vec!["dark"] } else { vec!["bright"] }, (i % 3 == 0).then(|| vec![3]), format!("h-m{i:04}"))).collect()
}

/// The Library opened as the picker, and the engine's answers by hand (the queries kept to look at).
struct Picker {
    s: Screen,
    c: Library,
    items: Vec<Stock>,
    queries: Vec<Value>,
    /// The queries asked and not yet answered.
    waiting: Vec<crate::library::Send>,
}

impl Picker {
    fn new(items: Vec<Stock>) -> Picker {
        Self::with_filter(items, Some(1))
    }

    fn unknown_filter(items: Vec<Stock>) -> Picker {
        Self::with_filter(items, None)
    }

    fn with_filter(items: Vec<Stock>, value: Option<i64>) -> Picker {
        let s = Screen::new();
        tall(&s.ui);
        let mut c = Library::new(&s.ui);
        c.pick(Pick { node: 2, picker: "reverb".into(), item_type: "org.example.reverb-model".into(), label: "Model".into(), none: "Oscairn".into(), max_version: 2, filter: Some("mode".into()), fits: value.map(|v| ("mode".into(), v)), chosen: String::new(), chosen_hash: String::new() });
        c.open();
        c.shown();
        let mut p = Picker { s, c, items, queries: vec![], waiting: vec![] };
        p.ask();
        p
    }

    /// Takes what the screen asked: the queries wait for `answer`, the rest is answered at once.
    fn ask(&mut self) {
        for send in std::mem::take(&mut self.c.out) {
            if send.method == "library.query" {
                self.queries.push(send.params.clone());
                self.waiting.push(send);
            } else {
                let r = match send.method {
                    "library.libraries" => json!({"libraries": [{"id": "friend", "name": "A Friend's", "items": 3}, {"id": "synths", "name": "Synth Pack", "items": 40}]}),
                    "packages.installed" => json!({"packages": []}),
                    _ => json!({"state": "idle"}),
                };
                self.c.reply(send.request, Ok(r));
            }
        }
    }

    /// The queries answered as the engine would: text, tags and `fits` narrowing, at most `limit`, `total` all that match.
    fn answer(&mut self) {
        for send in std::mem::take(&mut self.waiting) {
            let q = &send.params;
            let text = q["text"].as_str().unwrap_or_default().to_lowercase();
            let tags: Vec<&str> = q["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let fits = q["fits"]["value"].as_i64();
            let matched: Vec<&Stock> = self.items.iter().filter(|i| i.1.to_lowercase().contains(&text) && tags.iter().all(|t| i.2.contains(t)) && i.3.as_ref().is_none_or(|m| fits.is_none_or(|f| m.contains(&f)))).collect();
            let limit = q["limit"].as_u64().unwrap_or(200) as usize;
            let mut counts: Vec<(String, u64)> = vec![];
            for t in matched.iter().flat_map(|i| &i.2) {
                match counts.iter_mut().find(|c| c.0 == *t) {
                    Some(c) => c.1 += 1,
                    None => counts.push((t.to_string(), 1)),
                }
            }
            let items: Vec<Value> = matched.iter().take(limit).map(|i| json!({"id": i.0, "name": i.1, "type": "org.example.reverb-model", "tags": i.2, "hash": i.4, "version": 1})).collect();
            let of_type: Vec<&Stock> = self.items.iter().filter(|i| i.3.as_ref().is_none_or(|m| fits.is_none_or(|f| m.contains(&f)))).collect();
            let type_tags: std::collections::BTreeSet<&str> = of_type.iter().flat_map(|i| i.2.iter().copied()).collect();
            let sources = if of_type.is_empty() { json!([]) } else { json!(["friend", "mine"]) };
            let r = json!({"items": items, "total": matched.len(), "sources": sources, "typeTags": type_tags, "tags": counts.iter().map(|c| json!({"tag": c.0, "count": c.1})).collect::<Vec<_>>()});
            self.c.reply(send.request, Ok(r));
        }
        self.ask();
    }

    fn act(&mut self, action: Action) -> Outcome {
        let o = self.c.act(action);
        self.ask();
        o
    }

    fn ui(&self) -> &Shell {
        &self.s.ui
    }

    fn side_labels(&self) -> Vec<String> {
        self.ui().global::<LibraryState>().get_side_rows().iter().map(|r| r.label.to_string()).collect()
    }
}

// Opening asks the picker's type off the frame (its cap, its filter's value, the most the engine gives), and shows the
// built-in and a calm loading row until the answer; then the built-in stays pinned first under the search, a tag and a
// new filter value, each of which asks again. The bar has no actions: nothing is auditioned from it.
#[test]
fn the_built_in_is_pinned_first_under_every_filter() {
    let mut p = Picker::new(stock(12));
    assert_eq!(p.queries, [json!({"type": "org.example.reverb-model", "limit": 1000, "maxVersion": 2, "fits": {"field": "mode", "value": 1}})]);
    let r = rows(p.ui());
    assert_eq!(labels(p.ui()), ["Oscairn", "Loading…"]);
    assert!(r[1].busy && !r[1].warn, "a calm loading row, not a warning");
    assert_eq!(r[0].value.as_str(), "Playing", "the built-in plays now");
    assert_eq!(r[0].status.as_str(), "Built in", "the pinned choice is named, not just another item row");
    assert_eq!(r[0].accessible.as_str(), "Oscairn, built in, playing now");
    assert_eq!(crate::tests::library::tabs(p.ui()), ["Model"]);
    assert!(p.c.bar_tools().is_empty());
    assert_eq!(p.c.path(), ["Library", "Choose Model"]);
    p.answer();
    let side = p.side_labels();
    assert!(!side.iter().any(|l| l == "Favorites" || l == "Recent"), "pick mode offers makers and tags, not Favorites/Recent: {side:?}");
    assert!(side.iter().any(|l| l == "Libraries") && side.iter().any(|l| l == "Mine") && side.iter().any(|l| l == "Tags"), "the pick-mode sidebar keeps its sections: {side:?}");
    let all = labels(p.ui());
    assert_eq!(all.first().map(String::as_str), Some("Oscairn"));
    assert!(all.contains(&"Model 0001".to_string()) && !all.contains(&"Model 0000".to_string()), "a model for mode 3 only is left out at 1: {all:?}");
    // The search, typed on the keyboard.
    assert!(matches!(p.c.ask_search(), Outcome::Prompt(t, _) if t == "Search the Model"));
    p.c.entered("0002");
    p.ask();
    assert_eq!(labels(p.ui()), ["Oscairn", "Loading…"], "the list asked again shows the loading row");
    p.answer();
    assert_eq!(labels(p.ui()), ["Oscairn", "Model 0002"]);
    assert_eq!(p.queries.last().map(|q| q["text"].clone()), Some(json!("0002")));
    p.c.clear_search();
    p.ask();
    p.answer();
    // A tag, chosen by buttons: the left knob into the sidebar, the dial onto the tag, a press.
    p.act(Action::Move { pane: Some(0), by: 1 });
    let at = p.side_labels().iter().position(|l| l.starts_with("bright"));
    assert!(at.is_some(), "the tags in the sidebar: {:?}", p.side_labels());
    let on = p.ui().global::<LibraryState>().get_side_rows().iter().position(|r| r.cursor).unwrap_or(0);
    p.act(Action::Move { pane: None, by: at.unwrap_or(0) as i32 - on as i32 });
    p.act(Action::Confirm(None));
    assert_eq!(p.queries.last().map(|q| q["tags"].clone()), Some(json!(["bright"])));
    p.answer();
    let all = labels(p.ui());
    assert_eq!(all.first().map(String::as_str), Some("Oscairn"));
    assert!(all.iter().skip(1).all(|l| ["Model 0001", "Model 0005", "Model 0007", "Model 0011"].contains(&l.as_str())), "{all:?}");
    // The filter's parameter moves while the picker is open: the list is asked for the new value.
    p.c.refit(3);
    p.ask();
    assert_eq!(p.queries.last().map(|q| q["fits"].clone()), Some(json!({"field": "mode", "value": 3})));
    p.answer();
    assert_eq!(labels(p.ui()).first().map(String::as_str), Some("Oscairn"));
    assert!(labels(p.ui()).contains(&"Model 0003".to_string()), "a mode 3 model fits now");
}

// The picker offers the libraries and tags its type's items have and no other (#925): not an installed pack of Sounds. One
// chosen that the type no longer has once the filter's parameter moved is let go when the list comes, and the list asked
// again without it, so it is never empty for a choice that cannot be seen.
#[test]
fn only_the_types_own_libraries_and_tags_are_offered() {
    let mut p = Picker::new(vec![
        ("a".into(), "Hall".into(), vec!["bright"], Some(vec![1]), "h-a".into()),
        ("b".into(), "Room".into(), vec!["dark"], None, "h-b".into()),
    ]);
    p.answer();
    assert_eq!(p.side_labels(), ["Libraries", "All", "Mine", "A Friend's", "Tags", "bright", "dark"]);
    p.act(Action::Move { pane: Some(0), by: 1 });
    p.act(Action::Move { pane: None, by: 5 });
    p.act(Action::Confirm(None));
    assert_eq!(p.queries.last().map(|q| q["tags"].clone()), Some(json!(["bright"])));
    p.answer();
    assert_eq!(labels(p.ui()), ["Oscairn", "Hall"]);
    p.c.refit(3); // nothing bright fits it
    p.ask();
    p.answer();
    assert_eq!(p.queries.last().map(|q| (q["tags"].clone(), q["fits"]["value"].clone())), Some((Value::Null, json!(3))), "asked again without the tag");
    p.answer();
    assert_eq!(labels(p.ui()), ["Oscairn", "Room"]);
    assert_eq!(p.side_labels(), ["Libraries", "All", "Mine", "A Friend's", "Tags", "dark"]);
}

// The dial moves the cursor and nothing is chosen (or auditioned) until Enter; Enter on an item names its id and hash,
// on the built-in names none; Back closes with nothing chosen.
#[test]
fn enter_chooses_and_back_changes_nothing() {
    let mut p = Picker::new(stock(6));
    p.answer();
    let o = p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(o, Outcome::Stay);
    let o = p.act(Action::Move { pane: Some(1), by: 2 });
    assert_eq!(o, Outcome::Stay, "the knob under the screen scrolls the list as the dial does");
    assert!(p.c.out.is_empty() && p.waiting.is_empty(), "a cursor move asks nothing: no preview");
    let at = rows(p.ui()).iter().position(|r| r.cursor);
    assert_eq!(at, Some(2));
    let label = labels(p.ui())[2].clone();
    let id = p.items.iter().find(|i| i.1 == label).map(|i| i.0.clone()).unwrap_or_default();
    assert_eq!(p.act(Action::Confirm(None)), Outcome::Picked(id.clone(), format!("h-{id}")));
    // The built-in, by going back to the top.
    p.act(Action::End(-1));
    assert_eq!(p.act(Action::Confirm(None)), Outcome::Picked(String::new(), String::new()));
    // Back: the cursor dropped, then out with nothing chosen.
    assert_eq!(p.act(Action::Cancel(None)), Outcome::Stay);
    assert_eq!(p.act(Action::Cancel(None)), Outcome::Back);
    // Leaving the screen ends the picker: the Library opens on its own list next.
    p.c.hidden();
    assert!(p.c.picking().is_none());
}

// 1000 items (the most a query gives) build only the page of rows the window shows, as 10 do: the frame's cost does not
// grow with the list. The footer says there are more than the list holds.
#[test]
fn a_thousand_items_build_one_page_of_rows() {
    let mut few = Picker::new(stock(10));
    few.answer();
    few.s.frame();
    few.c.show(); // laid out again for the rows the window now holds
    let per = few.ui().global::<PartState>().get_rows_per_view() as usize;
    let small = rows(few.ui()).len();
    let mut many = Picker::new(stock(3000)); // 2000 fit mode 1
    many.answer();
    let started = std::time::Instant::now();
    many.s.frame();
    let first = started.elapsed();
    many.c.row_builds.set(0);
    many.c.show();
    let built = many.c.row_builds.get();
    assert!(built <= per + 3, "only the visible rows and cursor notes are built: {built} of {} items, {per} per view", many.items.len());
    assert!(built < many.items.len(), "the whole 1000-item list was built for one frame: {built}");
    let shown = rows(many.ui()).len();
    assert!(per > 1 && shown <= per + 1, "one view of rows ({per}), not {shown}");
    assert_eq!(small, 7, "a short list's rows all reach the window: the built-in and the 6 of 10 that fit mode 1");
    assert!(shown >= small, "the long list fills the view as the short one does");
    let view = many.ui().global::<PartState>().get_view().to_string();
    assert!(view.contains("of 1001") && view.contains("2000 in all"), "the built-in and 1000 items of 2000: {view}");
    // To the end and back: still one page, the last item reached by the buttons.
    many.act(Action::Move { pane: None, by: 1 }); // the cursor shown, then to the end
    many.act(Action::End(1));
    many.s.frame();
    assert!(rows(many.ui()).len() <= per + 1);
    let last = many.items.iter().filter(|i| i.3.as_ref().is_none_or(|m| m.contains(&1))).nth(999).map(|i| i.1.clone());
    assert_eq!(labels(many.ui()).last().cloned(), last);
    assert!(rows(many.ui()).last().is_some_and(|r| r.cursor), "the cursor on the last row");
    // A headless frame of the 1000-item list: printed, as the device measure is (ui/PROGRESS.md); not a pass or fail here.
    println!("item picker: first frame with 1000 items {first:?}, {shown} rows of {per} per view");
}

#[test]
fn playing_requires_the_choice_hash() {
    let mut items = stock(2);
    items[0].0 = "duplicate".into();
    items[1].0 = "duplicate".into();
    items[0].3 = None;
    items[1].3 = None;
    items[0].4 = "hash-a".into();
    items[1].4 = "hash-b".into();
    let mut p = Picker::new(items);
    p.answer();
    p.c.set_chosen("duplicate".into(), "hash-b".into(), Some(1));
    let current = rows(p.ui());
    assert!(current.iter().any(|r| r.label.as_str() == "Model 0001" && r.value.as_str() == "Playing"));
    assert!(!current.iter().any(|r| r.label.as_str() == "Model 0000" && r.value.as_str() == "Playing"), "the same id with another hash is not playing: {current:?}");
    p.c.set_chosen("duplicate".into(), "hash-a".into(), Some(1));
    let current = rows(p.ui());
    assert!(current.iter().any(|r| r.label.as_str() == "Model 0000" && r.value.as_str() == "Playing"));
    assert!(!current.iter().any(|r| r.label.as_str() == "Model 0001" && r.value.as_str() == "Playing"));
}

#[test]
fn an_unknown_filter_waits_instead_of_listing_every_item() {
    let mut p = Picker::unknown_filter(stock(12));
    assert!(p.queries.is_empty(), "an unresolved filter must not issue an unfiltered query: {:?}", p.queries);
    assert_eq!(labels(p.ui()), ["Oscairn", "Loading…"]);
    p.c.set_chosen(String::new(), String::new(), Some(3));
    p.ask();
    assert_eq!(p.queries.len(), 1);
    assert_eq!(p.queries[0]["fits"], json!({"field": "mode", "value": 3}));
    p.answer();
    assert!(labels(p.ui()).contains(&"Model 0003".to_string()), "the recovered filter lists its items: {:?}", labels(p.ui()));
}

#[test]
fn picker_query_state_is_invalidated_on_exit_and_reentry() {
    let mut p = Picker::new(stock(4));
    let pick = p.c.picking().expect("the open picker").clone();
    let old = p.waiting.pop().expect("the first query");
    p.c.hidden();
    p.c.reply(old.request, Ok(json!({"items": [{"id": "old", "name": "Old model", "hash": "old-hash", "tags": ["old-tag"]}], "total": 1, "tags": [{"tag": "dark", "count": 4}]})));
    p.c.shown();
    assert!(!labels(p.ui()).contains(&"Old model".to_string()), "a late answer repopulated the normal Library");
    assert!(!p.side_labels().iter().any(|l| l == "dark" || l == "bright"), "picker tags leaked into the normal Library");
    p.c.pick(pick);
    p.c.open();
    p.c.shown();
    p.ask();
    assert!(!p.side_labels().iter().any(|l| l == "dark" || l == "bright"), "old tags appeared before the new picker answer");
    assert_eq!(labels(p.ui()), ["Oscairn", "Loading…"]);
}

#[test]
fn picker_loading_and_details_use_picker_chrome() {
    let mut p = Picker::new(stock(4));
    let footer = super::library::footer(p.ui()).1;
    assert!(footer.contains("Choices 1–2 of 2"), "the loading row is included in the count: {footer}");
    let lines = super::library::info(p.ui());
    assert!(lines.contains(&"Loading choices…".to_string()), "{lines:?}");
    assert!(!lines.join(" ").contains("Performance"), "a model picker is not a Performance: {lines:?}");
    p.answer();
    p.c.toggle_info();
    let lines = super::library::info(p.ui());
    assert!(lines.iter().any(|l| l == "Model"), "the picker's own label heads Details: {lines:?}");
    assert!(lines.join(" ").contains("Choices"), "Details uses picker choices, not Performances: {lines:?}");
    assert!(!lines.join(" ").contains("Performance"));
    p.c.refit(3);
    let lines = super::library::info(p.ui());
    assert!(lines.contains(&"Loading choices…".to_string()), "a refilter shows loading, not stale Details: {lines:?}");
    assert!(!lines.contains(&"Model 0001".to_string()), "the previous item remained in Details while loading: {lines:?}");
}

#[test]
fn choose_replies_do_not_cross_nodes() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    let mut p = page(&mut s);
    methods(&mut p.out);
    p.choose_item("reverb", "hall", "ab");
    let success = p.out.last().expect("the first choose request").0.clone();
    methods(&mut p.out);
    p.choose_item("reverb", "hall", "ab");
    let refusal = p.out.last().expect("the second choose request").0.clone();
    methods(&mut p.out);
    p.open(3, "Other");
    methods(&mut p.out);
    assert!(!p.reply(success, Ok(json!({"accepted": true}))), "a late success is not current");
    assert!(!p.reply(refusal, Err(crate::client::Error { code: -32003, message: "the model does not fit Plate".into(), data: Value::Null })), "a late refusal is not current");
    s.frame();
    assert!(methods(&mut p.out).is_empty(), "a late choose answer asked for another choice");
    let message = ui.global::<crate::GridState>().get_message().to_string();
    assert!(!message.contains("the model does not fit Plate"), "a late refusal reached the new node: {message}");
}

#[test]
fn coalesced_settle_does_not_relayout_behind_the_picker() {
    fit_to_window();
    let mut s = Screen::sized(800, 480);
    s.ui.set_screen(7);
    app_theme(&s);
    let ui = s.ui.clone_strong();
    let grid = ui.global::<crate::GridState>();
    grid.set_view_width(800.);
    grid.set_view_height(480.);
    let mut p = crate::params::Screen::new(&s.ui).coalescing();
    p.open(2, "Reverb");
    p.set_layouts(vec![relayout_layout("full", 900, true), relayout_layout("full", 300, false)]);
    p.shown();
    methods(&mut p.out);
    p.reply(Request::List, Ok(json!({"parameters": [param(1, "Mix", "Master", 1., false), param(4, "Mode", "Mode", 3., true)]})));
    p.reply(Request::Values, Ok(json!({"values": [{"node": 2, "param": 4, "value": 1.0}]})));
    methods(&mut p.out);
    s.frame();
    let at = tiles(&ui).iter().position(|t| t.kind == 12 && t.name.as_str() == "Model").unwrap() as i32;
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: at });
    p.act(Action::Confirm(None));
    assert!(p.take_pick().is_some());
    p.hidden();
    s.ui.set_screen(13);
    let before = p.chosen_request();
    grid.set_view_width(1000.);
    p.changed(&json!({"changes": [{"node": 2, "param": 1, "kind": "value", "value": 0.5}]}));
    p.settle();
    assert_eq!(p.chosen_request(), before, "a coalesced resize behind the picker changed the chosen generation");
    assert!(p.picker_return_pending(), "the return stop was consumed behind the picker");
}

// The whole walk on the shell by panel moves alone, as a device's buttons and dial send them: Home, the part, its insert
// chain, the plugin's Parameters; the dial onto the picker, a press opens the Library's list for its type over the page;
// Back closes it with nothing sent; again, the dial onto an item and a press: one `assets.choose`, the page back, and the
// element names the item when `assets.chosen` answers.
#[test]
fn the_picker_walked_on_the_shell_by_buttons() {
    let folder = std::env::temp_dir().join(format!("oscairn-item-picker-walk-{}", std::process::id()));
    let _ = std::fs::create_dir_all(folder.join("Layouts"));
    let _ = std::fs::write(folder.join("Layouts/reverb.json"), layout());
    let mut f = Fixture::on("item-picker-walk", None);
    f.engine.answer(); // session.hello
    f.pump();
    let mut graph = super::part::part_graph();
    graph["nodes"][1]["plugin"] = json!({"name": "Chorus", "id": "org.example.reverb", "version": "1.0.0", "path": folder.to_string_lossy()});
    let ui = f.screen.ui.clone_strong();
    let saw: std::rc::Rc<std::cell::RefCell<Vec<(String, Value)>>> = Default::default();
    let choice = std::rc::Rc::new(std::cell::RefCell::new(chosen("ok", "", "Oscairn")));
    let held = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Value>::new()));
    let hold_chosen = std::rc::Rc::new(std::cell::Cell::new(false));
    let settle = |f: &mut Fixture, saw: &std::rc::Rc<std::cell::RefCell<Vec<(String, Value)>>>| {
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(12)) {
            let method = r["method"].as_str().unwrap_or_default().to_string();
            if method == "assets.chosen" && hold_chosen.get() {
                held.borrow_mut().push(r.clone());
                continue;
            }
            let result = match method.as_str() {
                "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
                "graph.get" => graph.clone(),
                "params.list" => json!({"parameters": [param(1, "Mix", "Master", 1., false), param(4, "Mode", "Mode", 3., true)]}),
                "params.get" => json!({"values": [{"node": 2, "param": 4, "value": 1.0}]}),
                "params.text" => json!({"text": "1"}),
                "assets.chosen" => choice.borrow().clone(),
                "assets.choose" => {
                    *choice.borrow_mut() = chosen_filter_hash("ok", "m0001", "h1", "Model 0001", 1);
                    json!({"accepted": true})
                }
                "library.query" => json!({"items": [{"id": "m0001", "name": "Model 0001", "hash": "h1", "tags": []}, {"id": "m0002", "name": "Model 0002", "hash": "h2", "tags": []}], "total": 2, "tags": []}),
                "library.libraries" => json!({"libraries": []}),
                "packages.installed" => json!({"packages": []}),
                "session.status" => json!({"midiInputs": [], "midiOutputs": []}),
                "harmony.get" => json!({"key": {"root": 0, "scale": [0, 2, 4, 5, 7, 9, 11], "name": "Major"}, "parts": [], "scales": ["Major"]}),
                "edit.history" => json!({"undo": "", "redo": ""}),
                "record.get" => json!({"recording": 0, "retro": {"seconds": 30}, "takes": []}),
                "parts.meters" => json!({"meters": []}),
                _ => json!({}),
            };
            saw.borrow_mut().push((method.clone(), r["params"].clone()));
            f.reply(&r, json!({"result": result}));
        }
    };
    settle(&mut f, &saw);
    let mut total = std::collections::BTreeMap::<String, i64>::new();
    let mut nav = |f: &mut Fixture, key: &str, by: i64| {
        *total.entry(key.into()).or_default() += by;
        f.navigation(json!(total.clone()));
    };
    nav(&mut f, "move", 0); // the first read is only a baseline
    nav(&mut f, "move", 1);
    nav(&mut f, "confirm", 1);
    settle(&mut f, &saw);
    nav(&mut f, "move:1", 1);
    nav(&mut f, "confirm:1", 1);
    settle(&mut f, &saw);
    super::part_page::choose(&ui, "Insert effects…", "", &mut |key, by| {
        nav(&mut f, key, by);
        settle(&mut f, &saw);
    });
    super::chain::chain_press(&ui, 1, "Parameters", &mut |key, by| {
        nav(&mut f, key, by);
        settle(&mut f, &saw);
    });
    {
        let mut step = |key: &str, by: i64| {
            nav(&mut f, key, by);
            settle(&mut f, &saw);
        };
        assert_eq!(ui.get_screen(), 7, "the parameter page");
        assert!(saw.borrow().iter().any(|(m, p)| m == "assets.chosen" && p["node"] == 2), "the page asked what its picker plays");
        assert_eq!(picker_tile(&ui).value.as_str(), "Oscairn");
        // The dial onto the element, a press: the picker over the page.
        for _ in 0..10 {
            if picker_tile(&ui).cursor {
                break;
            }
            step("move", 1);
        }
        assert!(picker_tile(&ui).cursor, "the dial reaches the element");
        step("confirm", 1);
        assert_eq!((ui.get_screen(), title(&ui)), (13, "Library › Choose Model".to_string()), "the picker opens");
        assert!(saw.borrow().iter().any(|(m, p)| m == "library.query" && p["type"] == "org.example.reverb-model" && p["fits"] == json!({"field": "mode", "value": 1}) && p["maxVersion"] == 2));
        assert_eq!(labels(&ui), ["Oscairn", "Model 0001", "Model 0002"], "the built-in pinned first");
    }

    // graph.changed also refreshes a choice while the Library picker, not Params, is on screen.
    *choice.borrow_mut() = chosen_filter_hash("ok", "m0001", "h1", "Model 0001", 1);
    hold_chosen.set(true);
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
    f.pump();
    settle(&mut f, &saw);
    let graph_requests = held.borrow().clone();
    assert_eq!(graph_requests.len(), 1, "graph.changed must refresh the open picker: {graph_requests:?}");
    hold_chosen.set(false);
    f.reply(&graph_requests[0], json!({"result": chosen_filter_hash("ok", "m0001", "h1", "Model 0001", 1)}));
    settle(&mut f, &saw);
    held.borrow_mut().clear();
    assert!(rows(&ui).iter().any(|r| r.label.as_str() == "Model 0001" && r.value.as_str() == "Playing"), "the graph refresh updated the open picker");
    // The choice can change while the picker stays open: its playing rows follow the new assets.chosen answer.
    *choice.borrow_mut() = chosen_filter_hash("ok", "m0002", "h2", "Model 0002", 3);
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "params.changed", "params": {"changes": [{"node": 2, "param": 4, "kind": "value", "value": 3.0}]}})));
    f.pump();
    settle(&mut f, &saw);
    let current = rows(&ui);
    assert_eq!(current[0].value.as_str(), "", "the built-in is no longer playing");
    assert!(current.iter().any(|r| r.label.as_str() == "Model 0002" && r.value.as_str() == "Playing"), "the new choice is playing now: {current:?}");
    // Hold two filter generations and answer them backwards: the shell must ignore the older answer.
    hold_chosen.set(true);
    for value in [2.0, 1.0] {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "params.changed", "params": {"changes": [{"node": 2, "param": 4, "kind": "value", "value": value}]}})));
        f.pump();
        settle(&mut f, &saw);
    }
    hold_chosen.set(false);
    let requests = held.borrow().clone();
    assert_eq!(requests.len(), 2, "two filter generations are in flight: {requests:?}");
    f.reply(&requests[1], json!({"result": chosen_filter_hash("ok", "m0001", "h1", "Model 0001", 1)}));
    f.reply(&requests[0], json!({"result": chosen_filter_hash("ok", "m0002", "h2", "Model 0002", 2)}));
    settle(&mut f, &saw);
    *choice.borrow_mut() = chosen_filter_hash("ok", "m0001", "h1", "Model 0001", 1);
    let current = rows(&ui);
    assert!(
        current.iter().any(|r| r.label.as_str() == "Model 0001" && r.value.as_str() == "Playing")
            && !current.iter().any(|r| r.label.as_str() == "Model 0002" && r.value.as_str() == "Playing"),
        "only the newest answer is playing; the late older answer is ignored: {current:?}"
    );
    let mut step = |key: &str, by: i64| {
        nav(&mut f, key, by);
        settle(&mut f, &saw);
    };
    // The search by buttons: the dial onto the first row, up to the row of tabs, on to the search box, a press; the
    // on-screen keyboard typed by the dial (its first letter q, then m) and Done.
    crate::shell::set_text_on_screen(true);
    step("move", 1);
    step("move", -1);
    step("move", 1);
    step("confirm", 1);
    let keys = ui.global::<crate::KeyboardState>();
    assert!(keys.get_open(), "the keyboard opens for the search");
    assert_eq!(keys.get_title().as_str(), "Search the Model");
    let key = |ui: &Shell| ui.global::<crate::KeyboardState>().get_keys().iter().find(|k| k.cursor).map(|k| k.label.to_string());
    for _ in 0..60 {
        if key(&ui).as_deref() == Some("m") {
            break;
        }
        step("move", 1);
    }
    step("confirm", 1);
    for _ in 0..60 {
        if key(&ui).as_deref() == Some("Done") {
            break;
        }
        step("move", -1);
    }
    step("confirm", 1);
    assert!(!ui.global::<crate::KeyboardState>().get_open());
    assert!(saw.borrow().iter().any(|(m, p)| m == "library.query" && p["text"] == "m" && p["type"] == "org.example.reverb-model"), "the search asks the picker's type again");
    assert_eq!(labels(&ui).first().map(String::as_str), Some("Oscairn"), "the built-in stays first under the search");
    // Back (the panel's cancel is the bar's Back): the page again, nothing chosen.
    step("move", 1);
    step("cancel", 1);
    assert_eq!(ui.get_screen(), 7, "Back closes the picker onto the page");
    assert!(picker_tile(&ui).cursor, "Back restores the picker stop on the page");
    assert!(!saw.borrow().iter().any(|(m, _)| m == "assets.choose"), "Back changes nothing");
    // Again, and Enter on the first item.
    step("confirm", 1);
    assert_eq!(ui.get_screen(), 13);
    step("move", 1);
    step("move", 1);
    step("confirm", 1);
    assert_eq!(ui.get_screen(), 7, "a choice closes the picker");
    assert!(picker_tile(&ui).cursor, "Picked restores the picker stop on the page");
    let chose: Vec<Value> = saw.borrow().iter().filter(|(m, _)| m == "assets.choose").map(|(_, p)| p.clone()).collect();
    assert_eq!(chose, [json!({"node": 2, "picker": "reverb", "id": "m0001", "sha256": "h1"})]);
    assert_eq!(picker_tile(&ui).value.as_str(), "Model 0001", "the element names the item once the answer comes");
    // Home is not Back or Picked: a later visit to Params must not restore the old picker stop.
    step("confirm", 1);
    assert_eq!(ui.get_screen(), 13);
    ui.global::<crate::Bar>().invoke_home();
    assert_eq!(ui.get_screen(), 0);
    crate::shell::goto(crate::shell::Screen::Params);
    settle(&mut f, &saw);
    assert!(!picker_tile(&ui).cursor, "Home clears the pending picker return");
    let _ = std::fs::remove_dir_all(&folder);
}

/// Three closed pickers in one page, for the before/after picture: normal, changed and missing.
fn shot_layout() -> String {
    json!({
        "format": "oscairn.layout", "version": 1,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "main", "title": "Main", "elements": [
            {"element": "knob", "parameter": {"module": "Master", "field": "", "index": 0}},
            {"element": "list", "parameter": {"module": "Mode", "field": "", "index": 0}},
            {"element": "item-picker", "id": "normal", "type": "org.example.reverb-model", "label": "Model"},
            {"element": "item-picker", "id": "changed", "type": "org.example.reverb-model", "label": "Changed model"},
            {"element": "item-picker", "id": "missing", "type": "org.example.reverb-model", "label": "Missing model"}]}]
    })
    .to_string()
}

fn shot_page(s: &mut Screen) -> crate::params::Screen {
    s.ui.set_screen(7);
    app_theme(s);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "Reverb");
    p.set_layouts(vec![shot_layout()]);
    p.shown();
    methods(&mut p.out);
    p.reply(Request::List, Ok(json!({"parameters": [param(1, "Mix", "Master", 1., false), param(4, "Mode", "Mode", 3., true)]})));
    p.reply(Request::Values, Ok(json!({"values": [{"node": 2, "param": 4, "value": 1.0}]})));
    answer_chosen(&mut p, json!({"choices": [
        {"picker": "normal", "type": "org.example.reverb-model", "id": "hall", "sha256": "ab", "name": "Hall Plate", "builtIn": false, "state": "ok", "filterValue": 1},
        {"picker": "changed", "type": "org.example.reverb-model", "id": "hall2", "sha256": "cd", "name": "Hall Plate 2", "builtIn": false, "state": "changed", "filterValue": 1},
        {"picker": "missing", "type": "org.example.reverb-model", "id": "", "sha256": "", "name": "Oscairn", "builtIn": true, "state": "missing", "filterValue": 1}
    ]}));
    s.frame();
    p
}

/// The two pictures use these scenes both before and after the polish. The environment keeps ordinary tests quiet.
#[test]
fn picker_polish_screenshots() {
    let Ok(dir) = std::env::var("PICKER_SHOTS") else { return };
    let prefix = std::env::var("PICKER_SHOT_PREFIX").unwrap_or_else(|_| "before".into());
    fit_to_window();
    let mut s = Screen::sized(800, 480);
    let _p = shot_page(&mut s);
    s.frame();
    s.frame();
    png_of(&dir, &s.pixels, s.w, s.h, &format!("{prefix}-closed"));
    let mut p = Picker::new(stock(12));
    p.s.resize(800, 480);
    p.s.ui.set_screen(13);
    p.c.shown();
    p.answer();
    p.s.frame();
    p.s.frame();
    png_of(&dir, &p.s.pixels, p.s.w, p.s.h, &format!("{prefix}-picker"));
}

// A cursor step inside the view repaints the two rows it is about and nothing else (the line under the list used to be
// repainted with them, unchanged), and the view turns instead of following each step by a row, so a walk down the 1000 items
// repaints the whole list once a view. At the FANTOM-07's size and scale, whose frame is dear by the pixel (#775).
#[test]
fn a_cursor_step_repaints_two_rows() {
    fit_to_window();
    let mut p = Picker::new(stock(3000));
    app_theme(&p.s);
    p.s.set_scale(1.55);
    p.s.ui.set_screen(13);
    p.answer();
    for _ in 0..3 {
        p.s.frame();
        p.c.show();
    }
    let ui = p.ui().clone_strong();
    let state = ui.global::<PartState>();
    let per = state.get_rows_per_view() as usize;
    assert!(per > 8, "a view of rows: {per}");
    let row = (ui.global::<crate::Theme>().get_list_row() * 1.55).ceil() as usize * W;
    p.act(Action::Move { pane: None, by: 1 });
    p.s.frame();
    for by in [1, -1] {
        let (mut turns, steps) = (0, 4 * per);
        for step in 0..steps {
            let first = state.get_first();
            p.act(Action::Move { pane: None, by });
            p.s.frame().expect("the cursor moved");
            assert!(rows(&ui).iter().any(|r| r.cursor));
            if state.get_first() == first {
                assert!(p.s.painted <= 2 * row, "step {step} by {by}: {} pixels repainted, two rows are {}", p.s.painted, 2 * row);
            } else {
                turns += 1;
            }
        }
        assert!(turns <= steps / (per - 1) + 1, "by {by}: the whole list repainted {turns} times in {steps} steps, {per} rows a view");
    }
    // The Library's own list, after the picker, follows the cursor by a row as every list does.
    p.c.hidden();
    p.c.open();
    p.c.shown();
    p.ask();
    p.answer();
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: per as i32 });
    let first = state.get_first();
    p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(state.get_first(), first + 1);
}
