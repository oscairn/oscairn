// SPDX-License-Identifier: AGPL-3.0-or-later
//! Groups, the pedal view, and a box moved, copied or shared on the chain screen (chain/boxes.rs; RFC 0011): every page
//! reached with the dial, Confirm and Cancel alone, and each action's requests.

use super::chain::{info, message, open, pictures, rows};
use super::chain_splits::{labels, press_row, sent, value_of};
use super::*;
use crate::chain::{Outcome, Request};
use crate::client::Error;

/// Keys: Rhodes, then Drive and Echo grouped with a knob on the Drive, then Reverb. Pads: a Pad. Hall: a bus the Pads send to.
fn graph() -> serde_json::Value {
    let node = |id: u32, name: &str, effect: bool, on: bool| {
        json!({"id": id, "name": name, "plugin": {"name": name}, "audioInputs": if effect { json!([{"channels": 2}]) } else { json!([]) },
               "audioOutputs": [{"channels": 2}], "noteInputs": u32::from(!effect), "noteOutputs": 0, "enabled": on})
    };
    let part = |id: u32, name: &str, kind: &str, chain: serde_json::Value, sends: serde_json::Value| {
        json!({"id": id, "name": name, "level": 0.5, "pan": 0.0, "mute": false, "solo": false, "chain": chain, "bus": 0, "sends": sends, "splits": [],
               "from": null, "input": {"kind": kind, "port": 0, "devices": [], "zones": []}})
    };
    let mut keys = part(10, "Keys", "notes", json!([1, 2, 3, 4]), json!([]));
    keys["groups"] = json!([{"id": 1, "name": "Dirt", "entries": [2, 3], "knobs": [7]}]);
    json!({
        "nodes": [node(1, "Rhodes", false, true), node(2, "Drive", true, true), node(3, "Echo", true, false), node(4, "Reverb", true, true), node(5, "Pad", false, true)],
        "parts": [keys, part(11, "Pads", "notes", json!([5]), json!([{"bus": 12, "level": 0.25}])), part(12, "Hall", "bus", json!([]), json!([]))],
        "controls": [{"id": 7, "name": "Dirt amount", "part": 10, "value": 0.4, "targets": [{"kind": "parameter", "node": 2, "param": 1}]}],
        "wires": [{"id": 1, "from": 4, "to": 5, "kind": "audio", "owner": "user"}, {"id": 2, "from": 1, "to": 2, "kind": "audio", "owner": "part"}],
        "scenes": [], "scene": 0,
    })
}

/// The rows' text in the panel under "What will change".
fn changes(ui: &Shell) -> Vec<String> {
    info(ui).into_iter().skip_while(|l| l.text != "What will change").skip(1).take_while(|l| !l.head).map(|l| l.text.to_string()).collect()
}

fn commit() -> (&'static str, serde_json::Value) {
    ("graph.commit", json!({}))
}

