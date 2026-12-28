// SPDX-License-Identifier: AGPL-3.0-or-later
//! Play's controls panel (issue #513) on the shell through the fake engine: a cell for each control the Performance assigns,
//! named by what it plays or the person's label, with its live value; the view kept with the Performance; all of it reached
//! by the dial and the press alone, at the FANTOM's size and in a desktop window; and nothing asked or drawn at rest.

use super::*;
use crate::{ControlCell, MenuState, PlayState};
use std::collections::BTreeMap;
use std::time::Duration;

/// An engine with a Performance: its assignments and `play`, which play.set changes as the engine's does: with no graph.changed, as assignments.set, since nothing is compiled.
struct Stage {
    f: Fixture,
    graph: serde_json::Value,
    assignments: serde_json::Value,
    view: serde_json::Value,
    labels: serde_json::Value,
    pages: serde_json::Value,
    /// The organ's parameters in two modules, so its page has two pages: Lower (1 to 4) and Upper.
    modules: bool,
    refuse: bool,
    asked: Vec<(String, serde_json::Value)>,
    totals: BTreeMap<&'static str, i64>,
}

fn plays(control: &str, target: serde_json::Value) -> serde_json::Value {
    let mut a = json!({"control": control, "part": 0});
    a.as_object_mut().unwrap().extend(target.as_object().unwrap().clone());
    a
}

fn parameter(param: u32) -> serde_json::Value {
    json!({"kind": "parameter", "node": 1, "param": param})
}

/// A drawbar organ's: nine faders on its bars, the first with a second target, a knob, a pedal and a button.
fn organ() -> serde_json::Value {
    let mut all: Vec<_> = (1..=9).rev().map(|i| plays(&format!("fader:{i}"), parameter(i))).collect();
    all.push(plays("fader:1", parameter(5)));
    all.push(plays("pedal:1", json!({"kind": "partLevel", "id": 10})));
    all.push(plays("knob:2", json!({"kind": "control", "id": 20})));
    all.push(plays("button:3", json!({"kind": "scene", "id": 0})));
    json!(all)
}

const BARS: [&str; 9] = ["16'", "5 1/3'", "8'", "4'", "2 2/3'", "2'", "1 3/5'", "1 1/3'", "1'"];

impl Stage {
    fn new(name: &str, profile: Option<&str>, assignments: serde_json::Value) -> Stage {
        let mut graph = play_graph();
        graph["controls"] = json!([{"id": 20, "name": "Rotary", "part": 0, "value": 0.5}]);
        let mut f = Fixture::on(name, profile);
        f.engine.answer(); // session.hello
        f.pump();
        let totals = ["move:0", "move:1", "move:2", "move", "confirm", "cancel"].into_iter().map(|r| (r, 0)).collect();
        let mut s = Stage { f, graph, assignments, view: json!(null), labels: json!({}), pages: json!([]), modules: false, refuse: false, asked: vec![], totals };
        s.settle();
        s.f.navigation(json!(s.totals)); // a baseline
        s
    }

    /// Everything asked is answered as the engine answers, until nothing is asked for a moment.
    fn settle(&mut self) {
        while let Some(r) = self.f.engine.try_request(Duration::from_millis(30)) {
            let method = r["method"].as_str().unwrap_or_default().to_string();
            let p = &r["params"];
            let result = match method.as_str() {
                "graph.get" => self.graph.clone(),
                "performance.info" => json!({"id": "p1", "name": "Organ", "unsaved": false}),
                "library.query" => json!({"items": [], "total": 0}),
                "edit.history" => json!({"undo": "", "redo": ""}),
                "record.get" => json!({"recording": 0, "retro": {"seconds": 30}, "takes": []}),
                "parts.meters" => json!({"meters": []}),
                "assignments.get" => json!({"assignments": self.assignments}),
                "params.list" => json!({"parameters": BARS.iter().enumerate().map(|(i, n)| json!({"id": i + 1, "name": n, "module": if !self.modules { "" } else if i < 4 { "Lower" } else { "Upper" }, "minimum": 0.0, "maximum": 8.0, "defaultValue": 0.0, "stepped": false, "flags": 0})).collect::<Vec<_>>()}),
                "params.get" => json!({"values": p["values"].as_array().unwrap().iter().map(|v| json!({"node": v["node"], "param": v["param"], "value": 4.0})).collect::<Vec<_>>()}),
                "params.text" => json!({"text": format!("{} of 8", p["value"])}),
                "play.get" => json!({"view": self.view, "labels": self.labels, "pages": self.pages}),
                "play.set" if !self.refuse => {
                    if let Some(v) = p.get("view") {
                        self.view = v.clone();
                    }
                    if let Some(c) = p["control"].as_str() {
                        self.labels[c] = p["label"].clone();
                    }
                    if let Some(pages) = p.get("pages") {
                        self.pages = pages.clone();
                    }
                    json!({"accepted": true})
                }
                "play.set" => {
                    self.asked.push((method, p.clone()));
                    self.f.reply(&r, json!({"error": {"code": -32602, "message": "A label is up to 64 bytes."}}));
                    continue;
                }
                _ => json!({}),
            };
            self.asked.push((method, p.clone()));
            self.f.reply(&r, json!({"result": result}));
        }
        self.f.screen.frame();
        self.f.drain();
        self.f.screen.frame();
    }

