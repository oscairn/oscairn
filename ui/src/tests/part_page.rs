// SPDX-License-Identifier: AGPL-3.0-or-later
//! The PART page (#531) on the shell through the fake engine: the part's settings drawn from the host's layout file
//! (ui/layouts/part.json) by the plugin pages' renderer, tabs along the bottom of the pane (Main, Input, Output,
//! Voices, Key), each control sending the request the Part settings list sends.

use super::*;

use crate::{EditState, GridState};

/// Answers as the engine would, and the methods and params asked in `saw`.
fn serve(f: &mut Fixture, graph: &serde_json::Value, saw: &mut Vec<(String, serde_json::Value)>) {
    let start = saw.len();
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
        assert!(saw.len() - start < 300, "the shell asks without end: {:?}", &saw[saw.len() - 5..]);
        let method = r["method"].as_str().unwrap_or_default().to_string();
        saw.push((method.clone(), r["params"].clone()));
        let result = match method.as_str() {
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "graph.get" => graph.clone(),
            "edit.history" => json!({"undo": "", "redo": ""}),
            "params.list" => super::pages::param_list(),
            "params.get" => json!({"values": []}),
            "params.text" => json!({"text": "t"}),
            "window.info" => json!({"available": false}),
            "session.status" => json!({"midiInputs": [{"source": 1, "name": "FANTOM", "kind": "usb", "port": 0}], "midiOutputs": [], "failures": []}),
            "harmony.get" => json!({"key": {"root": 0, "scale": [0, 2, 4, 5, 7, 9, 11], "name": "Major"}, "parts": [], "scales": ["Major", "Minor"]}),
            "parts.meters" | "wires.meters" => json!({"meters": []}),
            "library.query" => json!({"items": [], "total": 0}),
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
}

/// The tiles shown: (name, value, the cursor is on it).
fn tiles(ui: &Shell) -> Vec<(String, String, bool)> {
    ui.global::<GridState>().get_tiles().iter().map(|t| (t.name.to_string(), t.value.to_string(), t.cursor)).collect()
}

fn pages(ui: &Shell) -> (Vec<String>, i32) {
    let g = ui.global::<GridState>();
    (g.get_pages().iter().map(|p| p.to_string()).collect(), g.get_page())
}

fn open(name: &str) -> (Fixture, serde_json::Value, Vec<(String, serde_json::Value)>) {
    let graph = wired();
    let mut f = super::bar::play_on_the_shell(name, json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    f.screen.ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    f.screen.frame();
    (f, graph, saw)
}

// Pictures: each tab at the keyboard's 1280x720 at 1.55 and a desktop window, in the keyboard's theme (oscairn-block, the
// mockups'), in target/screens as part-page-*.png.
#[test]
fn part_page_pictures() {
    let (mut f, graph, mut saw) = open("part-page-pics");
    let ui = f.screen.ui.clone_strong();
    crate::theme::apply(&ui, &crate::theme::chosen(&crate::theme::Places::default(), "oscairn-block", ""));
    for (window, (w, h, scale)) in [("fantom", (1280, 720, 1.55f32)), ("desktop", (1600, 1000, 1.))] {
        f.screen.resize(w, h);
        f.screen.set_scale(scale);
        for (k, tab) in ["main", "input", "output", "voices", "key"].iter().enumerate() {
            ui.global::<GridState>().invoke_show_page(k as i32);
            serve(&mut f, &graph, &mut saw);
            f.screen.frame();
            f.screen.frame();
            png(&f.screen, &format!("part-page-{window}-{tab}"));
        }
        ui.global::<GridState>().invoke_show_page(0);
    }
    assert_eq!(pages(&ui).0, ["Main", "Input", "Output", "Voices", "Key"]);
}

/// The PART page by the dial alone: the cursor moved on until it is on the tile `tile`, pressed, and for a list the choice
/// `choice` reached and pressed. `step` sends a move ("move") or a press ("confirm") as the test sends them.
pub fn choose(ui: &Shell, tile: &str, choice: &str, step: &mut dyn FnMut(&str, i64)) {
    let on = |ui: &Shell| ui.global::<GridState>().get_tiles().iter().find(|t| t.cursor).map(|t| t.name.to_string());
    for _ in 0..60 {
        if on(ui).as_deref() == Some(tile) {
            break;
        }
        step("move", 1);
    }
    assert_eq!(on(ui).as_deref(), Some(tile), "the dial reaches {tile} on the PART page");
    step("confirm", 1);
    if choice.is_empty() {
        return;
    }
    let at = |ui: &Shell| {
        let g = ui.global::<GridState>();
        g.get_list_open() && g.get_list().row_data(g.get_list_cursor().max(0) as usize).is_some_and(|c| c == choice)
    };
    for _ in 0..40 {
        if at(ui) {
            break;
        }
        step("move", 1);
    }
    assert!(at(ui), "the dial reaches {choice} in {tile}'s list");
    step("confirm", 1);
}

/// `choose`'s step by the shell's actions: the dial, and a press.
pub fn by_actions(key: &str, by: i64) {
    shell::act(if key == "move" { Action::Move { pane: None, by: by as i32 } } else { Action::Confirm(None) });
}

/// The tile named `name` on the page shown.
fn tile(ui: &Shell, name: &str) -> (usize, crate::GridTile) {
    ui.global::<GridState>().get_tiles().iter().enumerate().find(|(_, t)| t.name == name).unwrap_or_else(|| panic!("no tile {name}: {:?}", tiles(ui)))
}

/// The requests asked since `from`, by method.
fn asked(saw: &[(String, serde_json::Value)], from: usize, method: &str) -> Vec<serde_json::Value> {
    saw[from..].iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
}

// The PART page without touch: from Home by panel moves only (the device's dial, its press and EXIT), a part's page,
// where the dial stops on every tile of every tab the page declares, a press on each does what its kind does (a value
// is changed until the next press, a range's low end then its high, a switch or a toggle button flips and is flipped
// back with its request, a list opens and a press keeps its value), the tabs along the bottom come after the tiles, and
// Remove part pressed twice removes the part.
#[test]
fn part_page_by_the_dial_and_buttons() {
    let graph = wired();
    let mut f = Fixture::on("part-page-dial", Some("fantom-07"));
    f.engine.answer(); // session.hello
    f.pump();
    let ui = f.screen.ui.clone_strong();
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let mut total = std::collections::BTreeMap::<String, i64>::new();
    let mut nav = |f: &mut Fixture, saw: &mut Vec<(String, serde_json::Value)>, key: &str, by: i64| {
        *total.entry(key.into()).or_default() += by;
        f.navigation(json!(total.clone()));
        serve(f, &graph, saw);
    };
    nav(&mut f, &mut saw, "move", 0); // the first read is only a baseline
    nav(&mut f, &mut saw, "move", 1); // the Performance tile
    nav(&mut f, &mut saw, "confirm", 1);
    assert_eq!(ui.get_screen(), 3, "Home's Performance tile opens Play");
    nav(&mut f, &mut saw, "move:1", 1);
    nav(&mut f, &mut saw, "confirm:1", 1);
    assert_eq!((ui.get_screen(), title(&ui)), (7, "Part 1 · Keys".to_string()), "a press on a part opens its PART page");
    assert_eq!(pages(&ui), (vec!["Main".to_string(), "Input".into(), "Output".into(), "Voices".into(), "Key".into()], 0));
    let cursor = |ui: &Shell| ui.global::<GridState>().get_tiles().iter().position(|t| t.cursor);
    let mut visited: Vec<String> = Vec::new();
    for page in 0..5 {
        let declared = ui.global::<GridState>().get_tiles().row_count();
        assert!(declared > 0, "page {page} declares no tiles");
        if page == 0 {
            nav(&mut f, &mut saw, "move", 1); // the first move shows the cursor on the first tile
        } else {
            // From its tab, back past the first tab onto the last tile, then back to the first.
            for _ in 0..page + declared {
                nav(&mut f, &mut saw, "move", -1);
            }
        }
        assert_eq!(cursor(&ui), Some(0), "page {page}: the dial at the first tile");
        let mut here = 0;
        while let Some(at) = cursor(&ui) {
            let t = ui.global::<GridState>().get_tiles().row_data(at).unwrap();
            let name = t.name.to_string();
            let from = saw.len();
            match t.kind {
                // A switch, or a toggle button, flips, with its request, and flips back.
                3 | 10 if t.kind != 10 || ["Power", "Mute", "Solo"].contains(&name.as_str()) => {
                    let was = t.on;
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert_ne!(tile(&ui, &name).1.on, was, "{name}: a press flips it");
                    let method = match name.as_str() {
                        "Power" => "graph.enable",
                        "Mute" => "parts.level",
                        "Solo" => "parts.solo",
                        "Key input" => "wires.enable",
                        _ => "parts.input", // a receive
                    };
                    assert_eq!(asked(&saw, from, method).len(), 1, "{name}: {method} sent");
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert_eq!(tile(&ui, &name).1.on, was, "{name}: and back");
                }
                // A learn button lights with its end chosen; the next press sets the key it has.
                10 if name.starts_with("Learn ") => {
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert!(tile(&ui, &name).1.on && ui.global::<GridState>().get_tiles().iter().any(|t| t.kind == 13 && t.chosen >= 0), "{name}: a press arms it");
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert!(!tile(&ui, &name).1.on, "{name}: the next press ends it");
                }
                // An action's button (Rename, Load sound, Remove part...) leaves the page or asks again: the touch
                // test and `every_request_the_part_page_sends` press them.
                10 => {}
                // A read-only value (the sound's name), or the keyboard with no end being learned: a press does nothing.
                6 | 13 => {
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert!(saw[from..].iter().all(|(m, _)| !m.starts_with("parts.")), "{name}: nothing sent");
                }
                // A list opens on its value; a press keeps it, asking nothing.
                4 => {
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert!(ui.global::<GridState>().get_list_open(), "{name}: a press opens its list");
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert!(!ui.global::<GridState>().get_list_open(), "{name}: a press closes it");
                    assert!(saw[from..].iter().all(|(m, _)| !m.starts_with("parts.") && m != "harmony.set"), "{name}: its own value kept, nothing sent: {:?}", &saw[from..]);
                }
                // A value: changed until the next press (a range's low end, then its high).
                kind => {
                    assert!([0, 5, 9].contains(&kind), "{name}: a kind the walk knows ({kind})");
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert!(tile(&ui, &name).1.editing, "{name}: a press starts the change");
                    if kind == 5 {
                        nav(&mut f, &mut saw, "confirm", 1);
                        assert_eq!(tile(&ui, &name).1.part, 1, "{name}: the second press, the high end");
                    }
                    nav(&mut f, &mut saw, "confirm", 1);
                    assert!(!tile(&ui, &name).1.editing, "{name}: the last press ends it");
                }
            }
            visited.push(format!("{page}:{name}"));
            here += 1;
            nav(&mut f, &mut saw, "move", 1);
            if cursor(&ui) == Some(at) {
                break;
            }
        }
        assert_eq!(here, declared, "page {page}: the dial visited every tile it declares: {visited:?}");
        // Past the last tile: the tabs along the bottom, on the page shown; the next one opened by a press.
        let strip = ui.global::<GridState>().get_page_cursor();
        assert_eq!(strip, page as i32, "page {page}: after the last tile the cursor is on its tab");
        if page < 4 {
            nav(&mut f, &mut saw, "move", 1);
            nav(&mut f, &mut saw, "confirm", 1);
            assert_eq!(pages(&ui).1, page as i32 + 1, "a press on the next tab opens it");
        }
    }
    eprintln!("visited {visited:?}");
    // Remove part, pressed twice.
    let from = saw.len();
    for _ in 0..4 {
        nav(&mut f, &mut saw, "move", -1);
    }
    nav(&mut f, &mut saw, "confirm", 1);
    assert_eq!(pages(&ui).1, 0, "back on Main");
    let declared = ui.global::<GridState>().get_tiles().row_count();
    let step = &mut |key: &str, by: i64| nav(&mut f, &mut saw, key, by);
    for _ in 0..declared {
        step("move", -1); // from Main's tab onto its last tile, then back to its first
    }
    choose(&ui, "Remove part", "", step);
    assert_eq!(tile(&ui, "Remove part").1.value.as_str(), "Remove part? Press again");
    assert!(tile(&ui, "Remove part").1.on, "lit while it waits");
    choose(&ui, "Remove part", "", step);
    assert_eq!(asked(&saw, from, "parts.remove"), [json!({"part": 10})]);
    assert_eq!(ui.get_screen(), 3, "the part removed, the shell back on Play");
}

// The PART page by touch and from the engine: taps and drags send the Part settings list's requests (pan, mute, solo,
// a pedal's receive, a transpose and an octave, the keys, a send, the output, the key), a refusal is said on the page,
// the engine's graph.changed and controls.changed show, Rename goes by the on-screen keyboard, and Back goes to Play.
#[test]
fn part_page_by_touch_and_from_the_engine() {
    let (mut f, graph, mut saw) = open("part-page-touch");
    let ui = f.screen.ui.clone_strong();
    let g = ui.global::<GridState>();
    assert_eq!((ui.get_screen(), title(&ui)), (7, "Part 1 · Keys".to_string()));
    assert_eq!(tile(&ui, "Range").1.value.as_str(), "C2–C7");
    assert_eq!(tile(&ui, "Level").1.value.as_str(), "−6.0 dB");
    assert!(tile(&ui, "Sound").1.default, "the sound edited since it was loaded is marked");
    assert!(!tile(&ui, "Level").1.default, "nothing else has a reference to differ from");
    assert_eq!((tile(&ui, "Transpose").1.value.as_str(), tile(&ui, "Octave").1.value.as_str()), ("0", "−1"), "−12 is an octave down");
    // A tap on a switch flips it.
    let from = saw.len();
    g.invoke_tap(tile(&ui, "Mute").0 as i32, 0);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.level"), [json!({"part": 10, "level": 0.5, "mute": true})]);
    // A refusal is said on the page.
    let from = saw.len();
    g.invoke_tap(tile(&ui, "Solo").0 as i32, 0);
    let r = loop {
        let r = f.engine.request();
        if r["method"] == "parts.solo" {
            break r;
        }
        f.reply(&r, json!({"result": {}}));
    };
    f.reply(&r, json!({"error": {"code": -32602, "message": "no such part"}}));
    serve(&mut f, &graph, &mut saw);
    assert_eq!(g.get_message().as_str(), "The engine refused: no such part");
    let _ = from;
    // The steppers' plus: a semitone up (−11), then an octave up (+1: 0 and +1 make +1).
    let from = saw.len();
    g.invoke_tap(tile(&ui, "Transpose").0 as i32, 1);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.input").last().unwrap()["input"]["zones"][0]["transpose"], json!(-11));
    g.invoke_tap(tile(&ui, "Octave").0 as i32, 1);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.input").last().unwrap()["input"]["zones"][0]["transpose"], json!(1));
    assert_eq!((tile(&ui, "Transpose").1.value.as_str(), tile(&ui, "Octave").1.value.as_str()), ("+1", "0"));
    // The range's low end dragged to the far left: the lowest key, C-1; the high end kept.
    let from = saw.len();
    let range = tile(&ui, "Range").0 as i32;
    g.invoke_grab(range, 0);
    g.invoke_drag(range, 0, 0.);
    g.invoke_release(range);
    f.screen.frame();
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.input").last().expect("the range dragged")["input"]["zones"][0]["keys"], json!([0, 96]));
    assert_eq!(tile(&ui, "Range").1.value.as_str(), "C-1–C7");
    // Input: the sostenuto pedal to None, from its list by touch.
    g.invoke_show_page(1);
    let from = saw.len();
    g.invoke_tap(tile(&ui, "Sostenuto").0 as i32, 0);
    assert!(g.get_list_open());
    g.invoke_choose(1);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.input").last().unwrap()["input"]["receive"], json!({"sustain": "none", "sostenuto": "none"}));
    // Plays from: a device ticked in its list (the Any device row first, then the kinds, then FANTOM).
    let from = saw.len();
    g.invoke_tap(tile(&ui, "Plays from").0 as i32, 0);
    let list: Vec<String> = g.get_list().iter().map(|s| s.to_string()).collect();
    assert_eq!(list[..2], ["Any device".to_string(), "✓ Any device".into()], "{list:?}");
    let fantom = list.iter().position(|l| l == "FANTOM").expect("the connected input is offered");
    g.invoke_choose(fantom as i32);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.input").last().unwrap()["input"]["devices"], json!([{"kind": "usbNamed", "port": 0, "pattern": "FANTOM", "match": "equals"}]));
    assert_eq!(tile(&ui, "Plays from").1.value.as_str(), "FANTOM");
    // Output: the send to Reverb dragged to silence removes it; Plays to the Reverb bus.
    g.invoke_show_page(2);
    let from = saw.len();
    let send = tile(&ui, "Send to Reverb").0 as i32;
    g.invoke_grab(send, 0);
    g.invoke_drag(send, 0, 0.);
    g.invoke_release(send);
    f.screen.frame();
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.send").last().unwrap(), &json!({"part": 10, "bus": 12}));
    g.invoke_tap(tile(&ui, "Plays to").0 as i32, 0);
    g.invoke_choose(1);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.output"), [json!({"part": 10, "bus": 12})]);
    // Voices: notes at once from the list; Key: a root of its own, and then its scale shows.
    g.invoke_show_page(3);
    let from = saw.len();
    g.invoke_tap(tile(&ui, "Notes at once").0 as i32, 0);
    g.invoke_choose(4); // any, 1, 2, 3, 4
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "parts.input").last().unwrap()["input"]["maxNotes"], json!(4));
    g.invoke_show_page(4);
    assert!(tiles(&ui).iter().all(|t| t.0 != "Scale"), "no scale while the key is the Performance's");
    let from = saw.len();
    g.invoke_tap(tile(&ui, "Key").0 as i32, 0);
    g.invoke_choose(3); // the Performance's, C, C♯, D
    serve(&mut f, &graph, &mut saw);
    assert_eq!(asked(&saw, from, "harmony.set"), [json!({"part": 10, "key": {"root": 2, "scale": "Major"}})]);
    assert_eq!(tile(&ui, "Scale").1.value.as_str(), "Major", "a key of its own shows its scale");
    // The engine's graph.changed and controls.changed show.
    let mut changed = graph.clone();
    changed["parts"][0]["name"] = json!("Stage");
    changed["parts"][0]["input"]["maxNotes"] = json!(8);
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {"revision": 5}})));
    f.pump();
    serve(&mut f, &changed, &mut saw);
    g.invoke_show_page(3);
    assert_eq!(tile(&ui, "Notes at once").1.value.as_str(), "8");
    g.invoke_show_page(0);
    assert_eq!(tile(&ui, "Name").1.value.as_str(), "Part 1 · Stage");
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controls.changed", "params": {"parts": [{"part": 10, "level": 0.25, "mute": false}], "master": {"level": 1.0, "pan": 0.0}}})));
    f.pump();
    assert_eq!(tile(&ui, "Level").1.value.as_str(), "−12.0 dB");
    // Rename: a tap on the name opens the keyboard; Done sends parts.name and the commit.
    let from = saw.len();
    shell::set_text_on_screen(true);
    g.invoke_tap(tile(&ui, "Name").0 as i32, -1);
    let keys = ui.global::<crate::KeyboardState>();
    assert!(keys.get_open());
    assert_eq!(keys.get_before().as_str(), "Stage", "the caret after the name");
    keys.invoke_pressed(14); // p
    shell::act(Action::End(1));
    shell::act(Action::Confirm(None)); // Done
    serve(&mut f, &changed, &mut saw);
    assert_eq!(asked(&saw, from, "parts.name"), [json!({"part": 10, "name": "Stagep"})]);
    assert!(!asked(&saw, from, "graph.commit").is_empty());
    // Load sound opens the chooser, whose Back is the PART page.
    g.invoke_tap(tile(&ui, "Load sound…").0 as i32, -1);
    serve(&mut f, &changed, &mut saw);
    assert_eq!(ui.get_screen(), 6, "Load sound: the sound chooser");
    ui.global::<crate::Bar>().invoke_back_tapped();
    serve(&mut f, &changed, &mut saw);
    assert_eq!(ui.get_screen(), 7);
    // Back (touch): the column, then Play.
    ui.global::<crate::Bar>().invoke_back_tapped();
    assert!(ui.global::<EditState>().get_column_focus());
    ui.global::<crate::Bar>().invoke_back_tapped();
    assert_eq!(ui.get_screen(), 3);
}

