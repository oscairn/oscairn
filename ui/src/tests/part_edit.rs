// SPDX-License-Identifier: AGPL-3.0-or-later
//! Part Edit (#531) on the shell through the fake engine: a part opens from Play with its chain column
//! beside its settings; the dial walks the column and the pane follows (a plugin's page for a plugin);
//! Confirm goes into the pane and Back out to the column, then to Play; the bar switches parts and
//! opens Routing; a plugin's Parameters on the chain screen open Part Edit focused on it.

use super::*;

use crate::EditState;

/// What `quiet` and `meters` answer a request with.
fn quiet_result(r: &serde_json::Value, graph: &serde_json::Value) -> serde_json::Value {
    match r["method"].as_str().unwrap_or_default() {
        "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
        "graph.get" => graph.clone(),
        "edit.history" => json!({"undo": "", "redo": ""}),
        "params.list" => super::pages::param_list(),
        "params.get" => json!({"values": []}),
        "params.text" => json!({"text": "t"}),
        "window.info" => json!({"available": false}),
        "session.status" => json!({"midiInputs": [], "failures": []}),
        "harmony.get" => json!({"key": {"root": 0, "scale": [0, 2, 4, 5, 7, 9, 11], "name": "Major"}, "parts": [], "scales": ["Major", "Minor"]}),
        "parts.meters" | "wires.meters" => json!({"meters": []}),
        "library.query" => json!({"items": [], "total": 0}),
        _ => json!({}),
    }
}

fn quiet(f: &mut Fixture, graph: &serde_json::Value) {
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
        let result = quiet_result(&r, graph);
        f.reply(&r, json!({"result": result}));
    }
}

/// Waits for the shell's next `parts.meters` (the meters' timer), answering it with part 10's `channels` (its
/// linear peaks) and everything else as `quiet` does; whether the meters were asked.
fn meters(f: &mut Fixture, graph: &serde_json::Value, channels: serde_json::Value) -> bool {
    for _ in 0..20 {
        slint::platform::update_timers_and_animations();
        let Some(r) = f.engine.try_request(std::time::Duration::from_millis(40)) else { continue };
        let asked = r["method"] == "parts.meters";
        let result = if asked { json!({"meters": [{"part": 10, "channels": channels}]}) } else { quiet_result(&r, graph) };
        f.reply(&r, json!({"result": result}));
        if asked {
            return true;
        }
    }
    false
}

fn tiles(ui: &Shell) -> Vec<String> {
    ui.global::<EditState>().get_tiles().iter().map(|t| t.name.to_string()).collect()
}

fn tap(ui: &Shell, i: i32) {
    let e = ui.global::<EditState>();
    let t = e.get_tiles().row_data(i as usize).expect("tile exists");
    e.invoke_tapped_at(t.row, t.x + t.w / 2.0);
}

/// (screen, the bar's title, the tile chosen, the column has the dial)
fn at(ui: &Shell) -> (i32, String, String, bool) {
    let e = ui.global::<EditState>();
    let chosen = tiles(ui).get(e.get_chosen() as usize).cloned().unwrap_or_default();
    (ui.get_screen(), title(ui), chosen, e.get_column_focus())
}

fn s(screen: i32, title: &str, chosen: &str, column: bool) -> (i32, String, String, bool) {
    (screen, title.into(), chosen.into(), column)
}

#[test]
fn part_edit_by_buttons_and_the_dial() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-dial", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    quiet(&mut f, &graph);
    let ui = f.screen.ui.clone_strong();
    // Play: the dial onto the first part's strip, a press opens Part Edit with PART chosen and the dial in its settings.
    shell::act(Action::Move { pane: Some(1), by: 1 });
    shell::act(Action::Confirm(Some(1)));
    quiet(&mut f, &graph);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys", "PART", false));
    assert_eq!(tiles(&ui), ["PART", "Chorus", "Rhodes", "Send to Reverb", "+ Add"], "the chain in signal order, its send, then + Add");
    // The editor's pane starts on the splitter: the PART page moved right by the column, the column's width.
    assert!(ui.get_edit_column_w() > 100. && ui.get_pane_x() == ui.get_edit_column_w() && ui.get_grid_x() == ui.get_pane_x());
    assert_eq!(ui.get_pane_width(), 1280. - ui.get_pane_x(), "the pane runs to the right edge");
    // Back: out of the pane to the column; the dial now walks the tiles and the pane follows.
    shell::act(Action::Cancel(None));
    assert_eq!(at(&ui), s(7, "Part 1 · Keys", "PART", true));
    shell::act(Action::Move { pane: None, by: 1 });
    quiet(&mut f, &graph);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Chorus", "Chorus", true), "a plugin's tile shows its page");
    assert_eq!(ui.get_grid_x(), ui.get_pane_x(), "the plugin's page is in the pane");
    shell::act(Action::Move { pane: None, by: 1 });
    quiet(&mut f, &graph);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", true));
    // Confirm: into the page; Back: to the column again.
    shell::act(Action::Confirm(None));
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", false));
    shell::act(Action::Cancel(None));
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", true));
    // The send shows the PART page (its level is there).
    shell::act(Action::Move { pane: None, by: 1 });
    assert_eq!(at(&ui), s(7, "Part 1 · Keys", "Send to Reverb", true));
    // No part switcher on the bar (owner, 2026-12-13): parts are chosen from Play or the Parts list.
    assert!(ui.global::<Bar>().get_actions().iter().all(|a| a.label != "◀" && a.label != "▶"));
    // Back from the column: Play.
    shell::act(Action::Cancel(None));
    assert_eq!(ui.get_screen(), 3);
}

/// The page's tiles that have the cursor.
fn page_cursor(ui: &Shell) -> usize {
    ui.global::<crate::GridState>().get_tiles().iter().filter(|t| t.cursor).count()
}

// Without touch (#969): up the chain column goes up its tiles, whatever the page's cursor, and leaves for the bar only from
// its first; a tap on a tile takes the cursor off the page, so there is one.
#[test]
fn part_edit_column_leaves_for_the_bar_from_its_first_tile() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-top", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    quiet(&mut f, &graph);
    let ui = f.screen.ui.clone_strong();
    shell::act(Action::Move { pane: Some(1), by: 1 });
    shell::act(Action::Confirm(Some(1)));
    quiet(&mut f, &graph);
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 2 });
    quiet(&mut f, &graph);
    shell::act(Action::Confirm(None)); // into Rhodes's page, its cursor on its first tile
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Cancel(None));
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", true));
    let bar = || ui.global::<crate::Theme>().get_bar_cursor();
    shell::act(Action::Move { pane: None, by: -1 });
    quiet(&mut f, &graph);
    assert_eq!((at(&ui), bar()), (s(7, "Part 1 · Keys › Chorus", "Chorus", true), false), "up the column, not to the bar");
    // Into a page, its cursor on a tile; a tap on the column takes it off.
    shell::act(Action::Confirm(None));
    quiet(&mut f, &graph);
    shell::act(Action::Move { pane: None, by: 1 });
    f.screen.frame();
    assert_eq!(page_cursor(&ui), 1, "the page has the cursor");
    tap(&ui, 1); // Chorus, the tile shown
    quiet(&mut f, &graph);
    f.screen.frame();
    assert_eq!((at(&ui).3, page_cursor(&ui)), (true, 0), "the column has it alone");
    shell::act(Action::Move { pane: None, by: -1 });
    shell::act(Action::Move { pane: None, by: -1 });
    assert!(bar(), "from PART, the first tile: the bar");
}

#[test]
fn part_edit_by_touch_from_the_chain_and_to_routing() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-touch", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    quiet(&mut f, &graph);
    let ui = f.screen.ui.clone_strong();
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    quiet(&mut f, &graph);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys", "PART", false));
    // A tap on a tile chooses it; the column has the dial.
    tap(&ui, 2);
    quiet(&mut f, &graph);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", true));
    // The PART page's Insert effects: the chain screen; there a plugin's Parameters open Part Edit focused on it.
    tap(&ui, 0);
    quiet(&mut f, &graph);
    let g = ui.global::<crate::GridState>();
    let effects = g.get_tiles().iter().position(|t| t.name == "Insert effects…").unwrap();
    g.invoke_tap(effects as i32, -1);
    quiet(&mut f, &graph);
    assert_eq!(ui.get_screen(), 5);
    shell::act(Action::Move { pane: None, by: 1 }); // the first move shows the cursor
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None)); // Chorus, then its Parameters
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    quiet(&mut f, &graph);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Chorus", "Chorus", false), "the chain's Parameters: Part Edit on Chorus");
    // Back returns where it came from: the chain, then (the chain's own Back) the part's settings.
    ui.global::<Bar>().invoke_back_tapped();
    assert_eq!(ui.get_screen(), 5);
    ui.global::<Bar>().invoke_back_tapped();
    ui.global::<Bar>().invoke_back_tapped();
    quiet(&mut f, &graph);
    assert_eq!((ui.get_screen(), at(&ui).2), (7, "PART".to_string()));
    // Routing opens the graph.
    let actions = |ui: &Shell| -> Vec<String> { ui.global::<Bar>().get_actions().iter().map(|a| a.label.to_string()).collect() };
    let routing = actions(&ui).iter().position(|a| a == "Routing").unwrap();
    ui.global::<Bar>().invoke_action(routing as i32);
    quiet(&mut f, &graph);
    assert_eq!(ui.get_screen(), 12);
}

