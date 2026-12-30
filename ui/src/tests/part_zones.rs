// SPDX-License-Identifier: AGPL-3.0-or-later
//! A part's zones, learn and power in Part Edit (#531): a lane for each zone over the keyboard, an end learned from a
//! played key, a tapped key or the dial, "+ Add"'s Zone, the column's zone headers and side-by-side lanes, a power that
//! puts every plugin of the part to sleep, and Routing's Edit.

use super::*;
use crate::edit::{tiles, Column, Kind, Look};
use crate::{EditState, GridState};

type Sent = Vec<(String, serde_json::Value)>;

/// Keys (part 10) split at C4 between Rhodes, with its Chorus, and Strings, heard an octave down: its zones see each key
/// after the part's transpose, so the C4 played is their 48.
fn zoned() -> serde_json::Value {
    let mut g = super::part::part_graph();
    g["nodes"].as_array_mut().unwrap().push(json!({"id": 5, "name": "Strings", "plugin": {"name": "Strings"}, "audioInputs": [], "audioOutputs": [{"channels": 2}], "noteInputs": 1, "noteOutputs": 0, "enabled": true}));
    let lane = |keys: [i64; 2], chain: serde_json::Value| json!({"chain": chain, "level": 0.9, "pan": 0.1, "mute": false, "solo": false, "zones": [{"keys": keys, "velocities": [0, 1], "channels": 65535, "transpose": 0, "curve": 1, "fixedVelocity": 0}]});
    g["parts"][0]["chain"] = json!([{"split": 5}]);
    g["parts"][0]["splits"] = json!([{"id": 5, "kind": "copy", "lanes": [lane([0, 47], json!([1, 2])), lane([48, 127], json!([5]))]}]);
    g["parts"][0]["input"]["zones"][0]["keys"] = json!([0, 127]);
    g
}

fn serve(f: &mut Fixture, graph: &serde_json::Value, held: &[u8], saw: &mut Sent) {
    let start = saw.len();
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
        assert!(saw.len() - start < 300, "the shell asks without end");
        let method = r["method"].as_str().unwrap_or_default().to_string();
        saw.push((method.clone(), r["params"].clone()));
        let result = match method.as_str() {
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "graph.get" => graph.clone(),
            "graph.add" => json!({"node": 50}),
            "parts.addSplit" => json!({"split": 9}),
            "parts.addLane" => json!({"lane": 2}),
            "edit.history" => json!({"undo": "", "redo": ""}),
            "params.list" => super::pages::param_list(),
            "params.get" => json!({"values": []}),
            "params.text" => json!({"text": "t"}),
            "window.info" => json!({"available": false}),
            "session.status" => json!({"midiInputs": [], "midiOutputs": [], "failures": [], "heldNotes": [{"source": 3, "keys": held}]}),
            "harmony.get" => json!({"key": {"root": 0, "scale": [0, 2, 4, 5, 7, 9, 11], "name": "Major"}, "parts": [], "scales": ["Major", "Minor"]}),
            "parts.meters" | "wires.meters" => json!({"meters": []}),
            "library.query" => json!({"items": [], "total": 0}),
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
}

fn open(name: &str, graph: &serde_json::Value) -> (Fixture, Shell, Sent) {
    let mut f = super::bar::play_on_the_shell(name, json!({"id": "p1", "name": "Grand", "unsaved": false}), graph.clone());
    let mut saw = Vec::new();
    serve(&mut f, graph, &[], &mut saw);
    let ui = f.screen.ui.clone_strong();
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, graph, &[], &mut saw);
    f.screen.frame();
    (f, ui, saw)
}

fn names(ui: &Shell) -> Vec<String> {
    ui.global::<GridState>().get_tiles().iter().map(|t| t.name.to_string()).collect()
}

fn tile(ui: &Shell, name: &str) -> (i32, crate::GridTile) {
    ui.global::<GridState>().get_tiles().iter().enumerate().find(|(_, t)| t.name == name).map(|(i, t)| (i as i32, t)).unwrap_or_else(|| panic!("no tile {name}: {:?}", names(ui)))
}