// A performance instrument: with the PART page open and nothing happening, it asks nothing and draws nothing; a status
// that says what the last said costs neither.
#[test]
fn part_page_at_rest_costs_no_request_and_no_frame() {
    let (mut f, graph, mut saw) = open("part-page-idle");
    assert_eq!(f.screen.ui.get_screen(), 7);
    let status = json!({"cpuLoad": 0.42, "audioDevice": "null", "sampleRate": 48000});
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": status})));
    f.pump();
    // The chain tiles' level bars ask the meters (#531): silent answers let the asking sleep after the shell's two
    // seconds of quiet, as on the Parts list and the Mixer.
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        slint::platform::update_timers_and_animations();
        serve(&mut f, &graph, &mut saw);
    }
    f.screen.frame();
    f.screen.frame();
    assert_eq!(f.screen.frame(), None, "nothing is drawn at rest");
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": status})));
    f.pump();
    assert!(f.engine.try_request(std::time::Duration::from_millis(700)).is_none(), "an unchanged status asked for something");
    std::thread::sleep(std::time::Duration::from_millis(1200));
    slint::platform::update_timers_and_animations();
    assert!(f.engine.try_request(std::time::Duration::from_millis(500)).is_none(), "nothing is asked at rest");
    assert_eq!(f.screen.frame(), None, "nothing is drawn at rest");
}