    fn notify(&mut self, method: &str, params: serde_json::Value) {
        self.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": method, "params": params})));
        self.f.pump();
    }

    /// The panel's dial, press or exit, by the engine's navigation totals.
    fn go(&mut self, role: &'static str, by: i64) {
        *self.totals.get_mut(role).unwrap() += by;
        let totals = json!(self.totals);
        self.f.navigation(totals);
        self.settle();
    }

    /// Home's first tile opens Play.
    fn open(&mut self) {
        self.go("move:0", 1);
        self.go("confirm", 1);
        assert_eq!(self.f.screen.ui.get_screen(), 3, "Play");
        self.settle();
    }

    /// Play's view chosen by the dial.
    fn choose_view(&mut self, name: &str) {
        self.more(&["Play view", name]);
    }

    /// The bar's "More" and `rows` of its menus in turn, by the dial and the press.
    fn more(&mut self, rows: &[&str]) {
        let ui = self.f.screen.ui.clone_strong();
        for _ in 0..24 {
            if ui.global::<Bar>().get_more_cursor() {
                break;
            }
            self.go("move:2", 1);
        }
        assert!(ui.global::<Bar>().get_more_cursor(), "the bar's cursor reaches More on Play");
        for row in rows {
            self.go("confirm", 1);
            assert!(ui.global::<MenuState>().get_open(), "a menu with {row}");
            let on = |ui: &Shell| ui.global::<MenuState>().get_rows().iter().find(|r| r.cursor).map(|r| r.label.to_string());
            for _ in 0..16 {
                if on(&ui).as_deref() == Some(*row) {
                    break;
                }
                self.go("move:0", 1);
            }
            assert_eq!(on(&ui).as_deref(), Some(*row), "the dial reaches {row}");
        }
        self.go("confirm", 1);
        assert!(!ui.global::<MenuState>().get_open());
    }

    /// The dial to cell `i`, from wherever pane 1's cursor is.
    fn reach(&mut self, i: usize) {
        for _ in 0..40 {
            match self.at() {
                Some(at) if at == i => return,
                Some(at) if at > i => self.go("move:1", -1),
                _ => self.go("move:1", 1),
            }
        }
        panic!("the dial does not reach cell {i}");
    }

    /// The keyboard's Done.
    fn done(&mut self) {
        shell::act(Action::End(1));
        shell::act(Action::Confirm(None));
        self.settle();
    }

    fn last(&self, method: &str) -> serde_json::Value {
        self.asked.iter().rfind(|a| a.0 == method).unwrap().1.clone()
    }

    fn cells(&self) -> Vec<ControlCell> {
        self.f.screen.ui.global::<PlayState>().get_cells().iter().collect()
    }

    fn labels(&self) -> Vec<String> {
        self.cells().iter().map(|c| c.label.to_string()).collect()
    }

    fn at(&self) -> Option<usize> {
        self.cells().iter().position(|c| c.cursor)
    }

    fn panel(&self) -> i32 {
        self.f.screen.ui.global::<PlayState>().get_panel()
    }

    fn count(&self, method: &str) -> usize {
        self.asked.iter().filter(|a| a.0 == method).count()
    }