/// The dial moved until it is on the tile `name`, then pressed.
fn press(ui: &Shell, name: &str) {
    for _ in 0..60 {
        if tile(ui, name).1.cursor {
            break;
        }
        shell::act(Action::Move { pane: None, by: 1 });
    }
    assert!(tile(ui, name).1.cursor, "the dial reaches {name}");
    shell::act(Action::Confirm(None));
}

/// What was sent since `from` that edits, the commits left out.
fn edits(saw: &Sent, from: usize) -> Sent {
    saw[from..].iter().filter(|(m, _)| m.starts_with("parts.") && m != "parts.meters" || m == "graph.enable" || m == "graph.remove").cloned().collect()
}

/// Lets the learn timer ask what is held, and answers it.
fn play(f: &mut Fixture, graph: &serde_json::Value, held: &[u8], saw: &mut Sent) {
    std::thread::sleep(std::time::Duration::from_millis(40));
    slint::platform::update_timers_and_animations();
    serve(f, graph, held, saw);
}

// One lane for each zone, over the keyboard, named by its number and instrument and reading the keys as they are played,
// with a learn button at each end; an end or a velocity set goes to that lane alone, whole. The part's own Range is not
// there while it limits nothing, and stays once it did.
#[test]
fn each_zone_has_its_lane_over_the_keyboard() {
    let graph = zoned();
    let (mut f, ui, mut saw) = open("zones-page", &graph);
    let shown = names(&ui);
    for name in ["1 Rhodes", "2 Strings", "Keyboard", "1 Velocity", "2 Velocity"] {
        assert!(shown.iter().any(|n| n == name), "{name}: {shown:?}");
    }
    assert!(!shown.iter().any(|n| n == "Range" || n == "3 Zone" || n == "Zone 3" || n == "Velocity"), "{shown:?}");
    assert_eq!((tile(&ui, "1 Rhodes").1.value.as_str(), tile(&ui, "2 Strings").1.value.as_str()), ("C-1–B3", "C4–G9"), "as played, before the part's transpose");
    // The keyboard is right under the last lane: the rows of the zones the part does not have take no room.
    let (lane, keys) = (tile(&ui, "2 Strings").1, tile(&ui, "Keyboard").1);
    assert!(keys.y - (lane.y + lane.h) < 12., "{} to {}", lane.y + lane.h, keys.y);
    assert_eq!(shown.iter().filter(|n| n.starts_with("Learn ")).count(), 4, "one at each end");
    // Strings' low end dragged down a semitone: its own lane, whole, 47 as it sees the B3 played.
    let from = saw.len();
    let g = ui.global::<GridState>();
    let at = tile(&ui, "2 Strings").0;
    g.invoke_grab(at, 0);
    g.invoke_drag(at, 0, 59. / 127.);
    g.invoke_release(at);
    f.screen.frame();
    serve(&mut f, &graph, &[], &mut saw);
    let sent = edits(&saw, from);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!((sent[0].0.as_str(), &sent[0].1["split"], &sent[0].1["lane"], &sent[0].1["level"], &sent[0].1["pan"]), ("parts.lane", &json!(5), &json!(1), &json!(0.9), &json!(0.1)));
    assert_eq!(sent[0].1["zones"][0]["keys"], json!([47, 127]));
    // On the model: a velocity goes to its lane; the part's own range comes back once it limits, and stays when widened.
    let mut part = super::part::part_screen(&graph, 10);
    let value = |part: &crate::part::Screen, id: u32| part.page().1.into_iter().find(|v| v.0 == id).map(|v| v.1).unwrap();
    let _ = part.page_set(&[(112, 64.)]);
    assert_eq!(part.out[0].2["zones"][0]["velocities"], json!([64. / 127., 1]));
    assert_eq!((part.out[0].2["lane"].as_u64(), value(&part, 112)), (Some(0), 64.));
    assert_eq!(value(&part, 95), 0.);
    let mut limited = graph.clone();
    limited["parts"][0]["input"]["zones"][0]["keys"] = json!([36, 96]);
    part.graph(&limited);
    assert_eq!(value(&part, 95), 1.);
    part.graph(&graph);
    assert_eq!(value(&part, 95), 1., "kept while the part is open");
}