// A group is one row of the chain that opens into its boxes, its knobs and its actions; its insert row puts a plugin
// between its boxes; a knob is turned live; it is switched, moved past its neighbor and renamed whole, and taken apart.
#[test]
fn a_group_is_one_box_that_opens() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &graph());
    let insert = "+ Insert plugin here";
    assert_eq!(labels(ui), [insert, "1. Rhodes", insert, "2–3. Dirt", insert, "4. Reverb", insert]);
    assert_eq!(value_of(ui, "2–3. Dirt"), "Group of 2 ›");
    press_row(&mut c, ui, "2–3. Dirt");
    assert_eq!(
        labels(ui),
        ["2. Drive", insert, "3. Echo", "Dirt amount", "Add knob...", "Turn off", "Move earlier", "Move later", "Footswitch...", "Move to a part...", "Copy to parts...", "Share on a bus...", "Rename...", "Ungroup"]
    );
    press_row(&mut c, ui, "Dirt amount");
    c.act(Action::Move { pane: None, by: 5 });
    assert_eq!(sent(&mut c.out), [("controls.set", json!({"control": 7, "value": 0.45}))], "live, no commit");
    assert_eq!(value_of(ui, "Dirt amount"), "45%");
    c.act(Action::Cancel(None));
    press_row(&mut c, ui, "Turn off");
    assert_eq!(sent(&mut c.out), [("graph.enable", json!({"node": 2, "enabled": false})), commit()], "the Echo is off already");
    press_row(&mut c, ui, "Move later");
    assert_eq!(sent(&mut c.out), [("parts.move", json!({"part": 10, "from": 1, "to": 2, "count": 2})), commit()]);
    assert_eq!(press_row(&mut c, ui, "Rename..."), Outcome::Prompt("Group name".into(), "Dirt".into()));
    c.entered(" Grit ");
    assert_eq!(sent(&mut c.out), [("parts.groupName", json!({"part": 10, "group": 1, "name": "Grit"})), commit()]);
    c.entered("late");
    assert!(sent(&mut c.out).is_empty(), "nothing is being renamed");
    // A box of the group: Cancel goes back to the group, then to the chain.
    press_row(&mut c, ui, "3. Echo");
    assert_eq!(value_of(ui, "Move later"), "out of the group");
    assert_eq!(value_of(ui, "Move earlier"), "");
    assert!(!labels(ui).contains(&"Group...".to_string()), "groups do not nest");
    c.act(Action::Cancel(None));
    assert_eq!(labels(ui)[0], "2. Drive");
    sent(&mut c.out);
    press_row(&mut c, ui, "Ungroup");
    assert_eq!(sent(&mut c.out), [("parts.ungroup", json!({"part": 10, "group": 1})), commit()]);
    assert_eq!(labels(ui)[1], "1. Rhodes");
}

// Group... asks which box the group ends with, and never offers one that is in a group; a box next to a group passes it whole.
#[test]
fn neighbors_are_grouped_and_a_group_is_passed_whole() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &graph());
    press_row(&mut c, ui, "4. Reverb");
    sent(&mut c.out);
    press_row(&mut c, ui, "Move earlier");
    assert_eq!(sent(&mut c.out), [("parts.move", json!({"part": 10, "from": 3, "to": 1})), commit()]);
    c.act(Action::Cancel(None));
    c.act(Action::Cancel(None));
    press_row(&mut c, ui, "1. Rhodes");
    press_row(&mut c, ui, "Group...");
    assert_eq!(labels(ui), ["Only Rhodes"], "the next box is in a group");
    let mut free = graph();
    free["parts"][0]["groups"] = json!([]);
    c.graph(&free);
    assert_eq!(labels(ui), ["Only Rhodes", "To 2. Drive", "To 3. Echo", "To 4. Reverb"]);
    sent(&mut c.out);
    press_row(&mut c, ui, "To 3. Echo");
    assert_eq!(sent(&mut c.out), [("parts.group", json!({"part": 10, "from": 0, "to": 2, "name": "Rhodes to Echo"})), commit()]);
}

// Add knob: a plugin of the group, then one of its parameters (not a hidden or a read-only one).
#[test]
fn a_group_gets_a_knob_for_a_parameter_in_it() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &graph());
    press_row(&mut c, ui, "2–3. Dirt");
    press_row(&mut c, ui, "Add knob...");
    assert_eq!(labels(ui), ["Drive", "Echo"]);
    press_row(&mut c, ui, "Echo");
    assert_eq!(sent(&mut c.out), [("params.list", json!({"node": 3}))]);
    assert_eq!(labels(ui), ["Reading its parameters..."]);
    c.reply(Request::Params(3), Ok(json!({"node": 3, "parameters": [{"id": 1, "name": "Time", "flags": 0}, {"id": 2, "name": "Secret", "flags": 4}, {"id": 3, "name": "Meter", "flags": 8}, {"id": 4, "name": "Mix", "flags": 1}]})));
    assert_eq!(labels(ui), ["Time", "Mix"]);
    press_row(&mut c, ui, "Mix");
    assert_eq!(sent(&mut c.out), [("parts.groupKnob", json!({"part": 10, "group": 1, "node": 3, "param": 4})), commit()]);
    assert_eq!(labels(ui)[0], "2. Drive", "back at the group");
    // An answer of another shape is no parameters, and a refusal is said.
    press_row(&mut c, ui, "Add knob...");
    press_row(&mut c, ui, "Drive");
    c.reply(Request::Params(2), Ok(json!({"parameters": [3, {"id": "x"}, null]})));
    assert_eq!(labels(ui), ["It has no parameters"]);
    c.reply(Request::Params(2), Err(Error { code: -32602, message: "unknown node".into(), data: Default::default() }));
    assert_eq!(labels(ui), ["The engine refused: unknown node"]);
}