    fn topics(&self, method: &str) -> usize {
        self.asked.iter().filter(|a| a.0 == method && a.1["topics"] == json!(["params.changed"])).count()
    }
}

/// The FANTOM's window at its scale and a computer's.
fn sizes() -> [(&'static str, Option<&'static str>, usize, usize, f32); 2] {
    [("fantom", Some("fantom-07"), 1280, 720, 1.55), ("desktop", None, 1600, 1000, 1.)]
}

fn sized(s: &mut Stage, w: usize, h: usize, scale: f32) {
    s.f.screen.resize(w, h);
    s.f.screen.set_scale(scale);
    for _ in 0..3 {
        s.f.screen.frame();
        s.settle();
    }
}

// The organ opens with its strips and its bars side by side: a cell per control, never two, in the panel's order, named by
// the first thing it plays with the plugin's words for its value. Nothing overlaps, and the cells are inside the panel.
#[test]
fn a_performance_that_assigns_faders_shows_its_controls_beside_the_strips() {
    for (tag, profile, w, h, scale) in sizes() {
        let mut s = Stage::new(&format!("panel-{tag}"), profile, organ());
        s.open();
        sized(&mut s, w, h, scale);
        assert_eq!(s.panel(), 2, "{tag}: both, as it assigns faders");
        let cells = s.cells();
        assert_eq!(cells.len(), 12, "{tag}");
        let bars: Vec<_> = cells.iter().filter(|c| c.name.starts_with("Fader")).collect();
        assert_eq!(bars.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), BARS, "{tag}: in order, by the parameter's own name");
        assert_eq!((bars[0].name.as_str(), bars[0].value.as_str(), bars[0].norm), ("Fader 1", "4.0 of 8", 0.5), "{tag}");
        let named = |n: &str| cells.iter().find(|c| c.name == n).map(|c| (c.label.to_string(), c.value.to_string())).unwrap();
        assert_eq!(named("Knob 2"), ("Rotary".into(), "50%".into()));
        assert_eq!(named("Pedal 1"), ("Keys level".into(), "-6.0 dB".into()));
        assert_eq!(named("Button 3"), ("Scene".into(), "Chorus".into()), "the scene playing");
        let l = s.f.screen.ui.global::<PlayState>().get_layout();
        assert!(l.strips_width > 0. && l.panel_x >= l.strips_width && l.panel_width > 0.4 * l.width && l.panel_x + l.panel_width <= l.width, "{tag}: beside each other, half each");
        let columns = || s.f.screen.ui.global::<PlayState>().get_panel_columns();
        assert_eq!(columns(), if scale > 1. { 3 } else { 5 }, "{tag}: the cells across, which the arrows go by");
        assert!(s.f.screen.ui.global::<PlayState>().get_strips_per_view() >= 1, "{tag}: a strip and the master");
        assert!(l.panel_cell >= 44., "{tag}: a cell is a touch target");
        png(&s.f.screen, &format!("play-both-{tag}"));
        // The controls alone, and the strips alone again.
        s.choose_view("Controls");
        assert_eq!((s.panel(), s.view.clone()), (1, json!("controls")), "{tag}");
        assert_eq!(s.f.screen.ui.global::<PlayState>().get_panel_columns(), if scale > 1. { 6 } else { 11 }, "{tag}: twice the room");
        png(&s.f.screen, &format!("play-controls-{tag}"));
        s.choose_view("Mixer");
        assert_eq!((s.panel(), s.view.clone(), s.cells().len()), (0, json!("mixer"), 0), "{tag}");
        s.choose_view("Both");
        assert_eq!((s.panel(), s.view.clone()), (2, json!("both")), "{tag}");
    }
}