// Pictures: the keyboard's 1280x720 at 1.55 and a desktop window, PART and a plugin chosen, in target/screens as part-edit-*.png.
#[test]
fn part_edit_pictures() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-pics", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    quiet(&mut f, &graph);
    let ui = f.screen.ui.clone_strong();
    let plugin = |name: &str, feature: &str| crate::scan::Plugin { id: format!("org.{name}"), name: name.into(), path: String::new(), vendor: String::new(), features: vec![feature.into()] };
    shell::plugins_found(vec![plugin("Phaser", "audio-effect"), plugin("Rotary", "audio-effect"), plugin("Arp", "note-effect"), plugin("Piano", "instrument")]);
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    quiet(&mut f, &graph);
    for (window, (w, h, scale)) in [("fantom", (1280, 720, 1.55f32)), ("desktop", (1600, 1000, 1.))] {
        f.screen.resize(w, h);
        f.screen.set_scale(scale);
        for (what, tile) in [("part", 0), ("plugin", 2), ("add", 4)] {
            tap(&ui, tile);
            quiet(&mut f, &graph);
            f.screen.frame();
            quiet(&mut f, &graph);
            f.screen.frame();
            png(&f.screen, &format!("part-edit-{window}-{what}"));
        }
        // The Add menu's Effect: opens the universal plugin picker pre-filtered to effects.
        ui.global::<crate::MenuState>().invoke_tapped(0);
        f.screen.frame();
        f.screen.frame();
        png(&f.screen, &format!("part-edit-{window}-add-effect"));
        shell::act(Action::Cancel(None));
    }
}

/// Answers as `quiet` does, `graph.add` with node 50, and the methods and params asked in `saw`.
fn serve(f: &mut Fixture, graph: &serde_json::Value, saw: &mut Vec<(String, serde_json::Value)>) {
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
        let method = r["method"].as_str().unwrap_or_default().to_string();
        saw.push((method.clone(), r["params"].clone()));
        let result = match method.as_str() {
            "graph.add" => json!({"node": 50}),
            "graph.get" => graph.clone(),
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "edit.history" => json!({"undo": "", "redo": ""}),
            "params.list" => super::pages::param_list(),
            "params.get" => json!({"values": []}),
            "params.text" => json!({"text": "t"}),
            "window.info" => json!({"available": false}),
            "session.status" => json!({"midiInputs": [], "failures": []}),
            "parts.meters" | "wires.meters" => json!({"meters": []}),
            "library.query" => json!({"items": [], "total": 0}),
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
}

fn menu_rows(ui: &Shell) -> Vec<(String, bool, bool)> {
    ui.global::<crate::MenuState>().get_rows().iter().map(|r| (r.label.to_string(), r.enabled, r.cursor)).collect()
}

fn picker_rows(ui: &Shell) -> Vec<String> {
    ui.global::<crate::PartState>().get_rows().iter().map(|r| r.label.to_string()).collect()
}

// "+ Add" (#531, #1010): one intent menu at the column's end with Effect (after the plugin chosen last), MIDI effect
// (before the instrument), Zone (Split/Layer) and Send; choosing a plugin intent opens the universal searchable plugin
// picker (Screen::Library in pick mode) pre-filtered to what fits, recently added first; Back returns cleanly without
// changing anything; choosing a plugin inserts it there, then its tile is chosen with its editor open.
#[test]
fn part_edit_add_menu_by_the_dial_and_touch() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-add", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    let plugin = |id: &str, name: &str, vendor: &str, feature: &str| crate::scan::Plugin { id: id.into(), name: name.into(), path: format!("/p/{name}.clap"), vendor: vendor.into(), features: vec![feature.into()] };
    shell::plugins_found(vec![
        plugin("org.alpha", "Alpha", "Acme", "audio-effect"),
        plugin("org.arp", "Arp", "Oscairn", "note-effect"),
        plugin("org.phaser", "Phaser", "Oscairn", "audio-effect"),
        plugin("org.piano", "Piano", "Oscairn", "instrument"),
    ]);
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    // The column: PART, Chorus, Rhodes (the dial leaves it last), Send, + Add; a press opens the menu.
    shell::act(Action::Cancel(None));
    for _ in 0..4 {
        shell::act(Action::Move { pane: None, by: 1 });
    }
    assert_eq!(at(&ui).2, "+ Add");
    shell::act(Action::Confirm(None));
    f.screen.frame();
    let labels = |ui: &Shell| menu_rows(ui).into_iter().map(|r| (r.0, r.1)).collect::<Vec<_>>();
    assert_eq!(labels(&ui), [("Effect after Rhodes".to_string(), true), ("MIDI effect before Rhodes".into(), true), ("Zone".into(), true), ("Send (no bus to send to)".into(), false)]);
    // MIDI effect: opens the universal plugin picker pre-filtered to MIDI effects only; Cancel returns cleanly.
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    f.screen.frame();
    assert_eq!(ui.get_screen(), 13, "universal plugin picker opens in Screen::Library");
    assert_eq!(picker_rows(&ui), ["Arp"]);
    shell::act(Action::Cancel(None));
    assert_eq!(ui.get_screen(), 7, "Cancel returns cleanly to Part Edit");
    assert!(!saw.iter().any(|(m, _)| m == "graph.add"), "Cancel changed nothing");
    // Re-open + Add and pick Effect after Rhodes: audio effects only, never an instrument or MIDI effect.
    shell::act(Action::Confirm(None));
    f.screen.frame();
    shell::act(Action::Confirm(None));
    f.screen.frame();
    assert_eq!(ui.get_screen(), 13);
    assert_eq!(picker_rows(&ui), ["Alpha", "Phaser"]);
    // Dial moves to Phaser (first move puts cursor on Alpha, second on Phaser) and Confirm picks it.
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    serve(&mut f, &graph, &mut saw);
    assert_eq!(ui.get_screen(), 7, "selecting a plugin returns to Part Edit");
    assert!(saw.iter().any(|(m, p)| m == "graph.add" && p["pluginId"] == "org.phaser" && p["name"] == "Phaser"), "{saw:?}");
    // Keys' chain is Chorus, Rhodes: after Rhodes is index 2.
    assert!(saw.iter().any(|(m, p)| m == "parts.insert" && *p == json!({"part": 10, "index": 2, "node": 50})), "{saw:?}");
    assert!(saw.iter().any(|(m, _)| m == "graph.commit"));
    // The engine's graph with the new node: its tile chosen, its page in the pane with the dial.
    let mut added = graph.clone();
    added["nodes"].as_array_mut().unwrap().push(json!({"id": 50, "name": "Phaser", "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}], "enabled": true}));
    added["parts"][0]["chain"] = json!([2, 1, 50]);
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
    f.pump();
    serve(&mut f, &added, &mut saw);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Phaser", "Phaser", false), "the new tile chosen, its editor open {:?}", saw.iter().rev().take(12).map(|x| x.0.clone()).collect::<Vec<_>>());
    // Recent first: the Effect picker now starts with Phaser. By touch: + Add, then Effect.
    tap(&ui, tiles(&ui).iter().position(|t| t == "+ Add").unwrap() as i32);
    f.screen.frame();
    assert_eq!(menu_rows(&ui)[0].0, "Effect after Phaser");
    ui.global::<crate::MenuState>().invoke_tapped(0);
    f.screen.frame();
    assert_eq!(ui.get_screen(), 13);
    assert_eq!(picker_rows(&ui), ["Phaser", "Alpha"], "the plugin added last comes first");
    shell::act(Action::Cancel(None));
    assert_eq!(ui.get_screen(), 7);
    // A send by touch, from Low (which sends nowhere yet): Send › Reverb, then the send's tile is chosen.
    // Low from Play (no part switcher on the bar).
    while ui.get_screen() != 3 {
        ui.global::<Bar>().invoke_back_tapped();
        serve(&mut f, &added, &mut saw);
    }
    ui.global::<crate::PlayState>().invoke_part_tapped(1);
    serve(&mut f, &added, &mut saw);
    assert_eq!(at(&ui).1, "Part 2 · Low");
    tap(&ui, tiles(&ui).iter().position(|t| t == "+ Add").unwrap() as i32);
    f.screen.frame();
    assert_eq!(menu_rows(&ui).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["Effect at the end", "MIDI effect before Bass", "Zone", "Send"], "PART was chosen last: the end");
    ui.global::<crate::MenuState>().invoke_tapped(3);
    f.screen.frame();
    ui.global::<crate::MenuState>().invoke_tapped(0);
    serve(&mut f, &added, &mut saw);
    assert!(saw.iter().any(|(m, p)| m == "parts.send" && *p == json!({"part": 11, "bus": 12, "level": 0.5})), "{saw:?}");
    let mut sent = added.clone();
    sent["parts"][1]["sends"] = json!([{"bus": 12, "level": 0.5}]);
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
    f.pump();
    serve(&mut f, &sent, &mut saw);
    assert_eq!(at(&ui).2, "Send to Reverb", "the new send chosen");
}

// Empty notes part offers "Instrument" in + Add, which opens the universal plugin picker pre-filtered to instruments
// with live search by name, vendor, or ID.
#[test]
fn part_edit_add_instrument_on_empty_notes_part_with_search() {
    let mut graph = super::part::part_graph();
    graph["parts"][0]["chain"] = json!([]);
    let mut f = super::bar::play_on_the_shell("part-edit-empty-inst", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    let plugin = |id: &str, name: &str, vendor: &str, feature: &str| crate::scan::Plugin { id: id.into(), name: name.into(), path: format!("/p/{name}.clap"), vendor: vendor.into(), features: vec![feature.into()] };
    shell::plugins_found(vec![
        plugin("org.acme.brass", "Brass", "Acme", "instrument"),
        plugin("org.oscairn.piano", "Piano", "Oscairn", "instrument"),
        plugin("org.oscairn.reverb", "Reverb", "Oscairn", "audio-effect"),
    ]);
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    tap(&ui, tiles(&ui).iter().position(|t| t == "+ Add").unwrap() as i32);
    f.screen.frame();
    assert_eq!(menu_rows(&ui)[0].0, "Instrument");
    ui.global::<crate::MenuState>().invoke_tapped(0);
    f.screen.frame();
    assert_eq!(ui.get_screen(), 13);
    assert_eq!(picker_rows(&ui), ["Brass", "Piano"], "instruments only");
    // Search by vendor filters to Oscairn's Piano.
    shell::set_text_on_screen(true);
    ui.global::<crate::LibraryState>().invoke_search_tapped();
    f.screen.frame();
    let kb = ui.global::<crate::KeyboardState>();
    for ch in "oscairn".chars() {
        let idx = kb.get_keys().iter().position(|k| k.label.as_str().eq_ignore_ascii_case(&ch.to_string())).unwrap();
        kb.invoke_pressed(idx as i32);
    }
    let done = kb.get_keys().iter().position(|k| k.label == "Done").unwrap();
    kb.invoke_pressed(done as i32);
    f.screen.frame();
    assert_eq!(picker_rows(&ui), ["Piano"], "vendor search narrowed to Piano");
    // Tap the filtered row to insert Piano at index 0.
    ui.global::<crate::PartState>().invoke_tapped(0);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(ui.get_screen(), 7);
    assert!(saw.iter().any(|(m, p)| m == "graph.add" && p["pluginId"] == "org.oscairn.piano"), "{saw:?}");
    assert!(saw.iter().any(|(m, p)| m == "parts.insert" && *p == json!({"part": 10, "index": 0, "node": 50})), "{saw:?}");
}

// "+ Add" left open by going to another screen: the next menu's choice is that menu's, and adds nothing.
#[test]
fn an_add_menu_left_open_adds_nothing_from_the_next_menu() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-add-left", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    shell::plugins_found(["Alpha", "Phaser"].map(|n| crate::scan::Plugin { id: n.into(), name: n.into(), path: format!("/p/{n}.clap"), vendor: String::new(), features: vec!["audio-effect".into()] }).into());
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    tap(&ui, tiles(&ui).iter().position(|t| t == "+ Add").unwrap() as i32);
    assert_eq!(menu_rows(&ui)[0].0, "Effect at the end");
    ui.global::<Bar>().invoke_home();
    ui.global::<HomeState>().invoke_tapped(0); // Play
    serve(&mut f, &graph, &mut saw);
    ui.global::<Bar>().invoke_more_tapped();
    ui.global::<crate::MenuState>().invoke_tapped(0); // Play view
    saw.clear();
    ui.global::<crate::MenuState>().invoke_tapped(1);
    serve(&mut f, &graph, &mut saw);
    assert!(saw.iter().any(|(m, _)| m == "play.set"), "{saw:?}");
    assert!(!saw.iter().any(|(m, _)| m == "graph.add"), "{saw:?}");
}

// A plugin's page takes its panel mapping up to the Performance in one action of the bar (#287), reached by the dial and
// a press alone; the PART page has none.
#[test]
fn part_edit_takes_a_plugins_mapping_up_by_the_dial() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-take-up", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    let place = |ui: &Shell| ui.global::<Bar>().get_actions().iter().position(|a| a.label == "Take up");
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(place(&ui), None, "the PART page is no plugin's");
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 2 });
    serve(&mut f, &graph, &mut saw);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", true));
    assert!(place(&ui).is_some());
    // The bar's cursor, stepped onto the action, then a press.
    shell::act(Action::Move { pane: Some(2), by: 1 });
    for _ in 0..20 {
        if ui.global::<Bar>().get_actions().iter().any(|a| a.label == "Take up" && a.cursor) {
            break;
        }
        shell::act(Action::Move { pane: None, by: 1 });
    }
    shell::act(Action::Confirm(None));
    serve(&mut f, &graph, &mut saw);
    let sent: Vec<_> = saw.iter().filter(|(m, _)| m == "assignments.takeUp").map(|(_, p)| p.clone()).collect();
    assert_eq!(sent, [json!({"part": 10, "node": 1})]);
    assert_eq!(ui.global::<crate::GridState>().get_message(), "Nothing new to take up", "the answer is said on the page");
}