/// What `assignments.controls` says of a sustain pedal, a footswitch with a scene and the Reverb on it, and a knob.
fn switches() -> serde_json::Value {
    json!({"controls": [
        {"control": "knob:1", "function": "", "layer": "", "target": {"kind": "none"}, "also": []},
        {"control": "footswitch:1", "function": "sustain", "layer": "", "target": {"kind": "none"}, "also": []},
        {"control": "footswitch:2", "function": "", "layer": "override", "target": {"kind": "scene", "node": 0, "param": 0, "id": 2}, "also": [{"kind": "bypass", "node": 4, "param": 0, "id": 0}, {"kind": "bypass", "node": 99, "param": 0, "id": 0}]},
    ]})
}

// The pedal view is the bar's: the chain's plugins with their switch and the footswitch that stomps them, a group as one
// pedal; a press stomps, a group whole in one commit; the bar's action, or Cancel, is the way back.
#[test]
fn the_pedal_view_stomps() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &graph());
    assert_eq!(c.bar_tools().iter().map(|t| (t.label.as_str(), t.on)).collect::<Vec<_>>(), [("Pedals", false)]);
    c.tool();
    assert!(c.bar_tools()[0].on);
    assert_eq!(sent(&mut c.out), [("assignments.controls", json!({}))]);
    c.reply(Request::Switches, Ok(switches()));
    let shown: Vec<_> = rows(ui).iter().map(|r| (r.label.to_string(), r.value.to_string(), r.on, r.switch)).collect();
    let row = |l: &str, v: &str| (l.to_string(), v.to_string(), true, true);
    assert_eq!(shown, [row("1. Rhodes", "On"), row("2. Dirt", "On"), row("3. Reverb", "Footswitch 2 · On")]);
    press_row(&mut c, ui, "3. Reverb");
    assert_eq!(sent(&mut c.out), [("graph.enable", json!({"node": 4, "enabled": false})), commit()]);
    let mut off = graph();
    off["nodes"][1]["enabled"] = json!(false);
    c.graph(&off);
    assert_eq!(sent(&mut c.out), [("assignments.controls", json!({}))], "an undo may have changed them");
    assert_eq!((value_of(ui, "2. Dirt").as_str(), rows(ui)[1].on), ("Bypassed", false));
    press_row(&mut c, ui, "2. Dirt");
    assert_eq!(sent(&mut c.out), [("graph.enable", json!({"node": 2, "enabled": true})), ("graph.enable", json!({"node": 3, "enabled": true})), commit()]);
    c.act(Action::Cancel(None));
    c.act(Action::Cancel(None));
    assert_eq!(labels(ui)[1], "1. Rhodes");
    assert!(!c.bar_tools()[0].on);
    // A split's plugins are pedals of their own.
    let s = Screen::new();
    let mut c = open(&s, &super::chain_splits::split_graph("bands", 3));
    c.tool();
    assert_eq!(labels(&s.ui), ["1. Chorus", "2. Rhodes", "3. Pad", "4. Echo", "5. Reverb"]);
}

