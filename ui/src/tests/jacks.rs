// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layout elements of a semi-modular synth (#906): `patch-jack`, a compact jack that opens a list of what to plug in,
//! in groups, and `led`, a light a plugin's feed blinks. By touch and without it; a picture at the FANTOM's size in
//! target/screens as patch-jacks*.png.

use super::tab_placement::{open_with, DESKTOP, FANTOM};
use super::*;
use crate::nav::Action;
use crate::params::Request;
use crate::{GridState, GridTile};

const JACK: i32 = 15;
const SOURCES: [&str; 8] = ["Normalled", "LFO Wave Out", "LFO S&H Out", "Filter Env Out", "Amp Env Out", "Velocity Out", "Mod Wheel Out", "Noise Out"];
const NAMES: [&str; 8] = ["Audio 1 In", "Audio 2 In", "Cutoff 1 In", "Cutoff 2 In", "Spacing In", "Env Amt In", "VCA 1 In", "VCA 2 In"];

fn param(id: usize, name: &str, max: usize, value: usize, stepped: bool) -> serde_json::Value {
    json!({"id": id, "name": name, "module": "Filters", "minimum": 0, "maximum": max, "defaultValue": value, "stepped": stepped, "flags": 0, "widget": "auto", "priority": 0, "group": 0})
}

/// Four knobs, then eight jacks (ids 11 to 18): Cutoff 1 plugged into the LFO, Spacing into Velocity.
fn list() -> serde_json::Value {
    let mut all: Vec<_> = ["Cutoff 1", "Spacing", "Res 1", "Res 2"].iter().zip(1..).map(|(n, id)| param(id, n, 1, 0, false)).collect();
    all.extend(NAMES.iter().enumerate().map(|(k, n)| param(11 + k, &n.replace(" In", ""), SOURCES.len() - 1, [0, 0, 1, 0, 5, 0, 0, 0][k], true)));
    json!({ "parameters": all })
}

fn layout() -> String {
    let at = |x: usize, y: usize, w: usize, h: usize| json!({"x": x, "y": y, "w": w, "h": h});
    let mut elements = vec![
        json!({"element": "label", "text": "Dual Analog Filters", "place": at(0, 0, 5, 1)}),
        json!({"element": "led", "label": "LFO", "feed": "lfo", "place": at(5, 0, 3, 1)}),
        json!({"element": "led", "label": "Gate", "feed": "gate", "place": at(8, 0, 3, 1), "visible": {"parameter": {"id": 11}, "value": 0}}),
    ];
    elements.extend((0..4).map(|k| json!({"element": "knob", "parameter": {"id": k + 1}, "place": at(k * 4, 1, 4, 1)})));
    elements.push(json!({"element": "label", "text": "Patch Jacks", "place": at(0, 2, 8, 1)}));
    let groups = json!([{"label": "LFO", "first": 1}, {"label": "Envelopes", "first": 3}, {"label": "Performance", "first": 5}]);
    elements.extend(NAMES.iter().enumerate().map(|(k, n)| json!({"element": "patch-jack", "label": n, "parameter": {"id": 11 + k}, "groups": groups, "place": at(k % 4 * 4, 3 + k / 4, 4, 1)})));
    json!({"format": "oscairn.layout", "version": 1, "screen": {"mode": "full", "min": {"width": 300, "height": 150}, "grid": {"columns": 16, "rows": 8}},
        "pages": [{"id": "filters", "title": "Filters", "elements": elements}, {"id": "about", "title": "About", "elements": [{"element": "knob", "parameter": {"id": 1}}]}]})
    .to_string()
}

fn text(id: u32, v: f64) -> String {
    if id > 10 { SOURCES[v as usize].into() } else { format!("{v}") }
}

fn page(size: (usize, usize, f32)) -> (Screen, crate::params::Screen) {
    open_with(&list(), vec![layout()], size, true, &text)
}

fn jacks(ui: &Shell) -> Vec<GridTile> {
    ui.global::<GridState>().get_tiles().iter().filter(|t| t.kind == JACK).collect()
}

fn cursor(ui: &Shell) -> Option<String> {
    ui.global::<GridState>().get_tiles().iter().find(|t| t.cursor).map(|t| t.name.to_string())
}

/// The values set since the last time.
fn sets(p: &mut crate::params::Screen) -> Vec<(u64, f64)> {
    std::mem::take(&mut p.out).iter().filter(|o| o.1 == "params.set").map(|o| (o.2["values"][0]["param"].as_u64().unwrap(), o.2["values"][0]["value"].as_f64().unwrap())).collect()
}

/// The feeds asked for since the last time.
fn asked(p: &mut crate::params::Screen) -> Vec<serde_json::Value> {
    std::mem::take(&mut p.out).into_iter().filter(|o| o.1 == "widgets.data").map(|o| o.2["feeds"].clone()).collect()
}

fn levels(ui: &Shell) -> Vec<(String, f32)> {
    ui.global::<GridState>().get_leds().iter().map(|l| (l.text.to_string(), l.level)).collect()
}