// The bar's Assign (#64) by the dial alone: a value under the cursor in the pane, the bar, a control in the menu.
#[test]
fn part_edit_assigns_a_value_to_a_control_by_the_dial() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-assign", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    let mut serve = |f: &mut Fixture| {
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
            saw.push((r["method"].as_str().unwrap_or_default().to_string(), r["params"].clone()));
            let result = if r["method"] == "assignments.controls" { json!({"controls": [{"control": "knob:1", "status": "default", "label": "Swell"}, {"control": "knob:2", "status": "default"}]}) } else { quiet_result(&r, &graph) };
            f.reply(&r, json!({"result": result}));
        }
        std::mem::take(&mut saw)
    };
    serve(&mut f);
    let ui = f.screen.ui.clone_strong();
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f);
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 2 }); // Rhodes
    serve(&mut f);
    shell::act(Action::Confirm(None)); // into its pane, which reads the plugin again
    serve(&mut f);
    let on_tile = |ui: &Shell| ui.global::<crate::GridState>().get_tiles().iter().any(|t| t.cursor);
    for _ in 0..10 {
        if on_tile(&ui) {
            break;
        }
        shell::act(Action::Move { pane: None, by: 1 });
    }
    assert!(on_tile(&ui));
    serve(&mut f);
    shell::act(Action::Move { pane: Some(2), by: 1 });
    for _ in 0..20 {
        if ui.global::<Bar>().get_actions().iter().any(|a| a.label == "Assign" && a.cursor) {
            break;
        }
        shell::act(Action::Move { pane: None, by: 1 });
    }
    shell::act(Action::Confirm(None));
    serve(&mut f);
    f.screen.frame(); // the menu's height, so all its rows
    f.screen.frame();
    assert_eq!(menu_rows(&ui).into_iter().map(|r| r.0).collect::<Vec<_>>(), ["Knob 1: Swell", "Knob 2: Nothing"]);
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    let mut sent = serve(&mut f);
    assert!(sent.iter().any(|(m, _)| m == "graph.get"), "the engine announces no assignment, so Play is read again");
    sent.retain(|(m, _)| m == "assignments.set");
    let sent: Vec<_> = sent.into_iter().map(|(_, p)| p).collect();
    assert_eq!(sent.len(), 1);
    assert_eq!((&sent[0]["control"], &sent[0]["kind"], &sent[0]["node"]), (&json!("knob:2"), &json!("parameter"), &json!(1)));
    assert_eq!(ui.global::<crate::GridState>().get_message(), "Assigned");
}

// The sound's second version (#497) by the dial and presses, no touch: made by the bar's Morph, whose menu then goes to B;
// the title follows the position live, and shows it at once as the page opens again.
#[test]
fn part_edit_makes_and_moves_a_morph_by_the_dial() {
    let mut graph = super::part::part_graph();
    graph["controls"] = json!([]);
    let mut f = super::bar::play_on_the_shell("part-edit-morph", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    let shown = |ui: &Shell| ui.global::<Bar>().get_actions().iter().map(|a| a.label.to_string()).find(|l| l.contains("Morph"));
    let rhodes = |morph: &str| s(7, &format!("Part 1 · Keys › Rhodes · {morph}"), "Rhodes", true);
    let press = |ui: &Shell, label: &str| {
        let on = || ui.global::<Bar>().get_actions().iter().any(|a| a.label == label && a.cursor);
        if !on() {
            shell::act(Action::Move { pane: Some(2), by: 1 });
        }
        for _ in 0..20 {
            if !on() {
                shell::act(Action::Move { pane: None, by: 1 });
            }
        }
        assert!(on(), "{label}");
        shell::act(Action::Confirm(None));
    };
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(shown(&ui), None, "the PART page is no plugin's");
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 2 });
    serve(&mut f, &graph, &mut saw);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", true));
    assert_eq!(shown(&ui).as_deref(), Some("+ Morph"));
    graph["controls"] = json!([{"id": 3, "part": 10, "name": "Morph", "value": 0.0, "targets": [], "morph": 0}]);
    saw.clear();
    press(&ui, "+ Morph");
    serve(&mut f, &graph, &mut saw);
    assert!(saw.contains(&("controls.addMorph".into(), json!({"part": 10}))), "{saw:?}");
    assert_eq!((shown(&ui).as_deref(), at(&ui)), (Some("Morph"), rhodes("Morph A")), "the graph was read again");

    press(&ui, "Morph");
    assert_eq!(ui.global::<crate::MenuState>().get_title().as_str(), "Morph: A and B are the same");
    shell::act(Action::Move { pane: None, by: 1 });
    saw.clear();
    shell::act(Action::Confirm(None)); // Edit B
    serve(&mut f, &graph, &mut saw);
    assert!(saw.contains(&("controls.set".into(), json!({"control": 3, "value": 1.0}))), "{saw:?}");
    assert_eq!(at(&ui), rhodes("Morph B"));

    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controls.changed", "params": {"controls": [{"control": 3, "value": 0.25}]}})));
    f.pump();
    assert_eq!(at(&ui), rhodes("Morph 25%"), "a knob, a scene or a lane moved it");
    // The page is closed: its plugin's part has the morph as it opens again.
    graph["controls"][0]["value"] = json!(0.25);
    ui.global::<Bar>().invoke_home();
    ui.global::<HomeState>().invoke_tapped(0);
    serve(&mut f, &graph, &mut saw);
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 2 });
    assert_eq!(at(&ui), rhodes("Morph 25%"), "at once, from the graph known");
    assert!(shell::follows(crate::shell::Screen::Params, false), "the page follows the position with the control popup off too");
}