// The host's layout file reads against the PART page's parameters, as a plugin's is read against its own: every element
// resolves (a part with notes in, a bus to send to, a key of its own, and a bus part that takes none), and it has the
// five tabs. A file that did not read would leave the page to the generated editor's list.
#[test]
fn the_part_layout_file_reads_against_the_page_parameters() {
    let mut graph = super::part::part_graph();
    graph["parts"][0]["key"] = json!({"root": 2, "scale": [], "name": "Minor"});
    for id in [10, 12] {
        let part = super::part::part_screen(&graph, id);
        let (list, values, _, _) = part.page();
        let params = crate::params::editor_parameters(crate::grid::parse(&list));
        assert_eq!(params.len(), values.len(), "part {id}: every parameter has its value");
        let layout = crate::plugin_layout::parse(crate::part::PAGE_LAYOUT, &params).unwrap_or_else(|e| panic!("part {id}: {e}"));
        assert_eq!(layout.pages.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), ["Main", "Input", "Output", "Voices", "Key"]);
        assert_eq!(crate::plugin_layout::pick(&[layout], 826., |_| 380.), Some(0), "it is the page at the FANTOM's pane");
    }
}

/// The part's graph with a note wire into Keys (so Key input shows) and its page's part screen.
fn wired() -> serde_json::Value {
    let mut graph = super::part::part_graph();
    graph["wires"] = json!([{"id": 70, "owner": "part", "part": 10, "kind": "notes", "from": 4294967294u64, "to": 1, "enabled": true}]);
    graph
}