// Without faders the strips show, as before, and no parameter is followed; what the Performance says wins over that.
#[test]
fn without_faders_the_strips_show_unless_the_performance_says() {
    let mut s = Stage::new("panel-default", Some("fantom-07"), json!([plays("knob:1", parameter(1))]));
    s.open();
    assert_eq!((s.panel(), s.cells().len(), s.topics("subscribe")), (0, 0, 0));
    assert_eq!(s.count("params.list"), 0, "nor is any plugin's list read for a control no one sees");
    s.view = json!("controls");
    s.notify("graph.changed", json!({"revision": 3})); // an undo, or another client's edit
    s.settle();
    assert_eq!((s.panel(), s.labels()), (1, vec!["16'".to_string()]));
    // A Performance that assigns nothing says so in the panel's place.
    s.assignments = json!([]);
    s.notify("graph.changed", json!({"revision": 4}));
    s.settle();
    assert_eq!((s.panel(), s.cells().len()), (1, 0));
    png(&s.f.screen, "play-controls-none");
    // No reply of any shape stops the screen.
    for bad in [json!(7), json!([{"control": 3}, {"control": "", "kind": "scene"}, {"control": "fader:é", "kind": "control", "id": 9e99}])] {
        s.assignments = bad;
        s.labels = json!([1]);
        s.view = json!({"x": 1});
        s.notify("graph.changed", json!({"revision": 5}));
        s.settle();
        assert_eq!(s.f.screen.ui.get_screen(), 3);
    }
}