// A footswitch is chosen for a plugin or a group: it keeps what else it plays, and the one chosen before lets go.
#[test]
fn a_footswitch_is_chosen_beside_what_it_plays() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &graph());
    press_row(&mut c, ui, "4. Reverb");
    press_row(&mut c, ui, "Footswitch...");
    assert_eq!(labels(ui), ["No footswitch or assignable button"]);
    sent(&mut c.out);
    c.reply(Request::Switches, Ok(switches()));
    assert_eq!((labels(ui), value_of(ui, "Footswitch 2").as_str(), value_of(ui, "Footswitch 1").as_str()), (["None", "Footswitch 1", "Footswitch 2"].map(String::from).to_vec(), "✓", "in place of sustain"));
    press_row(&mut c, ui, "Footswitch 1");
    assert_eq!(
        sent(&mut c.out),
        [
            ("assignments.set", json!({"control": "footswitch:1", "kind": "bypass", "node": 4})),
            ("assignments.set", json!({"control": "footswitch:2", "kind": "scene", "id": 2})),
            ("assignments.controls", json!({})),
        ]
    );
    assert_eq!(labels(ui)[0], "Parameters", "back at the plugin");
    // The group on the switch with the scene: stacked, a stomp for each of its plugins.
    c.act(Action::Cancel(None));
    c.act(Action::Cancel(None));
    press_row(&mut c, ui, "2–3. Dirt");
    press_row(&mut c, ui, "Footswitch...");
    sent(&mut c.out);
    assert_eq!((value_of(ui, "None").as_str(), value_of(ui, "Footswitch 2").as_str()), ("✓", "with 2 more"));
    press_row(&mut c, ui, "Footswitch 2");
    assert_eq!(
        sent(&mut c.out)[..4],
        [
            ("assignments.set", json!({"control": "footswitch:2", "kind": "scene", "id": 2})),
            ("assignments.set", json!({"control": "footswitch:2", "kind": "bypass", "node": 4, "stack": true})),
            ("assignments.set", json!({"control": "footswitch:2", "kind": "bypass", "node": 2, "stack": true})),
            ("assignments.set", json!({"control": "footswitch:2", "kind": "bypass", "node": 3, "stack": true})),
        ]
    );
    // None: a switch with nothing else goes back to its default.
    c.reply(Request::Switches, Ok(json!({"controls": [{"control": "button:1", "function": "", "layer": "override", "target": {"kind": "bypass", "node": 2}, "also": [{"kind": "bypass", "node": 3}]}]})));
    press_row(&mut c, ui, "Footswitch...");
    sent(&mut c.out);
    press_row(&mut c, ui, "None");
    assert_eq!(sent(&mut c.out)[0], ("assignments.set", json!({"control": "button:1", "kind": "none"})));
}

// What the switch also plays is written again as the engine takes it: a send with its bus, the transport with nothing.
#[test]
fn a_chosen_footswitch_keeps_its_send_and_the_transport() {
    let s = Screen::new();
    let mut c = open(&s, &graph());
    press_row(&mut c, &s.ui, "4. Reverb");
    press_row(&mut c, &s.ui, "Footswitch...");
    let send = json!({"kind": "sendLevel", "node": 0, "param": 0, "id": 10, "bus": 11});
    c.reply(Request::Switches, Ok(json!({"controls": [{"control": "footswitch:1", "function": "", "layer": "override", "target": send, "also": [{"kind": "transport", "node": 0, "param": 0, "id": 0}]}]})));
    sent(&mut c.out);
    press_row(&mut c, &s.ui, "Footswitch 1");
    assert_eq!(
        sent(&mut c.out)[..3],
        [
            ("assignments.set", json!({"control": "footswitch:1", "kind": "sendLevel", "id": 10, "bus": 11})),
            ("assignments.set", json!({"control": "footswitch:1", "kind": "transport", "stack": true})),
            ("assignments.set", json!({"control": "footswitch:1", "kind": "bypass", "node": 4, "stack": true})),
        ]
    );
}