// Learn by the dial and buttons: a press on an end's button lights it and marks that end; Cancel leaves it; the dial moves
// the key lit on the keyboard and a press sets it; a key played sets it, but not one held when learning began.
#[test]
fn an_end_is_learned_by_the_dial_and_by_a_played_key() {
    let graph = zoned();
    let (mut f, ui, mut saw) = open("zones-learn", &graph);
    let button = "Learn 2 Strings";
    let armed = |ui: &Shell| (tile(ui, button).1.on, tile(ui, "2 Strings").1.editing, tile(ui, "2 Strings").1.part, tile(ui, "Keyboard").1.chosen);
    assert_eq!(armed(&ui), (false, false, 0, -1));
    press(&ui, button);
    assert_eq!(armed(&ui), (true, true, 0, 60));
    assert_eq!(tile(&ui, "Keyboard").1.value.as_str(), "C4");
    let from = saw.len();
    shell::act(Action::Move { pane: None, by: 2 });
    shell::act(Action::Cancel(None));
    assert_eq!(armed(&ui), (false, false, 0, -1), "Cancel lets go");
    assert!(edits(&saw, from).is_empty());
    assert!(ui.global::<EditState>().get_column_focus(), "and is Back, as from any value being changed");
    shell::act(Action::Confirm(None));
    press(&ui, button);
    shell::act(Action::Move { pane: None, by: -3 });
    assert_eq!(tile(&ui, "Keyboard").1.chosen, 57);
    assert_eq!(tile(&ui, "2 Strings").1.value.as_str(), "C4–G9", "nothing set until the press");
    shell::act(Action::Confirm(None));
    serve(&mut f, &graph, &[], &mut saw);
    let sent = edits(&saw, from);
    assert_eq!((sent.len(), &sent[0].1["zones"][0]["keys"]), (1, &json!([45, 127])), "A3 played: {sent:?}");
    assert!(!armed(&ui).0, "learning is over");
    // Played: E3 is down already, so it is no choice; D3 is.
    press(&ui, button);
    let from = saw.len();
    play(&mut f, &graph, &[52], &mut saw);
    play(&mut f, &graph, &[52], &mut saw);
    assert!(armed(&ui).0 && edits(&saw, from).is_empty(), "a key held at the start is not played");
    play(&mut f, &graph, &[50, 52], &mut saw);
    let sent = edits(&saw, from);
    assert_eq!((sent.len(), &sent[0].1["zones"][0]["keys"]), (1, &json!([38, 127])), "{sent:?}");
    assert!(!armed(&ui).0);
    // Learning over, the held keys are asked no more, and playing sets nothing.
    play(&mut f, &graph, &[], &mut saw);
    let from = saw.len();
    play(&mut f, &graph, &[70], &mut saw);
    assert!(!saw[from..].iter().any(|(m, _)| m == "session.status" || m == "parts.lane"), "{:?}", &saw[from..]);
}

// Learn by touch, on a part with one range: a tap on the high end's button, then on a key; a key under the low end takes
// both ends there. A second tap on the button lets go, and a tap on the keyboard sets nothing then.
#[test]
fn an_end_is_learned_by_a_tapped_key() {
    let graph = super::part::part_graph();
    let (mut f, ui, mut saw) = open("range-learn", &graph);
    let g = ui.global::<GridState>();
    let tints = |ui: &Shell| ui.global::<GridState>().get_key_tints().iter().collect::<Vec<_>>();
    assert_eq!((tints(&ui)[35], tints(&ui)[36], tints(&ui)[96], tints(&ui)[97]), (0, 2, 2, 0), "the range on the keyboard");
    let high = tile(&ui, "Learn Highest key").0;
    let keys = tile(&ui, "Keyboard").0;
    let mut tap = |k: i32, f: &mut Fixture| {
        let from = saw.len();
        g.invoke_tap(high, -1);
        g.invoke_tap(keys, k);
        serve(f, &graph, &[], &mut saw);
        edits(&saw, from).last().unwrap().1["input"]["zones"][0]["keys"].clone()
    };
    assert_eq!(tap(84, &mut f), json!([36, 84]));
    assert_eq!(tap(30, &mut f), json!([30, 30]));
    let from = saw.len();
    g.invoke_tap(high, -1);
    assert!(tile(&ui, "Learn Highest key").1.on);
    g.invoke_tap(high, -1);
    assert!(!tile(&ui, "Learn Highest key").1.on);
    g.invoke_tap(keys, 60);
    serve(&mut f, &graph, &[], &mut saw);
    assert!(edits(&saw, from).is_empty());
}