// The dial goes on from the master into the cells and back; the press on a cell asks its label with the keyboard, which
// the Performance keeps, and an empty one brings the automatic name back. A refusal is said and changes nothing.
#[test]
fn the_cells_are_reached_and_named_by_the_dial_and_the_press() {
    for (tag, profile, w, h, scale) in sizes() {
        let mut s = Stage::new(&format!("panel-walk-{tag}"), profile, organ());
        s.open();
        sized(&mut s, w, h, scale);
        let ui = s.f.screen.ui.clone_strong();
        for _ in 0..12 {
            if s.at().is_some() {
                break;
            }
            s.go("move:1", 1);
        }
        assert!(s.at() == Some(0) && !ui.global::<PlayState>().get_master().cursor, "{tag}: after the master the first cell");
        s.go("move:1", -1);
        assert!(s.at().is_none() && ui.global::<PlayState>().get_master().cursor, "{tag}: and back to it");
        s.go("move:1", 1);
        // Every cell in turn, the view following; held at the last.
        for i in 0..12 {
            assert_eq!(s.at(), Some(i), "{tag}");
            let play = ui.global::<PlayState>();
            let row = i as i32 / play.get_panel_columns() * 1000;
            let (top, view) = (play.get_panel_offset(), play.get_panel_view());
            assert!(row >= top && row + 1000 <= top + view, "{tag}: cell {i} in view ({row} in {top}+{view})");
            s.go("move:1", 1);
        }
        assert_eq!(s.at(), Some(11), "{tag}: held at the end");
        // The arrows go by rows, and over the top out of the panel.
        let columns = ui.global::<PlayState>().get_panel_columns() as usize;
        shell::act(Action::Arrow { dx: 0, dy: -1 });
        assert_eq!(s.at(), Some(11 - columns), "{tag}: up a row");
        shell::act(Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(s.at(), Some(11), "{tag}: down again");
        for _ in 0..12 {
            shell::act(Action::Arrow { dx: 0, dy: -1 });
        }
        assert_eq!(s.at(), None, "{tag}: out over the top");
        // To a bar and a press: its label.
        let bar = s.cells().iter().position(|c| c.name == "Fader 2").unwrap();
        s.reach(bar);
        s.go("confirm", 1);
        let keys = ui.global::<crate::KeyboardState>();
        let text = || format!("{}{}", keys.get_before(), keys.get_after());
        assert!(keys.get_open(), "{tag}: the keyboard");
        assert_eq!((keys.get_title().as_str(), text().as_str()), ("Label of Fader 2", ""), "{tag}");
        if keys.get_keys_shown() {
            shell::act(Action::Arrow { dx: 0, dy: 1 });
            shell::act(Action::Confirm(None));
        } else {
            assert!(shell::key("q"));
        }
        let typed = text();
        assert_eq!(typed.len(), 1, "{tag}: a letter typed");
        s.done();
        assert_eq!(s.last("play.set"), json!({"control": "fader:2", "label": typed}), "{tag}");
        assert_eq!((s.cells()[bar].label.to_string(), s.cells()[bar].name.as_str()), (typed.clone(), "Fader 2"), "{tag}");
        // Refused: said, and the label stays.
        s.refuse = true;
        s.reach(bar);
        s.go("confirm", 1);
        assert_eq!(text(), typed, "{tag}: the label it has");
        s.done();
        assert!(ui.global::<PlayState>().get_message().contains("64 bytes"), "{tag}: {}", ui.global::<PlayState>().get_message());
        assert_eq!(s.cells()[bar].label.to_string(), typed, "{tag}");
        // Cleared: what it plays names it again.
        s.refuse = false;
        s.reach(bar);
        s.go("confirm", 1);
        shell::act(Action::End(-1));
        shell::act(Action::Move { pane: None, by: 2 }); // Clear
        shell::act(Action::Confirm(None));
        s.done();
        assert_eq!((s.last("play.set"), s.labels()[bar].as_str()), (json!({"control": "fader:2", "label": ""}), BARS[1]), "{tag}");
        // Canceled: nothing is asked, and EXIT with no cursor leaves Play.
        let sets = s.count("play.set");
        s.reach(bar);
        s.go("confirm", 1);
        s.go("cancel", 1);
        assert!(!keys.get_open() && ui.get_screen() == 3 && s.count("play.set") == sets, "{tag}");
    }
}

// The controls alone: the knob row leads into the cells and they back to it; the strips' cursor and meters are gone.
#[test]
fn the_controls_alone_are_walked_from_the_knob_row_and_ask_no_meters() {
    let mut s = Stage::new("panel-alone", Some("fantom-07"), organ());
    s.view = json!("controls");
    s.open();
    sized(&mut s, 1280, 720, 1.55);
    let ui = s.f.screen.ui.clone_strong();
    assert_eq!(s.panel(), 1);
    s.go("move:1", 1);
    assert_eq!(s.at(), Some(0), "the pane starts on the cells");
    s.go("move:1", 1);
    s.go("move:1", -1);
    s.go("move:1", -1);
    assert!(s.at().is_none() && ui.global::<PlayState>().get_knobs().iter().any(|k| k.cursor), "up out of the first into the knob row");
    s.go("move", 1);
    assert_eq!(s.at(), Some(0), "and down again");
    // A touch: the cell's label; the scroll bar takes the cursor away.
    ui.global::<PlayState>().invoke_cell_tapped(1);
    assert!(ui.global::<crate::KeyboardState>().get_open());
    shell::act(Action::Cancel(None));
    s.go("move:1", 1);
    ui.global::<PlayState>().invoke_panel_scrolled(0);
    assert_eq!(s.at(), None);
    let asked = s.count("parts.meters");
    s.notify("status", json!({"cpuLoad": 0.3, "heldNotes": 2}));
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(110));
        s.settle();
    }
    assert_eq!(s.count("parts.meters"), asked, "no strips, no meters");
    // The strips again: their meters too.
    s.choose_view("Both");
    let asked = s.count("parts.meters");
    std::thread::sleep(Duration::from_millis(150));
    s.settle(); // the timer runs with its frame, and what it asks is read by the next
    s.settle();
    assert!(s.count("parts.meters") > asked, "asked again with the strips");
    // Learn is told what to play by touching the strips: they show while it is on.
    s.view = json!("controls");
    s.notify("graph.changed", json!({"revision": 9}));
    s.settle();
    assert_eq!(s.panel(), 1);
    // By touch, which tells the shell nothing else that would wake the meters.
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(110));
        s.settle();
    }
    let asked = s.count("parts.meters");
    ui.global::<Bar>().invoke_more_tapped();
    s.settle();
    let at = ui.global::<MenuState>().get_rows().iter().position(|r| r.label == "Learn").unwrap();
    ui.global::<MenuState>().invoke_tapped(at as i32);
    assert_eq!(s.panel(), 0);
    std::thread::sleep(Duration::from_millis(150));
    s.settle();
    s.settle();
    assert!(s.count("parts.meters") > asked, "the strips are back, and their meters");
    ui.global::<PlayState>().invoke_learn_done();
    assert_eq!(s.panel(), 1);
}