// Move and copy: nothing is sent before Apply, the panel says what will change, and one request does it.
#[test]
fn a_box_is_moved_and_copied_after_saying_what_changes() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &graph());
    press_row(&mut c, ui, "4. Reverb");
    sent(&mut c.out);
    press_row(&mut c, ui, "Move to a part...");
    assert_eq!(labels(ui), ["Pads", "Hall", "Apply"]);
    assert_eq!((rows(ui)[2].kind, changes(ui)), (4, vec!["Nothing yet: choose where".to_string()]));
    press_row(&mut c, ui, "Pads");
    press_row(&mut c, ui, "Hall");
    assert_eq!((value_of(ui, "Pads").as_str(), value_of(ui, "Hall").as_str()), ("", "✓"), "one part");
    assert_eq!(
        changes(ui),
        ["Reverb leaves Keys", "Goes to Hall, last in its chain", "Keeps its settings", "Keeps its wires from Routing: 1", "Controls for it alone go too", "Keys's other controls let go of it", "One Undo takes it back"]
    );
    assert!(sent(&mut c.out).is_empty(), "nothing before Apply");
    press_row(&mut c, ui, "Apply");
    assert_eq!(sent(&mut c.out), [("parts.moveTo", json!({"part": 10, "node": 4, "to": 12}))], "the engine commits it");
    assert_eq!(labels(ui)[1], "1. Rhodes");
    assert!(c.reply(Request::Edit, Err(Error { code: -32000, message: "no room".into(), data: Default::default() })), "the graph is read again");
    assert_eq!(message(ui), "The engine refused: no room");
    // A group into two parts, one chosen by mistake.
    press_row(&mut c, ui, "2–3. Dirt");
    press_row(&mut c, ui, "Copy to parts...");
    for part in ["Keys", "Pads", "Hall", "Keys"] {
        press_row(&mut c, ui, part);
    }
    assert_eq!(rows(ui).iter().map(|r| r.on).collect::<Vec<_>>(), [false, true, true, false]);
    assert_eq!(changes(ui), ["Pads gets a copy, last in its chain", "Hall gets a copy, last in its chain", "Each has its own settings from then on", "One Undo takes it back"]);
    press_row(&mut c, ui, "Apply");
    assert_eq!(sent(&mut c.out), [("parts.copyTo", json!({"part": 10, "group": 1, "to": [11, 12]}))]);
    // An instrument goes before the effects, and is not shared.
    press_row(&mut c, ui, "1. Rhodes");
    assert!(!labels(ui).contains(&"Share on a bus...".to_string()));
    press_row(&mut c, ui, "Move to a part...");
    press_row(&mut c, ui, "Pads");
    assert_eq!(changes(ui)[1], "Goes to Pads, before its effects");
    c.act(Action::Cancel(None));
    c.act(Action::Cancel(None));
    assert_eq!(labels(ui)[0], "Parameters", "Cancel gives it up");
    sent(&mut c.out);
}

// Share: a new bus or one there is, and how each part feeds it, by the dial.
#[test]
fn an_effect_is_shared_on_a_bus_after_saying_what_changes() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &graph());
    press_row(&mut c, ui, "4. Reverb");
    sent(&mut c.out);
    press_row(&mut c, ui, "Share on a bus...");
    assert_eq!(labels(ui), ["Bus", "From Keys", "From Pads", "From Hall", "Apply"]);
    assert_eq!((value_of(ui, "Bus").as_str(), value_of(ui, "From Keys").as_str(), value_of(ui, "From Pads").as_str()), ("New bus", "Output", "Not fed"));
    press_row(&mut c, ui, "From Pads");
    c.act(Action::Move { pane: None, by: 1 });
    c.act(Action::Confirm(None));
    assert_eq!(
        changes(ui),
        ["Reverb leaves Keys", "Plays on a new bus, “Reverb”", "Once, for every part that feeds it", "Keys plays through it, not Main", "Pads sends to it at 50%", "Keeps its wires from Routing: 1", "Controls for it alone go too", "Keys's other controls let go of it", "One Undo takes it back"]
    );
    press_row(&mut c, ui, "Apply");
    assert_eq!(sent(&mut c.out), [("parts.share", json!({"part": 10, "node": 4, "name": "Reverb", "from": [{"part": 10}, {"part": 11, "level": 0.5}]}))]);
    // On the bus there is: it does not feed itself, and a part that sends to it already is left as it is.
    press_row(&mut c, ui, "4. Reverb");
    press_row(&mut c, ui, "Share on a bus...");
    press_row(&mut c, ui, "From Hall");
    c.act(Action::Move { pane: None, by: 1 });
    c.act(Action::Confirm(None));
    press_row(&mut c, ui, "Bus");
    c.act(Action::Move { pane: None, by: 9 });
    c.act(Action::Confirm(None));
    assert_eq!((labels(ui), value_of(ui, "Bus").as_str(), value_of(ui, "From Pads").as_str()), (["Bus", "From Keys", "From Pads", "Apply"].map(String::from).to_vec(), "Hall", "As it is"));
    press_row(&mut c, ui, "From Keys");
    c.act(Action::Move { pane: None, by: -2 });
    c.act(Action::Confirm(None));
    assert_eq!(rows(ui)[3].kind, 4, "nothing feeds it");
    press_row(&mut c, ui, "From Keys");
    c.act(Action::Move { pane: None, by: 1 });
    c.act(Action::Confirm(None));
    sent(&mut c.out);
    press_row(&mut c, ui, "Apply");
    assert_eq!(sent(&mut c.out), [("parts.share", json!({"part": 10, "node": 4, "bus": 12, "from": [{"part": 10, "level": 0.5}]}))]);
}