// The part's power puts every plugin of it to sleep, in one undo step, and wakes the ones that played: one already off
// stays off. With nothing remembered (the app restarted) all wake. PART's tile says so.
#[test]
fn power_is_the_whole_parts() {
    let mut graph = zoned();
    let mut part = super::part::part_screen(&graph, 10);
    let power = |part: &mut crate::part::Screen, on: f64| -> Vec<(&'static str, serde_json::Value)> {
        part.out.clear();
        let _ = part.page_set(&[(2, on)]);
        std::mem::take(&mut part.out).into_iter().map(|(_, m, p)| (m, p)).collect()
    };
    let enable = |node: u64, on: bool| ("graph.enable", json!({"node": node, "enabled": on}));
    let commit = ("graph.commit", json!({}));
    // Chorus (2) is off already.
    assert_eq!(power(&mut part, 0.), [enable(1, false), enable(5, false), commit.clone()]);
    for n in [0, 4] {
        graph["nodes"][n]["enabled"] = json!(false);
    }
    part.graph(&graph);
    assert_eq!(power(&mut part, 1.), [enable(1, true), enable(5, true), commit.clone()]);
    let mut fresh = super::part::part_screen(&graph, 10);
    assert_eq!(power(&mut fresh, 1.), [enable(1, true), enable(2, true), enable(5, true), commit]);
    // The column.
    let mut c = Column::default();
    c.open(10, &graph, None);
    assert_eq!((c.tiles[0].look, c.off_note()), (Look::Asleep, ("Off · plugins asleep", false)));
    graph["nodes"][4]["enabled"] = json!(true);
    c.open(10, &graph, None);
    assert_eq!(c.tiles[0].look, Look::Plays, "one plugin on: the part is");
}

// The column: a header over each zone's plugins, which the dial passes; the two lanes of a split after an instrument side
// by side; one zone alone has no header.
#[test]
fn the_column_shows_zone_headers_and_lanes_side_by_side() {
    let mut graph = zoned();
    let list = |g: &serde_json::Value| tiles(g, 10).into_iter().map(|t| (t.name, t.kind, t.row, t.x)).collect::<Vec<_>>();
    let t = |name: &str, kind: Kind, row: usize, x: f32| (name.to_string(), kind, row, x);
    assert_eq!(
        list(&graph),
        [t("PART", Kind::Part, 0, 0.), t("1 Rhodes", Kind::Zone, 1, 0.), t("Rhodes", Kind::Instrument, 2, 0.), t("Chorus", Kind::Effect, 3, 0.), t("2 Strings", Kind::Zone, 4, 0.), t("Strings", Kind::Instrument, 5, 0.), t("Send to Reverb", Kind::Send, 6, 0.), t("+ Add", Kind::Add, 7, 0.)]
    );
    let mut c = Column::default();
    c.open(10, &graph, None);
    let mut walked = vec![];
    while c.step(1) {
        walked.push(c.chosen().unwrap().name.clone());
    }
    assert_eq!(walked, ["Rhodes", "Chorus", "Strings", "Send to Reverb", "+ Add"]);
    while c.step(-1) {}
    assert_eq!(c.at, 0);
    // An effect's split after the instrument: Chorus beside Hall, then the send under both.
    graph["parts"][0]["chain"] = json!([1, {"split": 5}]);
    graph["parts"][0]["splits"][0]["lanes"][0]["chain"] = json!([2]);
    graph["parts"][0]["splits"][0]["lanes"][1]["chain"] = json!([3]);
    assert_eq!(list(&graph)[1..5], [t("Rhodes", Kind::Instrument, 1, 0.), t("Chorus", Kind::Effect, 2, 0.), t("Hall", Kind::Effect, 2, 0.5), t("Send to Reverb", Kind::Send, 3, 0.)]);
    // One zone.
    graph = zoned();
    graph["parts"][0]["splits"][0]["lanes"].as_array_mut().unwrap().pop();
    assert!(!tiles(&graph, 10).iter().any(|t| t.kind == Kind::Zone));
}