// A bar moved on the panel moves its cell and draws only there; the values are followed while the cells show and no longer;
// at rest nothing is asked or drawn.
#[test]
fn a_value_moves_its_cell_alone_and_rest_costs_nothing() {
    let mut s = Stage::new("panel-live", Some("fantom-07"), organ());
    s.view = json!("controls");
    s.open();
    assert_eq!((s.topics("subscribe"), s.topics("unsubscribe")), (1, 0));
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(120));
        s.settle();
    }
    let asked = s.asked.len();
    std::thread::sleep(Duration::from_millis(300));
    s.settle();
    assert_eq!((s.asked.len(), s.f.screen.frame()), (asked, None), "nothing at rest");
    let cell = |s: &Stage, name: &str| s.cells().into_iter().find(|c| c.name == name).unwrap();
    s.notify("params.changed", json!({"changes": [{"node": 1, "param": 3, "kind": "value", "value": 6.0}]}));
    s.settle();
    assert_eq!((cell(&s, "Fader 3").norm, cell(&s, "Fader 3").value.as_str()), (0.75, "6.0 of 8"));
    assert_eq!(cell(&s, "Fader 4").norm, 0.5);
    s.f.screen.frame();
    s.notify("params.changed", json!({"changes": [{"node": 1, "param": 3, "kind": "value", "value": 4.0}]}));
    let l = s.f.screen.ui.global::<PlayState>().get_layout();
    let (_, _, w, h) = s.f.screen.frame().expect("the cell is drawn");
    assert!(w as f32 <= l.panel_width / 2. && h as f32 <= l.panel_cell + 1., "the cell alone, and the line it shares: {w} x {h} of {}", l.panel_cell);
    s.settle();
    s.notify("controls.changed", json!({"controls": [{"control": 20, "value": 0.25}]}));
    assert_eq!(cell(&s, "Knob 2").value.as_str(), "25%");
    // A parameter no cell shows costs no frame.
    s.settle();
    s.notify("params.changed", json!({"changes": [{"node": 4, "param": 3, "kind": "value", "value": 1.0}]}));
    assert_eq!(s.f.screen.frame(), None);
    // The strips alone follow nothing; nor does Home; Play again follows once more.
    s.choose_view("Mixer");
    assert_eq!((s.topics("subscribe"), s.topics("unsubscribe")), (1, 1));
    s.choose_view("Both");
    s.go("cancel", 1);
    while s.f.screen.ui.get_screen() == 3 {
        s.go("cancel", 1);
    }
    assert_eq!((s.topics("subscribe"), s.topics("unsubscribe")), (2, 2), "left with Play");
}

// Play's own Cancel drops a cell's cursor first, then leaves.
#[test]
fn cancel_drops_the_cells_cursor_before_it_leaves() {
    use crate::play::{Outcome, Request};
    let s = Screen::new();
    let mut play = crate::play::Screen::new(&s.ui);
    play.reply(Request::Knobs(crate::row::Request::Assignments), Ok(json!({"assignments": organ()})));
    play.reply(Request::Shown, Ok(json!({"view": "controls", "labels": {}})));
    play.act(Action::Move { pane: Some(1), by: 1 });
    let cursor = || s.ui.global::<PlayState>().get_cells().iter().any(|c| c.cursor);
    assert!(cursor());
    assert_eq!((play.act(Action::Cancel(None)), cursor()), (Outcome::Stay, false));
    assert_eq!(play.act(Action::Cancel(None)), Outcome::Back);
}