// Pages whose boxes are gone (an undo, another editor) go back to the chain, a group with a split in it stays in its part,
// and groups of another shape are passed over.
#[test]
fn a_page_whose_boxes_are_gone_goes_back() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut gone = graph();
    gone["parts"][0]["groups"] = json!([]);
    gone["parts"][0]["chain"] = json!([1]);
    for page in ["Add knob...", "Footswitch...", "Move to a part...", "Ungroup"] {
        let mut c = open(&s, &graph());
        press_row(&mut c, ui, "2–3. Dirt");
        if page != "Ungroup" {
            press_row(&mut c, ui, page);
        }
        c.graph(&gone);
        assert_eq!(labels(ui).get(1).map(String::as_str), Some("1. Rhodes"), "{page}");
    }
    let mut split = super::chain_splits::split_graph("bands", 3);
    split["parts"][0]["groups"] = json!([{"id": 1, "name": "", "entries": [2, {"split": 5}], "knobs": [99, "x"]}]);
    let mut c = open(&s, &split);
    press_row(&mut c, ui, "1–2. Group");
    assert_eq!(value_of(ui, "Move, copy or share"), "not with a split in the group");
    split["parts"][0]["groups"] = json!([null, 4, {"id": 1}, {"id": 2, "entries": []}, {"id": 3, "entries": [77]}, {"id": 4, "entries": [3, 3, 3]}]);
    c.graph(&split);
    assert_eq!(labels(ui).len(), 7, "three entries, none in a group: {:?}", labels(ui));
}

// Pictures for a look: the pedal view, a group and a share about to be made.
#[test]
fn the_boxes_are_drawn() {
    pictures("chain-pedals", &graph(), &|c| {
        c.tool();
        c.reply(Request::Switches, Ok(switches()));
    });
    pictures("chain-group", &graph(), &|c| {
        c.tap(3);
    });
    pictures("chain-share", &graph(), &|c| {
        c.tap(5);
        c.tap(11);
    });
}

/// Sends what the screen asked to the engine and gives it the answers, until it asks nothing more, then the graph.
fn follow(c: &mut crate::chain::Screen, engine: &RealEngine) -> serde_json::Value {
    while !c.out.is_empty() {
        for (request, method, params) in std::mem::take(&mut c.out) {
            let answer = engine.call(method, params);
            c.reply(request, Ok(answer));
        }
    }
    let graph = engine.call("graph.get", json!({}));
    c.graph(&graph);
    graph
}