// A tap finds its tile by row and place across: each of two lanes side by side, and nothing on a zone's header.
#[test]
fn a_tap_reaches_each_lane_and_not_a_header() {
    let tap = |ui: &Shell, row: f32, x: f32| {
        let t = ui.global::<crate::Theme>();
        let (m, pitch) = (t.get_margin(), t.get_touch() + t.get_pad_tight());
        let at = (m + (ui.get_edit_column_w() - 2. * m) * x, ui.get_content_top() + m + row * pitch + 5.);
        super::owner::finger_on(ui, at, at, 0);
        let e = ui.global::<EditState>();
        e.get_tiles().row_data(e.get_chosen() as usize).unwrap().name.to_string()
    };
    let mut graph = super::part::part_graph();
    graph["parts"][0]["chain"] = json!([1, {"split": 5}]);
    graph["parts"][0]["splits"] = json!([{"id": 5, "kind": "copy", "lanes": [{"chain": [2]}, {"chain": [3]}]}]);
    let (_f, ui, _saw) = open("lane-taps", &graph);
    assert_eq!(tap(&ui, 2., 0.75), "Hall");
    assert_eq!(tap(&ui, 2., 0.25), "Chorus");
    let (_f, ui, _saw) = open("header-tap", &zoned());
    assert_eq!(tap(&ui, 2., 0.5), "Rhodes");
    assert_eq!(tap(&ui, 1., 0.5), "Rhodes", "a header is not a tile to choose");
}

/// "+ Add", Zone, the way at row `way` (0 Split, 1 Layer), and the one instrument there: what is sent.
fn add_zone(name: &str, graph: &serde_json::Value, way: i32, title: &str) -> Sent {
    let (mut f, ui, mut saw) = open(name, graph);
    let plugin = |id: &str, name: &str, feature: &str| crate::scan::Plugin { id: id.into(), name: name.into(), path: format!("/p/{name}.clap"), vendor: String::new(), features: vec![feature.into()] };
    shell::plugins_found(vec![plugin("org.phaser", "Phaser", "audio-effect"), plugin("org.piano", "Piano", "instrument")]);
    let rows = |ui: &Shell| ui.global::<crate::MenuState>().get_rows().iter().map(|r| r.label.to_string()).collect::<Vec<_>>();
    // By the dial and buttons: out to the column, to its end, + Add, then down to Zone.
    shell::act(Action::Cancel(None));
    let column = ui.global::<EditState>();
    while (column.get_chosen() as usize) < column.get_tiles().row_count() - 1 {
        let at = column.get_chosen();
        shell::act(Action::Move { pane: None, by: 1 });
        assert!(column.get_chosen() > at, "the dial moves on");
    }
    shell::act(Action::Confirm(None));
    f.screen.frame();
    let zone = rows(&ui).iter().position(|r| r == "Zone").unwrap_or_else(|| panic!("no Zone in {:?} at {}", rows(&ui), column.get_chosen()));
    shell::act(Action::Move { pane: None, by: zone as i32 });
    shell::act(Action::Confirm(None));
    assert_eq!(rows(&ui)[way as usize], title, "{:?}", rows(&ui));
    shell::act(Action::Move { pane: None, by: way });
    shell::act(Action::Confirm(None));
    f.screen.frame();
    assert_eq!(ui.get_screen(), 13, "Split/Layer opens the universal plugin picker");
    let picker: Vec<String> = ui.global::<crate::PartState>().get_rows().iter().map(|r| r.label.to_string()).collect();
    assert_eq!(picker, ["Piano"], "instruments only");
    let from = saw.len();
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    serve(&mut f, graph, &[], &mut saw);
    // Its tile is chosen once the engine's graph has it.
    let mut added = graph.clone();
    added["nodes"].as_array_mut().unwrap().push(json!({"id": 50, "name": "Piano", "audioInputs": [], "audioOutputs": [{"channels": 2}], "noteInputs": 1, "enabled": true}));
    added["parts"][0]["chain"].as_array_mut().unwrap().push(json!(50));
    let sent = saw[from..].iter().filter(|(m, _)| m.starts_with("parts.") && m != "parts.meters" || m == "graph.add" || m == "graph.commit").cloned().collect();
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
    f.pump();
    serve(&mut f, &added, &[], &mut saw);
    let e = ui.global::<EditState>();
    assert_eq!(e.get_tiles().row_data(e.get_chosen() as usize).unwrap().name.as_str(), "Piano");
    assert!(!e.get_column_focus(), "its editor has the dial");
    sent
}