// The real engine's words and notices: another client's assignment reaches the panel with its commit; a view and a label
// chosen here are kept by the engine, and undone by the bar's Undo. Skipped without an engine.
#[test]
fn the_panel_follows_the_real_engine() {
    let Some(engine) = RealEngine::start("play-controls", &[]) else {
        eprintln!("the_panel_follows_the_real_engine: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    let screen = Screen::new();
    let (tx, events) = mpsc::channel();
    shell::start(0, &screen.ui, engine.socket.clone(), &crate::profile::Profile::load(Some("fantom-07")).unwrap(), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    run_shell_until(&events, || !screen.ui.global::<Bar>().get_performance().is_empty());
    shell::goto(shell::Screen::Play);
    let play = screen.ui.clone_strong();
    let shown = || (play.global::<PlayState>().get_panel(), play.global::<PlayState>().get_cells().iter().map(|c| c.label.to_string()).collect::<Vec<_>>());
    let until = |what: &str, want: (i32, Vec<String>)| {
        run_shell_until(&events, || shown() == want);
        assert_eq!(shown(), want, "{what}; the engine's log:\n{}", engine.log());
    };
    until("nothing assigned", (0, vec![]));
    let part = engine.call("parts.add", json!({"name": "Keys"}))["part"].clone();
    engine.call("graph.commit", json!({}));
    engine.call("assignments.set", json!({"control": "fader:1", "kind": "partLevel", "id": part}));
    engine.call("graph.commit", json!({}));
    until("a fader assigned", (2, vec!["Keys level".into()]));
    // This panel's own choices: a view from the bar's menu, a label from the keyboard, and the bar's Undo of each.
    let ui = screen.ui.clone_strong();
    let more = |row: &str| {
        let menu = ui.global::<MenuState>();
        let at = menu.get_rows().iter().position(|r| r.label.starts_with(row)).unwrap_or_else(|| panic!("no {row} in the menu"));
        menu.invoke_tapped(at as i32);
    };
    let mut frames = screen;
    let mut open = || {
        ui.global::<Bar>().invoke_more_tapped();
        for _ in 0..3 {
            frames.frame();
        }
    };
    open();
    more("Play view");
    more("Controls");
    until("a view chosen", (1, vec!["Keys level".into()]));
    engine.call("edit.history", json!({})); // makes it a step now: on a busy machine the engine's next tick may come after the label
    ui.global::<PlayState>().invoke_cell_tapped(0);
    assert!(shell::key("q") || { shell::act(Action::Arrow { dx: 0, dy: 1 }); shell::act(Action::Confirm(None)); true });
    shell::act(Action::End(1));
    shell::act(Action::Confirm(None));
    let typed = || engine.call("play.get", json!({}))["labels"]["fader:1"].as_str().unwrap_or_default().to_string();
    run_shell_until(&events, || !typed().is_empty());
    until("a label given", (1, vec![typed()]));
    let undo = || ui.global::<Bar>().get_actions().iter().position(|a| a.label.starts_with("Undo")).unwrap() as i32;
    run_shell_until(&events, || ui.global::<Bar>().get_actions().iter().any(|a| a.label == "Undo Play view"));
    ui.global::<Bar>().invoke_action(undo());
    until("the label undone", (1, vec!["Keys level".into()]));
    ui.global::<Bar>().invoke_action(undo());
    until("the view undone", (2, vec!["Keys level".into()]));
}

// The plugin pages a Performance offers on Play (#513): listed in Play view after the three views, each opening its
// plugin's page in Part Edit at that page; the page's "On Play" takes it off the list and puts it back, by the dial and
// the press alone, on the list read afresh.
#[test]
fn play_view_offers_the_performances_plugin_pages_and_a_page_puts_itself_on() {
    let mut s = Stage::new("play-pages", None, json!([plays("fader:1", parameter(1))]));
    s.modules = true;
    s.pages = json!([{"node": 1, "page": "Upper"}, {"node": 99, "page": "Gone"}]);
    s.open();
    s.more(&["Play view", "Upper · Rhodes"]);
    let ui = s.f.screen.ui.clone_strong();
    let grid = ui.global::<crate::GridState>();
    let pages: Vec<String> = grid.get_pages().iter().map(|p| p.to_string()).collect();
    assert_eq!((pages, grid.get_page()), (vec!["Lower".to_string(), "Upper".to_string()], 1), "the page by its name, not the first");
    assert_eq!(s.f.screen.ui.get_screen(), shell::Screen::Params as i32, "Part Edit on Rhodes");
    let on_play = |ui: &Shell| ui.global::<Bar>().get_actions().iter().find(|a| a.label == "On Play").map(|a| a.on);
    assert_eq!(on_play(&ui), Some(true));
    let press = |s: &mut Stage| s.more(&["On Play"]);
    // Off: what the engine has now is what is changed, its page of no plugin here kept.
    s.pages = json!([{"node": 4, "page": "Main"}, {"node": 1, "page": "Upper"}, {"node": 99, "page": "Gone"}]);
    press(&mut s);
    assert_eq!(s.last("play.set"), json!({"pages": [{"node": 4, "page": "Main"}, {"node": 99, "page": "Gone"}]}));
    assert_eq!(on_play(&ui), Some(false));
    press(&mut s);
    assert_eq!(s.last("play.set"), json!({"pages": [{"node": 4, "page": "Main"}, {"node": 99, "page": "Gone"}, {"node": 1, "page": "Upper"}]}), "on again, at the end");
    assert_eq!(on_play(&ui), Some(true));
    png(&s.f.screen, "play-pages-on-play");
}