// The keyboard's bar (1280x720 at 1.55, 826 across) has no room for the part switcher, Routing, Undo, Redo, Save,
// Record and Capture even as icons, so by the bar's rule they fold into "More": there the switcher says what it does,
// and the dial and a touch reach the next part and Routing through it.
#[test]
fn part_edit_folded_bar_by_the_dial_and_touch() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-more", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    quiet(&mut f, &graph);
    let ui = f.screen.ui.clone_strong();
    f.screen.resize(1280, 720);
    f.screen.set_scale(1.55);
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    quiet(&mut f, &graph);
    f.screen.frame();
    f.screen.frame();
    assert!(ui.global::<Bar>().get_more(), "folded at the keyboard's size");
    let rows = || -> Vec<(String, bool)> { ui.global::<crate::MenuState>().get_rows().iter().map(|r| (r.label.to_string(), r.cursor)).collect() };
    // By the dial: Back, Home, the open apps, the shortcuts, then More; a press opens it, Routing is first.
    shell::act(Action::Move { pane: Some(2), by: 1 });
    assert!(ui.global::<Bar>().get_back_cursor());
    shell::act(Action::Move { pane: None, by: 5 }); // past Home, the open apps and the shortcuts
    assert!(ui.global::<Bar>().get_more_cursor());
    shell::act(Action::Confirm(None));
    f.screen.frame();
    f.screen.frame();
    png(&f.screen, "part-edit-fantom-more");
    let words: Vec<String> = rows().into_iter().map(|r| r.0).collect();
    assert_eq!(words[0], "Routing", "{words:?}");
    assert!(!words.iter().any(|w| w.contains("part")), "no part switcher (owner, 2026-12-13): {words:?}");
    assert!(rows()[0].1, "the dial's cursor on Routing");
    // Close the menu; by touch: More, then Routing.
    shell::act(Action::Cancel(None));
    f.screen.frame();
    ui.global::<Bar>().invoke_more_tapped();
    ui.global::<crate::MenuState>().invoke_tapped(0);
    quiet(&mut f, &graph);
    assert_eq!(ui.get_screen(), 12, "Routing from the More menu");
}

// A plugin tile moves one place up or down its chain by the bar's Move up and Move down (#531), as the chain screen
// moves it: `parts.move` then `graph.commit`, the moved tile still chosen. Confirm on a tile still opens its editor, so
// the moves are on the bar (folded into More at the keyboard's size). The first plugin's Move up and the last one's
// Move down are grayed, as both are on PART, a send and "+ Add". By the dial and buttons through More, then by touch.
#[test]
fn part_edit_moves_a_plugin_by_the_dial_and_touch() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-move", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    let moves_shown = |ui: &Shell| -> Vec<(String, bool)> { ui.global::<Bar>().get_actions().iter().filter(|a| a.label.starts_with("Move")).map(|a| (a.label.to_string(), a.enabled)).collect() };
    let sent = |saw: &[(String, serde_json::Value)]| -> Vec<(String, serde_json::Value)> { saw.iter().filter(|(m, _)| m == "parts.move" || m == "graph.commit").cloned().collect() };
    let changed = |f: &mut Fixture, g: &serde_json::Value, saw: &mut Vec<(String, serde_json::Value)>| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
        serve(f, g, saw);
    };
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(moves_shown(&ui), [("Move up".to_string(), false), ("Move down".into(), false)], "PART never moves");
    // Chorus, its chain's first: Move up grayed, Move down offered.
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 1 });
    assert_eq!(at(&ui).2, "Chorus");
    assert_eq!(moves_shown(&ui), [("Move up".to_string(), false), ("Move down".into(), true)]);
    // By the dial at the keyboard's size: the bar (Back, Home, the open apps, the shortcuts, then More), More's Move down; sent, and Chorus kept chosen.
    f.screen.resize(1280, 720);
    f.screen.set_scale(1.55);
    f.screen.frame();
    f.screen.frame();
    assert!(ui.global::<Bar>().get_more(), "folded at the keyboard's size");
    shell::act(Action::Move { pane: Some(2), by: 1 });
    shell::act(Action::Move { pane: None, by: 5 }); // past Home, the open apps and the shortcuts
    assert!(ui.global::<Bar>().get_more_cursor());
    shell::act(Action::Confirm(None));
    f.screen.frame();
    let rows = menu_rows(&ui);
    assert_eq!(rows[..6].iter().map(|r| (r.0.as_str(), r.1)).collect::<Vec<_>>(), [("+ Morph", true), ("Take up", true), ("Assign", true), ("Routing", true), ("Move up", false), ("Move down", true)]);
    f.screen.frame();
    png(&f.screen, "part-edit-move-fantom-more");
    saw.clear();
    shell::act(Action::Move { pane: None, by: 4 }); // past Take up, Assign and Routing; Move up is grayed
    shell::act(Action::Confirm(None));
    serve(&mut f, &graph, &mut saw);
    assert_eq!(sent(&saw), [("parts.move".to_string(), json!({"part": 10, "from": 0, "to": 1})), ("graph.commit".into(), json!({}))]);
    let mut moved = graph.clone();
    moved["parts"][0]["chain"] = json!([1, 2]);
    changed(&mut f, &moved, &mut saw);
    assert_eq!(tiles(&ui), ["PART", "Rhodes", "Chorus", "Send to Reverb", "+ Add"]);
    assert_eq!(at(&ui).2, "Chorus", "the moved tile stays chosen");
    assert_eq!(moves_shown(&ui), [("Move up".to_string(), true), ("Move down".into(), false)], "last now");
    // By touch: a tap on Rhodes, then More and its Move down.
    tap(&ui, 1);
    serve(&mut f, &moved, &mut saw);
    assert_eq!(at(&ui).2, "Rhodes");
    assert!(!ui.global::<crate::MenuState>().get_open(), "a tap chooses the tile, no menu");
    let tap_more = |ui: &Shell, f: &mut Fixture, label: &str| {
        ui.global::<Bar>().invoke_more_tapped();
        f.screen.frame();
        let row = menu_rows(ui).iter().position(|r| r.0 == label).unwrap();
        ui.global::<crate::MenuState>().invoke_tapped(row as i32);
    };
    saw.clear();
    tap_more(&ui, &mut f, "Move down");
    serve(&mut f, &moved, &mut saw);
    assert_eq!(sent(&saw), [("parts.move".to_string(), json!({"part": 10, "from": 0, "to": 1})), ("graph.commit".into(), json!({}))], "Rhodes, first, moves down");
    let mut back = moved.clone();
    back["parts"][0]["chain"] = json!([2, 1]);
    changed(&mut f, &back, &mut saw);
    assert_eq!(tiles(&ui), ["PART", "Chorus", "Rhodes", "Send to Reverb", "+ Add"]);
    assert_eq!(at(&ui).2, "Rhodes");
    // A grayed Move sends nothing; the send never moves.
    saw.clear();
    tap_more(&ui, &mut f, "Move down");
    tap(&ui, 3);
    serve(&mut f, &back, &mut saw);
    assert_eq!(moves_shown(&ui), [("Move up".to_string(), false), ("Move down".into(), false)], "a send never moves");
    tap_more(&ui, &mut f, "Move up");
    serve(&mut f, &back, &mut saw);
    assert_eq!(sent(&saw), [], "nothing sent");
}