/// What one value set on the PART page sends: its requests (the commits after them left out) and where it leads.
fn sets(part: &mut crate::part::Screen, id: u32, value: f64) -> (Vec<(&'static str, serde_json::Value)>, crate::part::Outcome) {
    part.out.clear();
    let o = part.page_set(&[(id, value)]);
    (std::mem::take(&mut part.out).into_iter().map(|(_, m, p)| (m, p)).filter(|(m, _)| *m != "graph.commit").collect(), o)
}

/// The value of the page's parameter `id` as the page now gives it.
fn value_of(part: &crate::part::Screen, id: u32) -> f64 {
    part.page().1.into_iter().find(|v| v.0 == id).map(|v| v.1).unwrap_or(f64::NAN)
}

// Every value the PART page sets sends the request the Part settings list sent, with its exact parameters: each is
// set on the page's part (Keys, part 10, with a note wire, a connected MIDI output and the harmony's scales) and what
// goes out is compared whole. A request that halves the pan, swaps the velocity ends, names the wrong receive class or
// loses an octave fails here.
#[test]
fn every_request_the_part_page_sends() {
    use crate::part::Outcome;
    let graph = wired();
    let mut part = super::part::part_screen(&graph, 10);
    part.endpoints(&json!({"midiInputs": [{"source": 1, "name": "FANTOM", "kind": "usb", "port": 0}], "midiOutputs": [{"name": "Synth", "kind": "usb", "port": 0}]}));
    let _ = part.reply(crate::part::Request::Harmony, Ok(json!({"key": {"root": 0, "scale": [0, 2, 4, 5, 7, 9, 11], "name": "Major"}, "parts": [], "scales": ["Major", "Minor"]})));
    let zone = |keys: [i64; 2], velocities: serde_json::Value, channels: u64, transpose: i64, curve: serde_json::Value| json!({"keys": keys, "velocities": velocities, "channels": channels, "transpose": transpose, "curve": curve, "fixedVelocity": 0});
    let one = |r: (Vec<(&'static str, serde_json::Value)>, Outcome)| -> (&'static str, serde_json::Value) {
        assert_eq!(r.0.len(), 1, "one request: {:?}", r.0);
        r.0[0].clone()
    };
    let sent_input = |r: (Vec<(&'static str, serde_json::Value)>, Outcome)| -> serde_json::Value {
        let (m, p) = one(r);
        assert_eq!((m, &p["part"]), ("parts.input", &json!(10)));
        p["input"].clone()
    };
    // The mixer's: level, pan (left and right), mute, solo, power.
    let level = crate::play::level_at(0.5, 1.);
    assert_eq!(one(sets(&mut part, 6, 0.5)), ("parts.level", json!({"part": 10, "level": level, "mute": false})));
    assert_eq!(one(sets(&mut part, 7, 0.2)), ("parts.pan", json!({"part": 10, "pan": 0.2})));
    assert_eq!(one(sets(&mut part, 7, -0.75)), ("parts.pan", json!({"part": 10, "pan": -0.75})));
    assert_eq!(one(sets(&mut part, 3, 1.)), ("parts.level", json!({"part": 10, "level": level, "mute": true})));
    assert_eq!(one(sets(&mut part, 4, 1.)), ("parts.solo", json!({"part": 10, "solo": true})));
    assert_eq!(one(sets(&mut part, 2, 0.)), ("graph.enable", json!({"node": 1, "enabled": false})));
    assert_eq!(one(sets(&mut part, 2, 1.)), ("graph.enable", json!({"node": 1, "enabled": true})));
    // The keys: the low end, the high end stopping at the low one, the low end pushing the high one up.
    assert_eq!(sent_input(sets(&mut part, 8, 40.))["zones"], json!([zone([40, 96], json!([0, 1]), 65535, -12, json!(1))]));
    assert_eq!(sent_input(sets(&mut part, 9, 30.))["zones"][0]["keys"], json!([40, 40]), "the high end stops at the low one");
    assert_eq!(sent_input(sets(&mut part, 9, 90.))["zones"][0]["keys"], json!([40, 90]));
    assert_eq!(sent_input(sets(&mut part, 8, 100.))["zones"][0]["keys"], json!([100, 100]), "the low end pushes the high one");
    // The velocities: each end where it was set, the high end stopping at the low one, 1 the zone's 0.
    assert_eq!(sent_input(sets(&mut part, 10, 20.))["zones"][0]["velocities"], json!([20. / 127., 1.]));
    assert_eq!(sent_input(sets(&mut part, 11, 100.))["zones"][0]["velocities"], json!([20. / 127., 100. / 127.]));
    assert_eq!(sent_input(sets(&mut part, 11, 10.))["zones"][0]["velocities"], json!([20. / 127., 20. / 127.]), "the high end stops at the low one");
    assert_eq!(sent_input(sets(&mut part, 10, 1.))["zones"][0]["velocities"], json!([0., 20. / 127.]), "1 is every velocity from 0");
    assert_eq!((value_of(&part, 10), value_of(&part, 11)), (1., 20.));
    // Transpose and octave from −12 (an octave down): a semitone, then the octave at −1 up to +1, kept as +1 and −1.
    assert_eq!((value_of(&part, 13), value_of(&part, 12)), (-1., 0.));
    assert_eq!(sent_input(sets(&mut part, 13, 0.))["zones"][0]["transpose"], json!(0));
    assert_eq!(sent_input(sets(&mut part, 12, -1.))["zones"][0]["transpose"], json!(-1));
    assert_eq!(sent_input(sets(&mut part, 13, 1.))["zones"][0]["transpose"], json!(11), "Octave + at −1: up twelve");
    assert_eq!((value_of(&part, 13), value_of(&part, 12)), (1., -1.), "shown as Octave +1, Transpose −1");
    assert_eq!(sent_input(sets(&mut part, 12, 1.))["zones"][0]["transpose"], json!(13));
    assert_eq!((value_of(&part, 13), value_of(&part, 12)), (1., 1.));
    assert_eq!(sent_input(sets(&mut part, 13, -2.))["zones"][0]["transpose"], json!(-23));
    assert_eq!((value_of(&part, 13), value_of(&part, 12)), (-2., 1.));
    // The velocity curve, each offered: Light (0.5), Light (0.7), Normal (1), Heavy (1.4), Heavy (2).
    for (at, curve) in [(0, json!(0.5)), (1, json!(0.7)), (3, json!(1.4)), (4, json!(2)), (2, json!(1))] {
        assert_eq!(sent_input(sets(&mut part, 33, at as f64))["zones"][0]["curve"], curve, "curve {at}");
    }
    // Input: a device ticked (the kinds come after Any device: built in first), the channel, key input.
    assert_eq!(sent_input(sets(&mut part, 20, 2.))["devices"], json!([{"kind": "builtIn", "port": 0, "pattern": "", "match": "contains"}]));
    let channel = sent_input(sets(&mut part, 21, 3.));
    assert_eq!(channel["zones"][0]["channels"], json!(4), "channel 3 is the third bit");
    assert_eq!(one(sets(&mut part, 22, 0.)), ("wires.enable", json!({"wire": 70, "enabled": false})));
    // The pedals, each by name: its devices', then none, then every device's again (the class left out).
    for (id, class) in [(23, "sustain"), (24, "sostenuto"), (25, "soft")] {
        assert_eq!(sent_input(sets(&mut part, id, 2.))["receive"][class], json!("own"), "{class}");
        assert_eq!(sent_input(sets(&mut part, id, 1.))["receive"][class], json!("none"), "{class}");
        assert!(sent_input(sets(&mut part, id, 0.))["receive"].get(class).is_none(), "{class}: every device");
    }
    // The other classes, On and Off: off is none, on is every device's.
    for (id, class) in [(26, "pitchBend"), (27, "modulation"), (28, "breath"), (29, "foot"), (30, "expression"), (31, "portamento"), (32, "aftertouch")] {
        assert_eq!(sent_input(sets(&mut part, id, 0.))["receive"][class], json!("none"), "{class} off");
        assert_eq!(value_of(&part, id), 0.);
        assert!(sent_input(sets(&mut part, id, 1.))["receive"].get(class).is_none(), "{class} on");
        assert_eq!(value_of(&part, id), 1.);
    }
    // Output: plays to the Reverb bus, its send at full and then none, MIDI out to Synth, its channel.
    assert_eq!(one(sets(&mut part, 40, 1.)), ("parts.output", json!({"part": 10, "bus": 12})));
    assert_eq!(one(sets(&mut part, 51, 1.)), ("parts.send", json!({"part": 10, "bus": 12, "level": 1.0})));
    assert_eq!(one(sets(&mut part, 51, 0.)), ("parts.send", json!({"part": 10, "bus": 12})));
    let synth = json!([{"kind": "usbNamed", "port": 0, "pattern": "Synth", "match": "equals"}]);
    let (m, p) = one(sets(&mut part, 41, 2.)); // Off, then Synth
    assert_eq!((m, &p["part"], &p["midiOut"]["devices"]), ("parts.midiOut", &json!(10), &synth));
    let (m, p) = one(sets(&mut part, 42, 5.));
    assert_eq!((m, &p["midiOut"]["channel"], &p["midiOut"]["devices"]), ("parts.midiOut", &json!(5), &synth));
    // Voices: notes at once (any, 1, 2, 3, 4), reserved notes (none, 1, 2), priority.
    assert_eq!(sent_input(sets(&mut part, 70, 4.))["maxNotes"], json!(4));
    assert_eq!(sent_input(sets(&mut part, 71, 2.))["reserve"], json!(2));
    assert_eq!(sent_input(sets(&mut part, 72, 7.))["priority"], json!(7));
    // Key: a root of its own (the Performance's, C, C♯, D), then its scale.
    assert_eq!(one(sets(&mut part, 80, 3.)), ("harmony.set", json!({"part": 10, "key": {"root": 2, "scale": "Major"}})));
    assert_eq!(one(sets(&mut part, 81, 1.)), ("harmony.set", json!({"part": 10, "key": {"root": 2, "scale": "Minor"}})));
    // The actions: each a press that leads somewhere, sending nothing itself; Remove part on the second press.
    for (id, to) in [(1, Outcome::Prompt("Name of the part".into(), "Keys".into())), (14, Outcome::Sound), (15, Outcome::Sound), (16, Outcome::Chain)] {
        let (sent, o) = sets(&mut part, id, 1.);
        assert_eq!((sent.len(), o), (0, to), "action {id}");
    }
    assert!(matches!(sets(&mut part, 17, 1.).1, Outcome::Keys(_)), "Play on the screen keys");
    assert_eq!(sets(&mut part, 18, 1.), (vec![], Outcome::Stay), "the first press of Remove part asks again");
    assert_eq!(value_of(&part, 18), 1., "lit while it waits");
    assert_eq!(sets(&mut part, 18, 0.), (vec![("parts.remove", json!({"part": 10}))], Outcome::Removed));
}

// "Play on the screen keys" plays as the input the part's named rule finds by the engine's match (piano.rs `rule_names`):
// a regex searched, equals the whole name, ASCII case only; none found is the built-in keys.
#[test]
fn the_screen_keys_play_as_the_input_the_engine_would_match() {
    use crate::part::Outcome;
    let input = |pattern: &str, matching: &str| {
        let mut graph = wired();
        graph["parts"][0]["input"]["devices"] = json!([{"kind": "usbNamed", "port": 0, "pattern": pattern, "match": matching}]);
        let mut part = super::part::part_screen(&graph, 10);
        part.endpoints(&json!({"midiInputs": [{"source": 1, "name": "Clavier ÉTÉ", "kind": "usb", "port": 0}], "midiOutputs": []}));
        sets(&mut part, 17, 1.).1
    };
    let (found, none) = (Outcome::Keys("Clavier ÉTÉ".into()), Outcome::Keys(String::new()));
    assert_eq!(input("^clav.*ÉtÉ$", "regex"), found);
    assert_eq!(input("clavier", "contains"), found);
    assert_eq!(input("clavier", "equals"), none);
    assert_eq!(input("été", "contains"), none, "é is not É");
}

// The edited mark: on the sound when the part's sound is edited since it was loaded (the graph's `from.modified`),
// nowhere when it is not; Power is only there for a part with an instrument.
#[test]
fn the_part_page_marks_an_edited_sound_and_hides_power_without_an_instrument() {
    let mut graph = wired();
    let part = super::part::part_screen(&graph, 10);
    assert_eq!(part.page().3, std::collections::HashSet::from([5]), "Keys' sound is edited");
    graph["parts"][0]["from"]["modified"] = json!(false);
    let part = super::part::part_screen(&graph, 10);
    assert!(part.page().3.is_empty());
    let has = |part: &crate::part::Screen| part.page().1.into_iter().find(|v| v.0 == 94).map(|v| v.1);
    assert_eq!(has(&part), Some(1.));
    graph["parts"][0]["chain"] = json!([2]); // the Chorus alone: no instrument
    assert_eq!(has(&super::part::part_screen(&graph, 10)), Some(0.));
}

// What differs from the Performance as last saved or opened (graph.get with `saved`) is marked: each setting by itself, a
// list of devices by its words, either end of a range, power and key input by the plugins and wires; put back, it is not.
#[test]
fn the_part_page_marks_what_differs_from_the_last_save() {
    let mut graph = wired();
    graph["parts"][0]["from"]["modified"] = json!(false);
    let saved = json!({"parts": graph["parts"], "wires": graph["wires"], "disabled": [2]});
    let mut part = super::part::part_screen(&graph, 10);
    let marks = |part: &crate::part::Screen| {
        let mut ids: Vec<u32> = part.page().3.into_iter().collect();
        ids.sort();
        ids
    };
    part.page_set(&[(6, 0.25)]);
    assert_eq!(marks(&part), [0u32; 0], "no reference yet: nothing is marked");
    part.reply(crate::part::Request::Saved, Ok(saved.clone()));
    assert_eq!(marks(&part), [6], "Level");
    part.graph(&graph);
    assert_eq!(marks(&part), [0u32; 0], "as saved");
    // Each set to another value, marked alone, and back.
    for (id, to) in [(2, 0.), (3, 1.), (4, 1.), (7, -0.5), (9, 90.), (10, 20.), (12, 3.), (13, 1.), (20, 2.), (21, 3.), (22, 0.), (24, 1.), (29, 0.), (33, 0.), (40, 1.), (51, 1.), (70, 4.), (72, 7.)] {
        let was = value_of(&part, id);
        part.page_set(&[(id, to)]);
        assert_eq!(marks(&part), [id], "parameter {id} set to {to}");
        part.page_set(&[(id, if id == 20 { 2. } else { was })]); // a device's tick is put back by the same press
        assert_eq!(marks(&part), [0u32; 0], "parameter {id} put back");
        part.graph(&graph);
    }
    // The power, where every plugin was off at the save and one plays now.
    part.reply(crate::part::Request::Saved, Ok(json!({"parts": graph["parts"], "wires": graph["wires"], "disabled": [1, 2]})));
    assert_eq!(marks(&part), [2], "Power");
    // The octave: from +2 semitones up an octave, only Octave differs.
    graph["parts"][0]["input"]["zones"][0]["transpose"] = json!(2);
    let mut part = super::part::part_screen(&graph, 10);
    part.reply(crate::part::Request::Saved, Ok(json!({"parts": graph["parts"], "wires": graph["wires"], "disabled": [2]})));
    part.page_set(&[(13, 1.)]);
    assert_eq!(marks(&part), [13]);
    // A press of Remove part that waits for the second is no edit, and a part added since has nothing to differ from.
    part.graph(&graph);
    part.page_set(&[(18, 1.)]);
    assert_eq!(marks(&part), [0u32; 0]);
    part.reply(crate::part::Request::Saved, Ok(json!({"parts": [], "wires": [], "disabled": []})));
    part.page_set(&[(6, 0.1)]);
    assert_eq!(marks(&part), [0u32; 0]);
}

// On the shell: the reference is asked as the PART page opens and again at a change (a save by anyone may be what changed);
// a range is marked at its high end too, and the marks go when the reference is the graph as it is.
#[test]
fn the_part_page_asks_what_was_saved_and_draws_the_marks() {
    let (mut f, graph, mut saw) = open("part-page-marks");
    let ui = f.screen.ui.clone_strong();
    let asked_saved = |saw: &[(String, serde_json::Value)], from: usize| asked(saw, from, "graph.get").iter().any(|p| p["saved"] == true);
    assert!(asked_saved(&saw, 0), "asked as the page opens");
    let mut was = graph.clone();
    was["parts"][0]["pan"] = json!(0.0);
    was["parts"][0]["input"]["zones"][0]["keys"] = json!([36, 90]);
    let marked = |ui: &Shell| ["Level", "Pan", "Range"].map(|n| tile(ui, n).1.default);
    for (saved, marks) in [(&was, [false, true, true]), (&graph, [false; 3])] {
        let from = saw.len();
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
            if r["method"] == "graph.get" && r["params"]["saved"] == true {
                saw.push(("graph.get".into(), r["params"].clone()));
                f.reply(&r, json!({"result": {"parts": saved["parts"], "wires": saved["wires"], "disabled": [2]}}));
            } else {
                let result = if r["method"] == "graph.get" { graph.clone() } else { json!({}) };
                f.reply(&r, json!({"result": result}));
            }
        }
        assert!(asked_saved(&saw, from), "asked again at a change");
        assert_eq!(marked(&ui), marks);
        f.screen.frame();
        png(&f.screen, &format!("part-page-marks-{}", marks[1]));
    }
}