// Four jacks across at 4 cells each, one compact row: the element's name, what the plugin says is plugged in, and the
// ring's color by the group of it (none unpatched). No screen knob plays a jack.
#[test]
fn jacks_sit_four_across_and_say_what_is_plugged_in() {
    for size in [FANTOM, DESKTOP] {
        let (s, p) = page(size);
        let all = jacks(&s.ui);
        assert_eq!(all.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), NAMES, "{size:?}");
        assert_eq!(all.iter().map(|t| t.value.as_str()).collect::<Vec<_>>()[..5], ["Normalled", "Normalled", "LFO Wave Out", "Normalled", "Velocity Out"]);
        assert_eq!(all.iter().map(|t| t.symbol).collect::<Vec<_>>(), [0, 0, 1, 0, 3, 0, 0, 0], "a cable's color is its source's group");
        let y = |k: usize| all[k].y;
        assert!((1..4).all(|k| y(k) == y(0) && all[k].x > all[k - 1].x) && y(4) > y(0), "{size:?}: four across");
        assert!(all.iter().all(|t| t.h >= crate::grid::LINE && t.h < crate::grid::TILE), "{size:?}: compact, a touch target high: {}", all[0].h);
        assert_eq!(p.knob_labels(6).iter().filter(|l| !l.is_empty()).count(), 4, "the knobs play the knobs");
    }
    let (s, _p) = page(FANTOM);
    png(&s, "patch-jacks");
}

// Without touch: the dial to a jack, a press opens its list on what is plugged in, the groups' names over their values; the
// dial steps over a name, a press plugs in, Cancel leaves the jack as it was.
#[test]
fn a_jack_is_plugged_by_the_dial() {
    let (mut s, mut p) = page(FANTOM);
    let ui = s.ui.clone_strong();
    let g = ui.global::<GridState>();
    p.act(Action::Move { pane: None, by: 1 }); // shows the cursor
    p.act(Action::Move { pane: None, by: 6 }); // past four knobs and two jacks
    assert_eq!(cursor(&ui).as_deref(), Some("Cutoff 1 In"));
    s.frame();
    png(&s, "patch-jacks-cursor");
    sets(&mut p);
    p.act(Action::Confirm(None));
    let rows = || g.get_list().iter().zip(g.get_list_heads().iter()).map(|(t, head)| if head { format!("[{t}]") } else { t.to_string() }).collect::<Vec<_>>();
    let on = || rows()[g.get_list_cursor() as usize].clone();
    assert!(g.get_list_open());
    assert_eq!(g.get_list_title(), "Cutoff 1 In");
    assert_eq!(rows(), ["Normalled", "[LFO]", "LFO Wave Out", "LFO S&H Out", "[Envelopes]", "Filter Env Out", "Amp Env Out", "[Performance]", "Velocity Out", "Mod Wheel Out", "Noise Out"]);
    assert_eq!(on(), "LFO Wave Out", "on what is plugged in");
    s.frame();
    png(&s, "patch-jacks-list");
    assert_eq!(g.get_list_offset(), 1000, "from its group's name on");
    let mut seen = vec![];
    for _ in 0..7 {
        p.act(Action::Move { pane: None, by: 1 });
        seen.push(on());
    }
    assert_eq!(seen, ["LFO S&H Out", "Filter Env Out", "Amp Env Out", "Velocity Out", "Mod Wheel Out", "Noise Out", "Noise Out"], "never on a group's name");
    // Back up in the short view, a group's first value shows its name too.
    for _ in 0..4 {
        p.act(Action::Arrow { dx: 0, dy: -1 });
    }
    assert_eq!(on(), "Filter Env Out");
    assert!(g.get_list_offset() <= 4000, "[Envelopes] is in view: {}", g.get_list_offset());
    p.act(Action::Confirm(None));
    assert_eq!(sets(&mut p), [(13, 3.)]);
    assert!(!g.get_list_open());
    p.act(Action::Confirm(None));
    p.act(Action::Move { pane: None, by: -20 });
    p.act(Action::Cancel(None));
    assert_eq!(sets(&mut p), [], "canceled");
    p.act(Action::Confirm(None));
    p.act(Action::Move { pane: None, by: -20 });
    p.act(Action::Confirm(None));
    assert_eq!(sets(&mut p), [(13, 0.)], "unplugged: normalled again");
    assert_eq!(jacks(&ui)[2].symbol, 0);
}