// "+ Add", Zone: Split moves the part's chain into zone 1, ends it below C4 as played and puts the instrument in zone 2
// from there up, all in one commit; Layer leaves both every key; a part with zones gets another, an octave up.
#[test]
fn a_zone_is_added_as_a_split_or_a_layer() {
    let graph = super::part::part_graph();
    let request = |m: &str, p: serde_json::Value| (m.to_string(), p);
    let add = request("graph.add", json!({"name": "Piano", "path": "/p/Piano.clap", "pluginId": "org.piano"}));
    let moved = [
        request("parts.addSplit", json!({"part": 10, "index": 0, "kind": "copy"})),
        request("parts.removeNode", json!({"part": 10, "node": 2})),
        request("parts.insert", json!({"part": 10, "split": 9, "lane": 0, "index": 0, "node": 2})),
        request("parts.removeNode", json!({"part": 10, "node": 1})),
        request("parts.insert", json!({"part": 10, "split": 9, "lane": 0, "index": 1, "node": 1})),
    ];
    let put = request("parts.insert", json!({"part": 10, "split": 9, "lane": 1, "index": 0, "node": 50}));
    let commit = request("graph.commit", json!({}));
    let sent = add_zone("zone-split", &graph, 0, "Split at C4");
    assert_eq!(sent[0], add);
    assert_eq!(sent[1..6], moved);
    // Keys is an octave down: the C4 played is 48 to its zones.
    let keys = |s: &(String, serde_json::Value)| (s.0.clone(), s.1["split"].clone(), s.1["lane"].clone(), s.1["zones"][0]["keys"].clone());
    assert_eq!(keys(&sent[6]), ("parts.lane".into(), json!(9), json!(0), json!([0, 47])));
    assert_eq!(keys(&sent[7]), ("parts.lane".into(), json!(9), json!(1), json!([48, 127])));
    assert_eq!(sent[8..], [put.clone(), commit.clone()]);
    let sent = add_zone("zone-layer", &graph, 1, "Layer");
    assert_eq!(sent, [vec![add.clone()], moved.to_vec(), vec![put, commit.clone()]].concat());
    // A third zone: the highest ends below its start, the lowest is left alone.
    let sent = add_zone("zone-third", &zoned(), 0, "Split at C5");
    assert_eq!(sent[1], request("parts.addLane", json!({"part": 10, "split": 5})));
    assert_eq!(keys(&sent[2]), ("parts.lane".into(), json!(5), json!(1), json!([48, 59])));
    assert_eq!(sent[2].1["level"], json!(0.9), "the zone's own settings kept");
    assert_eq!(keys(&sent[3]), ("parts.lane".into(), json!(5), json!(2), json!([60, 127])));
    assert_eq!(sent[4..], [request("parts.insert", json!({"part": 10, "split": 5, "lane": 2, "index": 0, "node": 50})), commit]);
}

// A zone the engine refuses leaves the part as it was: the new plugin and its lane go again.
#[test]
fn a_refused_zone_is_taken_back() {
    let s = Screen::new();
    let mut chain = crate::chain::Screen::new(&s.ui);
    let refusal = || Err(crate::client::Error { code: -32602, message: "no".into(), data: serde_json::Value::Null });
    let plugin = crate::scan::Plugin { id: "org.piano".into(), name: "Piano".into(), path: "/p".into(), vendor: String::new(), features: vec!["instrument".into()] };
    let methods = |chain: &mut crate::chain::Screen| std::mem::take(&mut chain.out).into_iter().map(|o| o.1).collect::<Vec<_>>();
    chain.graph(&super::part::part_graph());
    chain.add_zone(10, None, &plugin);
    let _ = chain.reply(crate::chain::Request::Zone, Ok(json!({"node": 50})));
    methods(&mut chain);
    assert!(chain.reply(crate::chain::Request::ZoneLane, refusal()));
    assert_eq!(methods(&mut chain), ["graph.remove", "graph.commit"]);
    chain.add_zone(10, None, &plugin);
    let _ = chain.reply(crate::chain::Request::Zone, Ok(json!({"node": 50})));
    let _ = chain.reply(crate::chain::Request::ZoneLane, Ok(json!({"split": 9})));
    methods(&mut chain);
    assert!(chain.reply(crate::chain::Request::Insert(50), refusal()));
    assert_eq!(methods(&mut chain), ["parts.removeSplit", "graph.remove", "graph.commit"]);
}