// The same pages against the real engine: what they send is taken, and what it answers is what they show. Needs
// OSCAIRN_ENGINE and OSCAIRN_TEST_PLUGIN (the Basic Synth), which ctest gives.
#[test]
fn boxes_are_grouped_stomped_copied_and_moved_with_the_real_engine() {
    let Some(plugin) = std::env::var_os("OSCAIRN_TEST_PLUGIN") else {
        eprintln!("boxes_are_grouped_stomped_copied_and_moved_with_the_real_engine: skipped, OSCAIRN_TEST_PLUGIN is not set");
        return;
    };
    let Some(engine) = RealEngine::start("boxes", &[]) else {
        eprintln!("boxes_are_grouped_stomped_copied_and_moved_with_the_real_engine: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    let mut parts = Vec::new();
    for name in ["Keys", "Pads"] {
        let node = engine.call("graph.add", json!({"path": plugin.to_str().unwrap(), "pluginId": "org.oscairn.basic-synth", "name": name}))["node"].clone();
        let part = engine.call("parts.add", json!({"name": format!("{name} part")}))["part"].clone();
        engine.call("parts.insert", json!({"part": part, "index": 0, "node": node}));
        parts.push(part.as_u64().unwrap());
    }
    engine.call("graph.commit", json!({}));
    let s = Screen::new();
    tall(&s.ui);
    let ui = &s.ui;
    let mut c = crate::chain::Screen::new(ui);
    c.graph(&engine.call("graph.get", json!({})));
    c.open(parts[0] as u32);
    c.shown();
    let part = |g: &serde_json::Value, id: u64| g["parts"].as_array().unwrap().iter().find(|p| p["id"].as_u64() == Some(id)).unwrap().clone();
    // A group with a knob, and the knob turned.
    press_row(&mut c, ui, "1. Keys");
    press_row(&mut c, ui, "Group...");
    press_row(&mut c, ui, "Only Keys");
    follow(&mut c, &engine);
    press_row(&mut c, ui, "1. Keys");
    press_row(&mut c, ui, "Add knob...");
    press_row(&mut c, ui, "Keys");
    follow(&mut c, &engine);
    let param = labels(ui)[0].clone();
    press_row(&mut c, ui, &param);
    let graph = follow(&mut c, &engine);
    assert_eq!(part(&graph, parts[0])["groups"][0]["knobs"].as_array().map(Vec::len), Some(1), "{graph}");
    let knob = rows(ui).iter().position(|r| r.kind == 0).expect("the knob");
    c.tap(knob as i32);
    let was = rows(ui)[knob].value.clone();
    c.act(Action::Move { pane: None, by: if was == "100%" { -5 } else { 5 } });
    let shown = rows(ui)[knob].value.clone();
    follow(&mut c, &engine);
    assert!(rows(ui)[knob].value == shown && shown != was, "the engine has the value shown: {was} then {shown}, now {}", rows(ui)[knob].value);
    c.act(Action::Cancel(None));
    // Stomped in the pedal view.
    c.tool();
    follow(&mut c, &engine);
    press_row(&mut c, ui, "1. Keys");
    follow(&mut c, &engine);
    assert_eq!(value_of(ui, "1. Keys"), "Bypassed");
    c.tool();
    // The group copied into the other part, then moved there.
    press_row(&mut c, ui, "1. Keys");
    press_row(&mut c, ui, "Copy to parts...");
    press_row(&mut c, ui, "Pads part");
    press_row(&mut c, ui, "Apply");
    let graph = follow(&mut c, &engine);
    let pads = part(&graph, parts[1]);
    assert_eq!((pads["chain"].as_array().map(Vec::len), pads["groups"][0]["knobs"].as_array().map(Vec::len)), (Some(2), Some(1)), "{pads}");
    press_row(&mut c, ui, "1. Keys");
    press_row(&mut c, ui, "Move to a part...");
    press_row(&mut c, ui, "Pads part");
    press_row(&mut c, ui, "Apply");
    let graph = follow(&mut c, &engine);
    assert_eq!((part(&graph, parts[0])["chain"].clone(), part(&graph, parts[1])["groups"].as_array().map(Vec::len)), (json!([]), Some(2)));
    assert_eq!(labels(ui), ["+ Insert plugin here"]);
}

// Part Edit's column says which group a tile is in, on each of its tiles.
#[test]
fn part_edits_tiles_name_their_group() {
    let s = Screen::new();
    let mut column = crate::edit::Column::default();
    column.open(10, &graph(), None);
    column.show(&s.ui);
    let names: Vec<(String, bool)> = s.ui.global::<crate::EditState>().get_tiles().iter().map(|t| (t.name.to_string(), t.indent)).collect();
    let tile = |name: &str, indent: bool| (name.to_string(), indent);
    assert_eq!(names[1..5], [tile("Rhodes", false), tile("Dirt · Drive", true), tile("Dirt · Echo", true), tile("Reverb", false)]);
}