// The Sidechain action (#830): a plugin with a side audio input has it on the bar, and its menu names what feeds that
// input: None, the device's inputs (a pair, or one jack of it) and the other parts before their faders, never what the
// plugin itself feeds. The choice is user wires, the old ones out first, one commit. By the dial through More at the
// keyboard's size, then by touch.
#[test]
fn part_edit_chooses_a_sidechain_by_the_dial_and_touch() {
    let mut graph = super::part::part_graph();
    graph["nodes"][1]["audioInputs"] = json!([{"id": 0, "name": "Carrier", "channels": 2, "flags": 1}, {"id": 1, "name": "Modulator", "channels": 2, "flags": 0}]);
    for (node, channels) in [(0, 2), (1, 2), (2, 2), (3, 1)] {
        graph["nodes"][node]["audioOutputs"] = json!([{"id": 0, "channels": channels, "flags": 1}]);
    }
    graph["audioInputs"] = json!([{"id": 0, "name": "A/D in", "channels": 2, "flags": 0}]);
    let part = |id: u64, part: u64, from: u64, to: u64, fader: bool| json!({"id": id, "kind": "audio", "owner": "part", "part": part, "from": from, "to": to, "fromPort": 0, "toPort": 0, "channels": [], "fader": fader, "connected": true});
    // Keys: Chorus, Rhodes, out, and sent to Reverb (Hall); Low goes out from Bass.
    graph["wires"] = json!([part(1, 10, 2, 1, false), part(2, 10, 1, 0xFFFF_FFFFu64, true), part(3, 10, 1, 3, false), part(4, 11, 4, 0xFFFF_FFFFu64, true), part(5, 12, 3, 0xFFFF_FFFFu64, true)]);
    let mut f = super::bar::play_on_the_shell("part-edit-sidechain", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    let has = |ui: &Shell| ui.global::<Bar>().get_actions().iter().any(|a| a.label == "Sidechain");
    let ticks = |ui: &Shell| ui.global::<crate::MenuState>().get_rows().iter().map(|r| (r.label.to_string(), r.tick == 1)).collect::<Vec<_>>();
    let row = |label: &str, on: bool| (label.to_string(), on);
    let sent = |saw: &[(String, serde_json::Value)]| -> Vec<(String, serde_json::Value)> { saw.iter().filter(|(m, _)| m.starts_with("wires.") && m != "wires.meters" || m == "graph.commit").cloned().collect() };
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    assert!(!has(&ui), "PART has no side input");
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 2 });
    assert_eq!((at(&ui).2.as_str(), has(&ui)), ("Rhodes", false));
    shell::act(Action::Move { pane: None, by: -1 });
    assert_eq!((at(&ui).2.as_str(), has(&ui)), ("Chorus", true));
    f.screen.resize(1280, 720);
    f.screen.set_scale(1.55);
    f.screen.frame();
    f.screen.frame();
    shell::act(Action::Move { pane: Some(2), by: 1 });
    shell::act(Action::Move { pane: None, by: 5 }); // past Home, the open apps and the shortcuts
    assert!(ui.global::<Bar>().get_more_cursor());
    shell::act(Action::Confirm(None));
    f.screen.frame();
    while menu_rows(&ui).iter().find(|r| r.2).map(|r| r.0.as_str()) != Some("Sidechain") {
        shell::act(Action::Move { pane: None, by: 1 });
    }
    shell::act(Action::Confirm(None));
    f.screen.frame();
    // Reverb is not there: Chorus feeds it (through Rhodes and the send), so it would be a loop.
    assert_eq!(ticks(&ui), [row("None", true), row("A/D in", false), row("A/D in 1", false), row("A/D in 2", false), row("Low", false)]);
    png(&f.screen, "part-edit-sidechain-fantom");
    saw.clear();
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    serve(&mut f, &graph, &mut saw);
    assert_eq!(sent(&saw), [("wires.connect".to_string(), json!({"kind": "audio", "from": 0xFFFF_FFFEu32, "to": 2, "fromPort": 0, "toPort": 1})), ("graph.commit".into(), json!({}))]);
    // The engine's graph with the wire: the input is ticked; choosing it again sends nothing; Low by touch takes its place.
    let changed = |f: &mut Fixture, g: &serde_json::Value, saw: &mut Vec<(String, serde_json::Value)>| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
        serve(f, g, saw);
    };
    let tap_sidechain = |ui: &Shell, f: &mut Fixture, choice: Option<&str>| {
        ui.global::<Bar>().invoke_more_tapped();
        f.screen.frame();
        while menu_rows(ui).iter().find(|r| r.2).map(|r| r.0.as_str()) != Some("Sidechain") {
            shell::act(Action::Move { pane: None, by: 1 });
        }
        shell::act(Action::Confirm(None));
        f.screen.frame();
        if let Some(choice) = choice {
            let at = menu_rows(ui).iter().position(|r| r.0 == choice).unwrap() as i32;
            ui.global::<crate::MenuState>().invoke_tapped(at);
        }
    };
    let with = |wire: serde_json::Value| {
        let mut g = graph.clone();
        g["wires"].as_array_mut().unwrap().push(wire);
        g
    };
    let wired = with(json!({"id": 9, "kind": "audio", "owner": "user", "from": 0xFFFF_FFFEu32, "to": 2, "fromPort": 0, "toPort": 1, "channels": [], "fader": false, "connected": true}));
    changed(&mut f, &wired, &mut saw);
    saw.clear();
    tap_sidechain(&ui, &mut f, None);
    assert_eq!(ticks(&ui)[..2], [row("None", false), row("A/D in", true)]);
    ui.global::<crate::MenuState>().invoke_tapped(1);
    serve(&mut f, &wired, &mut saw);
    assert_eq!(sent(&saw), [], "what it has already changes nothing");
    tap_sidechain(&ui, &mut f, Some("Low"));
    serve(&mut f, &wired, &mut saw);
    let low = ("wires.connect".to_string(), json!({"kind": "audio", "from": 4, "to": 2, "fromPort": 0, "toPort": 1}));
    assert_eq!(sent(&saw), [("wires.disconnect".to_string(), json!({"wire": 9})), low, ("graph.commit".into(), json!({}))]);
    // One jack of the pair goes to both sides of the plugin.
    saw.clear();
    tap_sidechain(&ui, &mut f, Some("A/D in 2"));
    serve(&mut f, &wired, &mut saw);
    assert_eq!(sent(&saw)[1].1["channels"], json!([[1, 0], [1, 1]]));
    // A Performance from a device with an input this one lacks: said, and None takes it out.
    let mut elsewhere = with(json!({"id": 9, "kind": "audio", "owner": "user", "from": 0xFFFF_FFFEu32, "to": 2, "fromPort": 3, "toPort": 1, "channels": [], "fader": false, "connected": false}));
    elsewhere["audioInputs"] = json!([]);
    changed(&mut f, &elsewhere, &mut saw);
    saw.clear();
    tap_sidechain(&ui, &mut f, None);
    assert_eq!(ticks(&ui), [row("None", false), row("An audio input that is not there", true), row("Low", false)]);
    ui.global::<crate::MenuState>().invoke_tapped(0);
    serve(&mut f, &elsewhere, &mut saw);
    assert_eq!(sent(&saw), [("wires.disconnect".to_string(), json!({"wire": 9})), ("graph.commit".into(), json!({}))]);
}

// A plugin that does not play (#531, owner 2026-12-05): bypassed draws a hollow ring with the signal line through
// it, the tile dimmed and "Bypassed · passes through" at the top of its pane; silent off draws a red square, the
// tile outlined in the danger color and "Off · silent". `graph.get`'s `offMode` says which (#477); an engine
// without that field (main) says only `enabled`, and every off plugin is drawn bypassed.
#[test]
fn part_edit_off_looks_by_the_dial_and_touch() {
    let mut graph = super::part::part_graph();
    graph["nodes"][1]["offMode"] = json!("bypassTrails"); // Chorus, off in the series chain
    graph["nodes"][2]["enabled"] = json!(false);
    graph["nodes"][2]["offMode"] = json!("silent"); // Hall, off and silent
    graph["parts"][0]["chain"] = json!([2, 1, 3]);
    let mut f = super::bar::play_on_the_shell("part-edit-off", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    f.screen.resize(1280, 720);
    f.screen.set_scale(1.55);
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    let looks = |ui: &Shell| -> Vec<i32> { ui.global::<EditState>().get_tiles().iter().map(|t| t.look).collect() };
    let note = |ui: &Shell| -> (String, bool) { (ui.global::<EditState>().get_off_note().to_string(), ui.global::<EditState>().get_off_red()) };
    assert_eq!(looks(&ui), [0, 1, 0, 2, 0, 0], "PART, Chorus bypassed, Rhodes, Hall silent, the send, + Add");
    // The chosen plugin's state at the top of its pane.
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 1 });
    assert_eq!(note(&ui), ("Bypassed · passes through".to_string(), false));
    f.screen.frame();
    f.screen.frame();
    png(&f.screen, "part-edit-off-fantom-bypassed");
    // Silent off: the red square and outline on the tile, the words in the pane.
    shell::act(Action::Move { pane: None, by: 2 });
    assert_eq!(at(&ui).2, "Hall");
    assert_eq!(note(&ui), ("Off · silent".to_string(), true));
    f.screen.frame();
    f.screen.frame();
    png(&f.screen, "part-edit-off-fantom-silent");
    // By touch: a tap on Hall shows it silent off.
    tap(&ui, 3);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(at(&ui).2, "Hall");
    assert_eq!(note(&ui), ("Off · silent".to_string(), true));
    // Main's engine (no offMode): both off plugins are drawn bypassed, what it can tell.
    let mut old = graph.clone();
    old["nodes"][1].as_object_mut().unwrap().remove("offMode");
    old["nodes"][2].as_object_mut().unwrap().remove("offMode");
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
    f.pump();
    serve(&mut f, &old, &mut saw);
    assert_eq!(looks(&ui), [0, 1, 0, 1, 0, 0], "without offMode, both are bypassed");
    assert_eq!(note(&ui), ("Bypassed · passes through".to_string(), false));
}