// By touch: a tap on a jack opens its list, a tap on a group's name does nothing, one on a value plugs it in.
#[test]
fn a_jack_is_plugged_by_touch() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let (s, mut p) = page(DESKTOP);
    let ui = s.ui.clone_strong();
    let g = ui.global::<GridState>();
    let tapped: std::rc::Rc<std::cell::RefCell<Vec<(i32, i32)>>> = Default::default();
    let l = tapped.clone();
    g.on_tap(move |k, stop| l.borrow_mut().push((k, stop)));
    let t = jacks(&ui)[0].clone();
    // The tiles' area is as wide as the grid less its margins and starts one in.
    let margin = ui.global::<crate::Theme>().get_margin();
    let position = slint::LogicalPosition::new(ui.get_grid_x() + margin + t.x + t.w / 2., ui.get_content_top() + margin + t.y + t.h / 2.);
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    assert_eq!(*tapped.borrow(), [(4, -1)], "the first jack, after the four knobs");
    sets(&mut p);
    p.tap(4, -1);
    assert!(g.get_list_open());
    p.choose(1);
    assert!(g.get_list_open() && sets(&mut p).is_empty(), "a group's name is no value");
    p.list_scroll_to(4000);
    let at = g.get_list_offset() / 1000;
    let on = g.get_list_cursor();
    assert!(on >= at && on <= at + 1 && !g.get_list_heads().row_data(on as usize).unwrap(), "a drag drops the cursor to the first value in view: row {on}, view from {at}");
    p.choose(5);
    assert_eq!(sets(&mut p), [(11, 3.)], "the row of Filter Env Out");
    assert!(!g.get_list_open());
}

// An LED follows its feed while its page is shown: asked for as a widget's feeds are, always soon (a blink is short), its
// first number the light. One hidden by its rule is not asked for, nor any on another page.
#[test]
fn an_led_blinks_with_its_feed() {
    let (mut s, mut p) = page(FANTOM);
    let ui = s.ui.clone_strong();
    let answer = |p: &mut crate::params::Screen, revision: u32, lfo: f64| {
        p.reply(Request::Data(2), Ok(json!({"feeds": [{"name": "lfo", "revision": revision, "values": [lfo, 0.5]}, {"name": "gate", "revision": revision, "values": []}]})));
    };
    p.out.clear();
    p.ask_data();
    assert_eq!(asked(&mut p), [json!([{"name": "lfo"}, {"name": "gate"}])]);
    assert_eq!(levels(&ui), [("LFO".to_string(), 0.), ("Gate".to_string(), 0.)], "dark until the plugin answers");
    s.frame();
    let dark = s.pixels.clone();
    answer(&mut p, 1, 1.);
    assert_eq!(levels(&ui)[0].1, 1.);
    s.frame();
    assert_ne!(dark, s.pixels, "lit");
    png(&s, "patch-jacks-led");
    answer(&mut p, 2, 0.);
    s.frame();
    assert_eq!(levels(&ui)[0].1, 0.);
    assert!(dark == s.pixels, "and dark again, nothing else drawn otherwise");
    for (v, want) in [(7., 1.), (-3., 0.), (0.51, 0.5)] {
        answer(&mut p, 3, v);
        assert_eq!(levels(&ui)[0].1, want, "{v}");
    }
    for _ in 0..5 {
        p.reply(Request::Data(2), Ok(json!({"feeds": []})));
    }
    assert_eq!(p.data_wait().as_millis(), 34, "still asked soon at rest");
    assert_eq!(levels(&ui)[0].1, 0.5, "and a feed left out keeps its light");
    // Audio 1 plugged in: the gate's rule hides its LED.
    p.changed(&json!({"changes": [{"node": 2, "param": 11, "kind": "value", "value": 1.0}]}));
    p.settle();
    assert_eq!(levels(&ui).len(), 1);
    p.out.clear();
    p.ask_data();
    assert_eq!(asked(&mut p), [json!([{"name": "lfo", "revision": 3}])]);
    p.act(Action::Page(1));
    p.out.clear();
    p.ask_data();
    assert!(levels(&ui).is_empty() && asked(&mut p).is_empty(), "another page");
}

#[test]
fn dead_patch_jack_uses_dead_symbol_and_distinct_visual() {
    let params = json!({"parameters": [param(11, "Cutoff 1", 3, 0, true)]});
    let doc = json!({
        "format": "oscairn.layout",
        "version": 1,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}, "grid": {"columns": 16, "rows": 8}},
        "pages": [{"id": "p", "title": "Patch", "elements": [
            {"element": "patch-jack", "label": "Cutoff 1 In", "parameter": {"id": 11}, "dead": 1,
             "groups": [{"label": "LFO", "first": 2}], "place": {"x": 0, "y": 0, "w": 4, "h": 1}}
        ]}]
    }).to_string();
    let label = |_id: u32, v: f64| match v as usize { 0 => "Normalled", 1 => "Dead Patch", 2 => "LFO Wave Out", _ => "Other" }.to_string();
    let (mut s, mut p) = open_with(&params, vec![doc], FANTOM, true, &label);
    assert_eq!(jacks(&s.ui)[0].symbol, 0, "unpatched");
    s.frame();
    let unpatched = s.pixels.clone();
    p.changed(&json!({"changes": [{"node": 2, "param": 11, "kind": "value", "value": 1.0}]}));
    p.settle();
    assert_eq!(jacks(&s.ui)[0].symbol, -1, "dead patch");
    s.frame();
    let dead = s.pixels.clone();
    assert_ne!(unpatched, dead, "dead patch draws a filled muted dot distinct from unpatched");
    p.changed(&json!({"changes": [{"node": 2, "param": 11, "kind": "value", "value": 2.0}]}));
    p.settle();
    assert_eq!(jacks(&s.ui)[0].symbol, 1, "live cable");
    s.frame();
    assert_ne!(dead, s.pixels, "live cable color differs from dead patch");
}