// Routing's Edit: a part's plugin chosen there opens in Part Edit on its editor, by the dial and buttons once chosen,
// and Back returns to Routing; Part settings opens the part's page.
#[test]
fn routing_edits_a_parts_plugin() {
    let graph = zoned();
    let (mut f, ui, mut saw) = open("zones-routing", &graph);
    let routing = ui.global::<Bar>().get_actions().iter().position(|a| a.label == "Routing").unwrap();
    ui.global::<Bar>().invoke_action(routing as i32);
    serve(&mut f, &graph, &[], &mut saw);
    let r = ui.global::<crate::RoutingState>();
    let boxes = |r: &crate::RoutingState| r.get_boxes().iter().map(|b| b.name.to_string()).collect::<Vec<_>>();
    let keys = boxes(&r).iter().position(|b| b == "Keys").unwrap();
    r.invoke_chevron(1, keys as i32);
    serve(&mut f, &graph, &[], &mut saw);
    let node = boxes(&r).iter().position(|b| b == "Strings").unwrap_or_else(|| panic!("{:?}", boxes(&r)));
    r.invoke_tapped(1, node as i32);
    serve(&mut f, &graph, &[], &mut saw);
    shell::act(Action::Move { pane: Some(1), by: 1 }); // into its panel: Edit is first
    shell::act(Action::Confirm(None));
    serve(&mut f, &graph, &[], &mut saw);
    let e = ui.global::<EditState>();
    let chosen = |e: &EditState| e.get_tiles().row_data(e.get_chosen() as usize).unwrap().name.to_string();
    assert_eq!((ui.get_screen(), chosen(&e), e.get_column_focus()), (7, "Strings".to_string(), false));
    ui.global::<Bar>().invoke_back_tapped();
    if ui.get_screen() == 7 {
        ui.global::<Bar>().invoke_back_tapped(); // out of the pane, as on every Part Edit
    }
    assert_eq!(ui.get_screen(), 12, "back where it came from");
}

// Pictures: two zones with an end being learned, and the part asleep, at the keyboard's 1280x720 at 1.55 and a desktop
// window, in target/screens as part-zones-*.png.
#[test]
fn part_zones_pictures() {
    let graph = zoned();
    let mut asleep = graph.clone();
    for n in [0, 1, 4] {
        asleep["nodes"][n]["enabled"] = json!(false);
    }
    let mut beside = super::part::part_graph();
    beside["parts"][0]["chain"] = json!([1, {"split": 5}]);
    beside["parts"][0]["splits"] = json!([{"id": 5, "kind": "copy", "lanes": [{"chain": [2]}, {"chain": [3]}]}]);
    for (what, g) in [("learn", &graph), ("asleep", &asleep), ("beside", &beside)] {
        let (mut f, ui, mut saw) = open(&format!("zones-pics-{what}"), g);
        crate::theme::apply(&ui, &crate::theme::chosen(&crate::theme::Places::default(), "oscairn-block", ""));
        for (window, (w, h, scale)) in [("fantom", (1280, 720, 1.55f32)), ("desktop", (1600, 1000, 1.))] {
            f.screen.resize(w, h);
            f.screen.set_scale(scale);
            f.screen.frame();
            if what == "learn" {
                press(&ui, "Learn 2 Strings");
                shell::act(Action::Move { pane: None, by: -3 });
            }
            serve(&mut f, g, &[], &mut saw);
            f.screen.frame();
            f.screen.frame();
            png(&f.screen, &format!("part-zones-{window}-{what}"));
            if what == "learn" {
                shell::act(Action::Cancel(None));
                shell::act(Action::Confirm(None));
            }
        }
    }
}