// Part Edit's tiles show the part's meters as level bars (#531, owner 2026-12-13): one per channel of its sound,
// on the tiles that carry audio; a MIDI effect's tile has none. The meters are `parts.meters`, the answer the
// Parts list asks, which the shell asks here too.
#[test]
fn part_edit_tiles_show_the_parts_meters_one_bar_per_channel() {
    let mut graph = super::part::part_graph();
    // An Arp before the instrument: a note effect, carrying no audio to meter.
    graph["nodes"].as_array_mut().unwrap().push(json!({"id": 9, "name": "Arp", "plugin": {"name": "Arp"}, "audioInputs": [], "audioOutputs": [], "noteInputs": 1, "noteOutputs": 1, "enabled": true}));
    graph["parts"][0]["chain"] = json!([9, 2, 1]);
    let mut f = super::bar::play_on_the_shell("part-edit-meters", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    quiet(&mut f, &graph);
    let ui = f.screen.ui.clone_strong();
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    quiet(&mut f, &graph);
    assert_eq!(ui.get_screen(), 7, "the part opens Part Edit on its PART page");
    let bars = |ui: &Shell| -> Vec<(String, Vec<f32>)> { ui.global::<EditState>().get_tiles().iter().map(|t| (t.name.to_string(), t.peaks.iter().collect())).collect() };
    // Two channels: two bars on every tile that carries audio, at the meter's values; none on the Arp's.
    assert!(meters(&mut f, &graph, json!([0.5, 0.25])), "Part Edit asks the meters");
    quiet(&mut f, &graph);
    let stereo = vec![crate::mixer::meter(0.5), crate::mixer::meter(0.25)];
    assert_eq!(bars(&ui), [
        ("PART".to_string(), stereo.clone()),
        ("Arp".to_string(), vec![]),
        ("Chorus".to_string(), stereo.clone()),
        ("Rhodes".to_string(), stereo.clone()),
        ("Send to Reverb".to_string(), stereo.clone()),
        ("+ Add".to_string(), vec![]),
    ], "a bar per channel, none on the MIDI effect");
    // One channel: one bar.
    assert!(meters(&mut f, &graph, json!([0.5])), "the meters are asked again");
    quiet(&mut f, &graph);
    assert_eq!(bars(&ui)[0].1, vec![crate::mixer::meter(0.5)], "a mono part has one bar");
    // The bars are drawn: the meter's green at the foot of a tile that carries audio, none on the Arp's.
    assert!(meters(&mut f, &graph, json!([0.5, 0.25])));
    f.screen.frame();
    f.screen.frame();
    let t = ui.global::<crate::Theme>();
    let (margin, touch, pad) = (t.get_margin(), t.get_touch(), t.get_pad_tight());
    let top = ui.get_content_top();
    let green = |i: usize| {
        let y = (top + margin + i as f32 * (touch + pad)) as usize;
        let (x0, x1) = (margin as usize, ui.get_edit_column_w() as usize);
        let (y0, y1) = ((y + (touch - pad - 5.) as usize), (y + (touch - pad) as usize));
        let c = t.get_positive();
        (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| {
            let p = f.screen.pixels[y * f.screen.w + x];
            (p.r, p.g, p.b) == (c.red(), c.green(), c.blue())
        }).count()
    };
    assert!(green(3) > 50, "Rhodes' tile draws its level bars: {} green pixels", green(3));
    assert_eq!(green(1), 0, "the Arp's tile, carrying no audio, draws none");
    // Each bar fills from its left end (#898), not from the middle of its track: the first green pixel is where the track starts.
    let start = margin + t.get_stripe() + pad;
    let y0 = (top + margin + 3. * (touch + pad) + touch - pad - 5.) as usize;
    let c = t.get_positive();
    let first = (y0..y0 + 5).flat_map(|y| (0..ui.get_edit_column_w() as usize).map(move |x| (x, y))).filter(|&(x, y)| {
        let p = f.screen.pixels[y * f.screen.w + x];
        (p.r, p.g, p.b) == (c.red(), c.green(), c.blue())
    }).map(|(x, _)| x).min().unwrap();
    assert!((first as f32 - start).abs() <= 2., "the bar starts at {first}, its track at {start}");
    // The stripe down the tiles' left edge, in each kind's color (Theme.kind-color): the instrument's accent on
    // Rhodes, none of it on the Arp (notes and the rest).
    let edge = |i: usize| {
        let y = (top + margin + i as f32 * (touch + pad)) as usize;
        let c = t.get_accent();
        (y..y + touch as usize).filter(|&y| {
            let p = f.screen.pixels[y * f.screen.w + (margin + 2.) as usize];
            (p.r, p.g, p.b) == (c.red(), c.green(), c.blue())
        }).count()
    };
    assert!(edge(3) > 20, "the instrument tile's stripe is the instrument color: {} pixels", edge(3));
    assert_eq!(edge(1), 0, "the Arp's stripe is not");
    // The picture at the FANTOM's size and scale, for a look by eye.
    f.screen.resize(1280, 720);
    f.screen.set_scale(1.55);
    f.screen.frame();
    f.screen.frame();
    png(&f.screen, "part-edit-meters-fantom");
    // Hidden, the bars cost nothing: Home draws no meters, so they are not asked.
    ui.global::<crate::Bar>().invoke_home();
    quiet(&mut f, &graph);
    assert_ne!(ui.get_screen(), 7, "Home leaves Part Edit");
    assert!(!meters(&mut f, &graph, json!([0.5, 0.25])), "the meters stop once Part Edit is hidden");
}

// The measurement probe's `edit:<plugin>` (#734): with no one at the keys, Part Edit opens on the first part whose chain
// holds that plugin, its page in the pane, and is opened again after it is left; a plugin no part holds opens nothing.
#[test]
fn the_probe_opens_part_edit_on_a_plugins_page() {
    let mut graph = super::part::part_graph();
    graph["nodes"][0]["plugin"]["id"] = json!("org.example.rhodes");
    let mut f = super::bar::play_on_the_shell("part-edit-probe", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    quiet(&mut f, &graph);
    let ui = f.screen.ui.clone_strong();
    assert_eq!(shell::probe_edit("org.example.absent", None), None);
    assert_eq!(ui.get_screen(), 3, "Play stays");
    assert_eq!(shell::probe_edit("org.example.rhodes", None), None, "opening");
    quiet(&mut f, &graph);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", false));
    assert_eq!(shell::probe_edit("org.example.rhodes", None), Some(1), "open on its node");
    // Left for Play, it opens again.
    shell::act(Action::Cancel(None));
    shell::act(Action::Cancel(None));
    assert_eq!(ui.get_screen(), 3);
    shell::probe_edit("org.example.rhodes", None);
    quiet(&mut f, &graph);
    assert_eq!(at(&ui), s(7, "Part 1 · Keys › Rhodes", "Rhodes", false));
}

/// Part Edit at the keyboard's size on a part with `effects` effects before its instrument, the dial in the column.
pub(super) fn long_chain(name: &str, effects: usize) -> (Fixture, serde_json::Value) {
    let mut graph = super::part::part_graph();
    let nodes = graph["nodes"].as_array_mut().unwrap();
    nodes.extend((0..effects).map(|i| json!({"id": 100 + i, "name": format!("Effect {i}"), "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}]})));
    graph["parts"][0]["chain"] = (0..effects).map(|i| json!(100 + i)).chain([json!(1)]).collect();
    let mut f = super::bar::play_on_the_shell(name, json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    f.screen.resize(1280, 720);
    f.screen.set_scale(1.55);
    quiet(&mut f, &graph);
    f.screen.ui.global::<crate::PlayState>().invoke_part_tapped(0);
    quiet(&mut f, &graph);
    f.screen.frame();
    shell::act(Action::Cancel(None));
    settle(&mut f, &graph);
    (f, graph)
}

pub(super) fn settle(f: &mut Fixture, graph: &serde_json::Value) {
    quiet(f, graph);
    f.screen.frame();
    quiet(f, graph);
    f.screen.frame();
}

// The chain column (the sound block edit screen, #269) scrolls as the shared lists do: the bar shows only when the tiles
// are taller than the column; the dial keeps the chosen tile whole by the least scroll; a finger drag and the bar scroll
// by the pixel and choose nothing; a meter's tick leaves a scrolled view where it is; a tap chooses the tile under the
// finger; the dial brings the chosen tile back.
#[test]
fn part_edit_column_scrolls_by_the_dial_a_finger_and_the_bar() {
    let (mut f, graph) = long_chain("part-edit-scroll", 14);
    let ui = f.screen.ui.clone_strong();
    let e = ui.global::<EditState>();
    let t = ui.global::<crate::Theme>();
    let n = tiles(&ui).len() as i32;
    let view = e.get_rows_view();
    let end = n * 1000 - view;
    assert!(end > 3000 && end % 1000 != 0, "{n} tiles, well past a view of {view}");
    let (margin, touch, lane) = (t.get_margin(), t.get_touch(), t.get_scroll_lane());
    let pitch = touch + t.get_pad_tight();
    let top = ui.get_content_top() + margin;
    // The bar's thumb as drawn: its color at the lane's middle, `y` below the column's top.
    let bar_x = ui.get_edit_column_w() - margin - lane / 2.;
    let muted = t.get_muted();
    let thumb_at = |f: &Fixture, y: f32| {
        let p = f.screen.pixels[((top + y) * 1.55) as usize * f.screen.w + (bar_x * 1.55) as usize];
        (p.r, p.g, p.b) == (muted.red(), muted.green(), muted.blue())
    };
    let foot = view as f32 / 1000. * pitch - t.get_pad_tight() - 4.;
    assert_eq!(e.get_offset(), 0);
    assert!(thumb_at(&f, 4.) && !thumb_at(&f, foot), "the thumb is at the top of its track");
    png(&f.screen, "part-edit-scroll-top");

    // The dial: the least scroll that shows the tile whole, then the end, exactly.
    let whole = view / 1000;
    shell::act(Action::Move { pane: None, by: whole });
    settle(&mut f, &graph);
    assert_eq!((e.get_chosen(), e.get_offset()), (whole, (whole + 1) * 1000 - view), "scrolled by that tile's overflow");
    shell::act(Action::Move { pane: None, by: 1000 });
    settle(&mut f, &graph);
    assert_eq!((at(&ui).2.as_str(), e.get_offset()), ("+ Add", end), "the last tile whole at the foot");
    assert!(thumb_at(&f, foot) && !thumb_at(&f, 4.), "the thumb is at the foot");
    png(&f.screen, "part-edit-scroll-end");

    // A finger drag of three tiles down the column: the view follows it, less the threshold; nothing is chosen.
    let x = margin + 20.;
    let went = (3000. - t.get_scroll_drag_threshold() / pitch * 1000.) as i32;
    super::owner::finger_on(&ui, (x, top + 10.), (x, top + 10. + 3. * pitch), 60);
    assert!((e.get_offset() - (end - went)).abs() <= 60, "the finger took the view from {end} to {}, want -{went}", e.get_offset());
    assert_eq!(at(&ui).2, "+ Add", "a drag chooses nothing");
    // A meter's tick shows the column again, and the graph read again unchanged: the view stays.
    let held = e.get_offset();
    assert!(meters(&mut f, &graph, json!([0.5, 0.25])), "the meters run");
    assert!(e.get_tiles().row_data(0).is_some_and(|t| t.peaks.row_count() == 2), "the tick was drawn");
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
    f.pump();
    settle(&mut f, &graph);
    assert_eq!(e.get_offset(), held, "neither moves a view the finger left");
    // The dial, already on the last tile, brings it back into view.
    shell::act(Action::Move { pane: None, by: 1 });
    settle(&mut f, &graph);
    assert_eq!(e.get_offset(), end);

    // The bar: a tap on the track above the thumb is one view back; the thumb dragged to the top is the first tile.
    super::owner::finger_on(&ui, (bar_x, top + 2.), (bar_x, top + 2.), 0);
    assert_eq!(e.get_offset(), (end - view).max(0));
    let reach = foot * 2.;
    e.invoke_scrolled(end);
    super::owner::finger_on(&ui, (bar_x, top + foot), (bar_x, top + foot - reach), 30);
    assert_eq!((e.get_offset(), at(&ui).2.as_str()), (0, "+ Add"), "the thumb drags to the very top and chooses nothing");
    // Offsets past either end are held.
    e.invoke_scrolled(i32::MIN);
    assert_eq!(e.get_offset(), 0);
    e.invoke_scrolled(i32::MAX);
    assert_eq!(e.get_offset(), end);

    // A tap, on a view half a tile down: the tile under the finger; cut at the top, it comes whole into view.
    e.invoke_scrolled(2500);
    super::owner::finger_on(&ui, (x, top + 5.), (x, top + 5.), 0);
    settle(&mut f, &graph);
    assert_eq!((e.get_chosen(), at(&ui).2.as_str(), e.get_offset()), (2, "Effect 1", 2000));
    // A tap in the gap between two tiles (the two after the chosen one) is on neither.
    let gap = top + pitch + touch + t.get_pad_tight() / 2.;
    super::owner::finger_on(&ui, (x, gap), (x, gap), 0);
    assert_eq!(e.get_chosen(), 2);

    // A window that grows holds the whole chain: the view is at the top and no bar is drawn.
    f.screen.resize(1280, 2400);
    settle(&mut f, &graph);
    assert_eq!(e.get_offset(), 0);
    assert!(e.get_rows_view() > n * 1000 && !thumb_at(&f, 4.), "it all fits: no bar");
}

/// A fake engine for Reload fresh: a load gives every plugin a node 10 on, a node it has let go is refused, and a value set is
/// kept until the load.
struct Reloading {
    /// How much the nodes are up from `part_graph`'s.
    up: u64,
    /// The Performance's saved files have the Chorus.
    saved: bool,
    values: std::collections::HashMap<u64, f64>,
}

impl Reloading {
    fn graph(&self) -> serde_json::Value {
        let mut g = super::part::part_graph();
        for n in g["nodes"].as_array_mut().unwrap() {
            n["id"] = json!(n["id"].as_u64().unwrap() + self.up);
            n["parameterRevision"] = json!(self.up + 1);
        }
        for p in g["parts"].as_array_mut().unwrap() {
            for n in p["chain"].as_array_mut().unwrap() {
                *n = json!(n.as_u64().unwrap() + self.up);
            }
        }
        if self.up > 0 && !self.saved {
            g["nodes"].as_array_mut().unwrap().remove(1);
            g["parts"][0]["chain"].as_array_mut().unwrap().remove(0);
        }
        g
    }

    /// Answers until the shell is quiet; the methods asked.
    fn quiet(&mut self, f: &mut Fixture) -> Vec<String> {
        let mut asked = vec![];
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(100)) {
            let method = r["method"].as_str().unwrap_or_default().to_string();
            let p = &r["params"];
            let sent = p["values"].as_array().cloned().unwrap_or_default();
            let graph = self.graph();
            let gone = |v: &serde_json::Value| v["node"].is_u64() && !graph["nodes"].as_array().unwrap().iter().any(|n| n["id"] == v["node"]);
            let result = match method.as_str() {
                m if m.starts_with("params.") && (gone(p) || sent.iter().any(gone)) => {
                    f.reply(&r, json!({"error": {"code": -32005, "message": "no such graph node"}}));
                    asked.push(method);
                    continue;
                }
                "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": !self.values.is_empty()}),
                "performance.reload" => {
                    self.up += 10;
                    self.values.clear();
                    json!({"reloaded": true})
                }
                "params.list" => super::param_list::grouped(),
                "params.set" => {
                    self.values.extend(sent.iter().map(|v| (v["param"].as_u64().unwrap(), v["value"].as_f64().unwrap())));
                    json!({})
                }
                "params.get" => json!({"values": sent.iter().map(|v| json!({"node": v["node"], "param": v["param"], "value": self.values.get(&v["param"].as_u64().unwrap()).copied().unwrap_or(0.)})).collect::<Vec<_>>()}),
                _ => quiet_result(&r, &graph),
            };
            f.reply(&r, json!({"result": result}));
            asked.push(method);
        }
        std::thread::sleep(std::time::Duration::from_millis(30)); // shown a frame later
        f.screen.frame();
        asked
    }

    /// Part Edit on the Chorus, a value changed on its first page, then its Effects page shown and the switch there turned on.
    fn edited(name: &str, saved: bool) -> (Fixture, Reloading) {
        let mut e = Reloading { up: 0, saved, values: Default::default() };
        let mut f = super::bar::play_on_the_shell(name, json!({"id": "p1", "name": "Grand", "unsaved": false}), e.graph());
        e.quiet(&mut f);
        let ui = f.screen.ui.clone_strong();
        ui.global::<crate::PlayState>().invoke_part_tapped(0);
        e.quiet(&mut f);
        tap(&ui, 1);
        e.quiet(&mut f);
        let g = ui.global::<crate::GridState>();
        g.invoke_wheel(2, 1);
        e.quiet(&mut f);
        g.invoke_show_page(1);
        e.quiet(&mut f);
        g.invoke_wheel(0, 1);
        e.quiet(&mut f);
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
        e.quiet(&mut f);
        assert!(e.values.get(&3).is_some_and(|v| *v > 0.) && e.values.get(&11) == Some(&1.), "both were set: {:?}", e.values);
        assert_eq!(page(&ui), (1, vec![("Chorus".into(), 1., true), ("Mix".into(), 0., false)]));
        assert!(ui.global::<Bar>().get_edited());
        (f, e)
    }

    /// Reload fresh from the panel, its question answered.
    fn reload(&mut self, f: &mut Fixture) {
        let ui = f.screen.ui.clone_strong();
        f.navigation(json!({"reload": 1}));
        f.navigation(json!({"reload": 2}));
        self.quiet(f);
        ui.global::<crate::NoticeState>().invoke_tapped(0); // Reload
        assert!(self.quiet(f).iter().any(|m| m == "performance.reload"));
    }
}

/// The plugin page shown: its place, and each control's name, position and mark.
fn page(ui: &Shell) -> (i32, Vec<(String, f32, bool)>) {
    let g = ui.global::<crate::GridState>();
    (g.get_page(), g.get_tiles().iter().map(|t| (t.name.to_string(), t.norm, t.default)).collect())
}

// Reload fresh on a plugin's page (#927): every plugin has a new node, and the page goes on with it where it was, its values
// and marks the saved ones at once.
#[test]
fn reload_fresh_on_a_plugins_page_shows_the_saved_values_there() {
    let (mut f, mut e) = Reloading::edited("reload-params", true);
    let ui = f.screen.ui.clone_strong();
    let before = at(&ui);
    e.reload(&mut f);
    assert_eq!(at(&ui), before, "the same plugin, chosen in the column too");
    assert_eq!(page(&ui), (1, vec![("Chorus".into(), 0., false), ("Mix".into(), 0., false)]), "the same page, as saved");
    assert!(!ui.global::<Bar>().get_edited());
    assert_eq!(ui.global::<crate::GridState>().get_message(), "");
    // What is changed now goes to the new node: the engine refuses the old one.
    ui.global::<crate::GridState>().invoke_wheel(0, 1);
    e.quiet(&mut f);
    assert_eq!(e.values.get(&11), Some(&1.));
    // The other page was read again too: it shows the saved value before the engine answers what turning to it asks.
    ui.global::<crate::GridState>().invoke_show_page(0);
    assert_eq!(page(&ui).1[2], ("Detune".into(), 0., false));
}

// Reload fresh while another screen shows: the page is the reloaded plugin's when it is shown again.
#[test]
fn a_plugins_page_left_for_home_is_the_reloaded_ones_on_return() {
    let (mut f, mut e) = Reloading::edited("reload-params-home", true);
    let ui = f.screen.ui.clone_strong();
    let before = at(&ui);
    shell::go_in(0, shell::Screen::Home);
    e.quiet(&mut f);
    e.reload(&mut f);
    shell::go_in(0, shell::Screen::Params);
    e.quiet(&mut f);
    assert_eq!(at(&ui), before);
    assert_eq!(page(&ui), (1, vec![("Chorus".into(), 0., false), ("Mix".into(), 0., false)]));
}

// The plugin was never saved, so the reload has none: the page is not left on a plugin that is gone.
#[test]
fn reload_fresh_without_the_plugin_shows_the_part_page() {
    let (mut f, mut e) = Reloading::edited("reload-params-gone", false);
    let ui = f.screen.ui.clone_strong();
    e.reload(&mut f);
    assert_eq!((at(&ui).1, at(&ui).2), ("Part 1 · Keys".to_string(), "PART".to_string()));
}

// Remove (#1020): selecting a plugin in Part Edit offers Remove on the bar (and in More at keyboard size);
// activating it sends parts.removeNode + graph.remove (userWires: "reconnect") + graph.commit, then cleanly
// selects the next remaining plugin or falls back to PART when none remain.
#[test]
fn part_edit_removes_a_plugin_by_the_dial_and_touch() {
    let graph = super::part::part_graph();
    let mut f = super::bar::play_on_the_shell("part-edit-remove", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, &graph, &mut saw);
    let ui = f.screen.ui.clone_strong();
    let has_action = |ui: &Shell, label: &str| ui.global::<Bar>().get_actions().iter().any(|a| a.label == label);
    let removed_rpcs = |saw: &[(String, serde_json::Value)]| -> Vec<(String, serde_json::Value)> {
        saw.iter().filter(|(m, _)| matches!(m.as_str(), "parts.removeNode" | "graph.remove" | "graph.commit")).cloned().collect()
    };
    let changed = |f: &mut Fixture, g: &serde_json::Value, saw: &mut Vec<(String, serde_json::Value)>| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
        serve(f, g, saw);
    };

    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &graph, &mut saw);
    assert!(!has_action(&ui, "Remove"), "PART cannot be removed");

    // Select Chorus (node 2) via the column; Remove is offered on the bar.
    shell::act(Action::Cancel(None));
    shell::act(Action::Move { pane: None, by: 1 });
    serve(&mut f, &graph, &mut saw);
    assert_eq!(at(&ui).2, "Chorus");
    assert!(has_action(&ui, "Remove"), "Remove is offered for a plugin");

    // Activate Remove by direct touch tap on the top bar (removing Chorus -> selects Rhodes).
    assert!(!ui.global::<Bar>().get_more(), "bar is unfolded at desktop width");
    saw.clear();
    let idx = ui.global::<Bar>().get_actions().iter().position(|a| a.label == "Remove").expect("Remove on bar");
    ui.global::<Bar>().invoke_action(idx as i32);
    serve(&mut f, &graph, &mut saw);
    assert_eq!(
        removed_rpcs(&saw),
        [
            ("parts.removeNode".to_string(), json!({"part": 10, "node": 2})),
            ("graph.remove".to_string(), json!({"node": 2, "userWires": "reconnect"})),
            ("graph.commit".to_string(), json!({})),
        ],
        "Remove sends parts.removeNode, graph.remove (reconnect), graph.commit"
    );

    // Graph updates without Chorus: Rhodes (the next remaining plugin) is selected.
    let mut one_left = graph.clone();
    one_left["parts"][0]["chain"] = json!([1]);
    one_left["nodes"].as_array_mut().unwrap().retain(|n| n["id"] != 2);
    changed(&mut f, &one_left, &mut saw);
    assert_eq!(tiles(&ui), ["PART", "Rhodes", "Send to Reverb", "+ Add"]);
    assert_eq!(at(&ui).2, "Rhodes", "next remaining plugin selected after Remove");

    // Remove the last plugin (Rhodes, node 1) by hardware dial through More at keyboard size.
    f.screen.resize(1280, 720);
    f.screen.set_scale(1.55);
    f.screen.frame();
    f.screen.frame();
    assert!(ui.global::<Bar>().get_more(), "folded at keyboard size");
    ui.global::<Bar>().invoke_more_tapped();
    f.screen.frame();
    let mut steps = 0;
    while menu_rows(&ui).iter().find(|r| r.2).map(|r| r.0.as_str()) != Some("Remove") {
        shell::act(Action::Move { pane: None, by: 1 });
        f.screen.frame();
        steps += 1;
        assert!(steps < 30, "Remove should be reachable in More menu: {:?}", menu_rows(&ui));
    }
    saw.clear();
    shell::act(Action::Confirm(None));
    serve(&mut f, &one_left, &mut saw);
    assert_eq!(
        removed_rpcs(&saw),
        [
            ("parts.removeNode".to_string(), json!({"part": 10, "node": 1})),
            ("graph.remove".to_string(), json!({"node": 1, "userWires": "reconnect"})),
            ("graph.commit".to_string(), json!({})),
        ]
    );

    // Graph updates with no plugins left in Keys: PART is cleanly selected and Remove is gone.
    let mut empty = one_left.clone();
    empty["parts"][0]["chain"] = json!([]);
    empty["nodes"].as_array_mut().unwrap().retain(|n| n["id"] != 1);
    changed(&mut f, &empty, &mut saw);
    assert_eq!(tiles(&ui), ["PART", "Send to Reverb", "+ Add"]);
    assert_eq!((at(&ui).1, at(&ui).2), ("Part 1 · Keys".to_string(), "PART".to_string()));
    assert!(!has_action(&ui, "Remove"), "PART cannot be removed");
}

// Open plugin window (#1020): on desktop, selecting a plugin whose window.info reports available: true
// offers "Open plugin window" on the bar and activating it sends window.show; hidden when available: false
// or on a device profile.
#[test]
fn part_edit_opens_plugin_window_on_desktop_when_available() {
    let graph = super::part::part_graph();
    let info = json!({"id": "p1", "name": "Grand", "unsaved": false});
    let open_play = |name: &str, profile: Option<&str>| {
        let mut f = Fixture::on(name, profile);
        f.engine.answer();
        f.pump();
        f.screen.ui.global::<HomeState>().invoke_tapped(0);
        for _ in 0..19 {
            let request = f.engine.request();
            let result = match request["method"].as_str().unwrap() {
                "performance.info" => info.clone(),
                "graph.get" => graph.clone(),
                "library.query" => json!({"items": [], "total": 0}),
                "edit.history" => json!({"undo": "", "redo": ""}),
                _ => json!({}),
            };
            f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})));
            f.pump();
        }
        f
    };
    let serve_windows = |f: &mut Fixture, saw: &mut Vec<(String, serde_json::Value)>| {
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
            let method = r["method"].as_str().unwrap_or_default().to_string();
            saw.push((method.clone(), r["params"].clone()));
            let result = match method.as_str() {
                "window.info" => json!({"available": r["params"]["node"] == 2}),
                _ => quiet_result(&r, &graph),
            };
            f.reply(&r, json!({"result": result}));
        }
    };
    let has_action = |ui: &Shell, label: &str| ui.global::<Bar>().get_actions().iter().any(|a| a.label == label);

    // Desktop profile: Chorus (node 2) has available: true, Rhodes (node 1) has available: false.
    {
        let mut f = open_play("part-edit-window-desktop", None);
        let mut saw = Vec::new();
        serve_windows(&mut f, &mut saw);
        let ui = f.screen.ui.clone_strong();
        ui.global::<crate::PlayState>().invoke_part_tapped(0);
        serve_windows(&mut f, &mut saw);
        assert!(!has_action(&ui, "Open plugin window"), "PART has no plugin window");

        // Select Chorus (node 2): window.info -> available: true -> Open plugin window offered.
        tap(&ui, 1);
        serve_windows(&mut f, &mut saw);
        assert_eq!(at(&ui).2, "Chorus");
        assert!(has_action(&ui, "Open plugin window"), "Open plugin window offered on desktop when available: true");

        // Activate Open plugin window: sends window.show.
        saw.clear();
        let idx = ui.global::<Bar>().get_actions().iter().position(|a| a.label == "Open plugin window").unwrap();
        ui.global::<Bar>().invoke_action(idx as i32);
        serve_windows(&mut f, &mut saw);
        assert!(
            saw.iter().any(|(m, p)| m == "window.show" && *p == json!({"node": 2, "show": true, "title": "Chorus"})),
            "window.show sent for Chorus: {saw:?}"
        );

        // Select Rhodes (node 1): window.info -> available: false -> Open plugin window hidden.
        tap(&ui, 2);
        serve_windows(&mut f, &mut saw);
        assert_eq!(at(&ui).2, "Rhodes");
        assert!(!has_action(&ui, "Open plugin window"), "hidden when window.info reports available: false");
    }

    // Device profile: even when window.info reports available: true, Open plugin window is hidden.
    {
        let mut f = open_play("part-edit-window-device", Some("fantom-07"));
        let mut saw = Vec::new();
        serve_windows(&mut f, &mut saw);
        let ui = f.screen.ui.clone_strong();
        ui.global::<crate::PlayState>().invoke_part_tapped(0);
        serve_windows(&mut f, &mut saw);
        tap(&ui, 1);
        serve_windows(&mut f, &mut saw);
        assert_eq!(at(&ui).2, "Chorus");
        assert!(!has_action(&ui, "Open plugin window"), "never offered on a device profile");
    }
}
