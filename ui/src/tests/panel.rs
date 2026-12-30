// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Panel screen (issues #287 and #15): every control with what it plays, marked default, custom or
//! replaced, a press for the menu of what it may play (the default among
//! them), Learn, the controls this device lacks, the part the controls follow, and the bar's take-up of that
//! part's mapping, each as the engine's `assignments.controls`, `assignments.set`, `assignments.reset` and
//! `assignments.takeUp` (docs/control-protocol.md). Under Follows one row per part shows how it takes
//! the functioned control assigned to it, its own `input.receive` for that control's function
//! (`own` Replace, `all` Both, `none` Off); the dial steps it by `parts.input` for that part only. The last
//! row chooses the control that selects scenes in every Performance (`controllers.sceneSelect`).

use super::*;
use crate::panel::{Outcome, Request, Screen as Panel};
use crate::PartState;

fn target(kind: &str, param: u32) -> serde_json::Value {
    json!({"kind": kind, "node": 1, "param": param, "id": 0})
}

/// A part's `input` as `graph.get` gives it, with the given `receive` (Keys 10, Lead 11 plain).
fn keys_input(receive: serde_json::Value) -> serde_json::Value {
    json!({"kind": "notes", "port": 0, "zones": [], "devices": [], "maxNotes": 128, "reserve": 128, "priority": 10, "receive": receive})
}

/// What the engine says: a knob left at its default, a knob the Performance replaced (two targets stacked),
/// a button the Performance gave a job, and the mod wheel with a Sound's own mapping in part 10.
fn controls() -> serde_json::Value {
    let none = target("none", 0);
    json!({"controls": [
        {"control": "knob:1", "function": "", "follows": "", "status": "default", "default": {"target": target("parameter", 1), "label": "Synth: Cutoff", "layer": "role"},
         "target": target("parameter", 1), "label": "Synth: Cutoff", "layer": "role", "also": [], "parts": [], "passes": false, "unlinked": false, "momentary": false},
        {"control": "knob:2", "function": "", "follows": "", "status": "replaced", "default": {"target": target("parameter", 2), "label": "Synth: Resonance", "layer": "role"},
         "target": target("parameter", 5), "label": "Synth: Drive", "layer": "override", "also": [target("parameter", 6)], "parts": [], "passes": false, "unlinked": false, "momentary": false},
        {"control": "button:1", "function": "", "follows": "", "status": "custom", "default": {"target": none, "label": "", "layer": ""},
         "target": target("scene", 0), "label": "Scene by value", "layer": "override", "also": [], "parts": [], "passes": false, "unlinked": false, "momentary": true},
        {"control": "wheel:2", "function": "modulation", "follows": "", "status": "default", "default": {"target": none, "label": "", "layer": ""},
         "target": none, "label": "", "layer": "", "also": [], "parts": [{"part": 10, "target": target("parameter", 3)}], "passes": false, "unlinked": false, "momentary": false},
    ]})
}

fn panel(s: &mut Screen) -> Panel {
    let mut p = Panel::new(&s.ui);
    s.ui.set_screen(15);
    s.frame();
    p.graph(&json!({"parts": [{"id": 10, "name": "Keys", "input": keys_input(json!({"modulation": "own"}))}, {"id": 11, "name": "Lead"}]}));
    p.shown();
    p.out.clear();
    p.reply(Request::Controls, Ok(controls()));
    s.frame();
    p
}

fn rows(ui: &Shell) -> Vec<(String, String, String, bool)> {
    ui.global::<PartState>().get_rows().iter().map(|r| (r.label.to_string(), r.value.to_string(), r.detail.to_string(), r.on)).collect()
}

fn message(ui: &Shell) -> String {
    ui.global::<PartState>().get_message().to_string()
}

#[test]
fn defaults_and_custom_are_marked_apart() {
    let mut s = Screen::sized(1280, 900);
    let _p = panel(&mut s);
    let r = rows(&s.ui);
    assert_eq!(r[0], ("Follows".into(), "The Performance".into(), "".into(), false));
    assert_eq!(r[1], ("Knob 1".into(), "Synth: Cutoff".into(), "Default".into(), false), "a default is plain");
    assert_eq!(r[2], ("Knob 2".into(), "Synth: Drive".into(), "Replaced: Synth: Resonance · +1 more targets".into(), true), "what the Performance replaced, and its stack, in the accent");
    assert_eq!(r[3], ("Button 1".into(), "Scene by value".into(), "Custom · momentary".into(), true), "a job where the default plays nothing");
    assert_eq!(r[4], ("Wheel 2 (modulation)".into(), "modulation".into(), "Default · 1 Sound mapping".into(), false), "a function and a Sound's own mapping in a part");
    assert_eq!(r[5], ("Keys".into(), "Replace".into(), "Wheel 2 (modulation)".into(), false), "after the existing rows: Keys takes the mod wheel as its own mapping instead of its function");
    assert_eq!(r[6], ("Lead".into(), "Off".into(), "".into(), false), "Lead takes no control assigned to it");
}

#[test]
fn the_info_names_a_functions_default_and_what_replaced_it() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    let info = |ui: &Shell| ui.global::<PartState>().get_info().iter().map(|l| l.text.to_string()).collect::<Vec<_>>();
    p.act(Action::Move { pane: None, by: 1 }); // the first move shows the cursor
    p.act(Action::Move { pane: None, by: 4 });
    assert!(info(&s.ui).contains(&"By default: modulation".to_string()), "{:?}", info(&s.ui));
    let mut c = controls();
    c["controls"][3]["status"] = json!("custom");
    c["controls"][3]["label"] = json!("Synth: Drive");
    c["controls"][3]["layer"] = json!("override");
    p.reply(Request::Controls, Ok(c));
    let r = rows(&s.ui);
    assert_eq!(r[4], ("Wheel 2 (modulation)".into(), "Synth: Drive".into(), "Replaced: modulation · 1 Sound mapping".into(), true));
    assert!(info(&s.ui).contains(&"By default: modulation".to_string()), "{:?}", info(&s.ui));
}

#[test]
fn the_dial_steps_how_a_part_takes_a_control_assigned_to_it() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    // Keys took the mod wheel as its own mapping (Replace, its receive is own). A step goes Both:
    // the engine is asked to set the part's receive (`parts.input`), not the assignment.
    p.step_row(5, 1);
    assert_eq!(
        std::mem::take(&mut p.out),
        vec![
            (Request::Take, "parts.input", json!({"part": 10, "input": keys_input(json!({}))})),
            (Request::Take, "graph.commit", json!({})),
        ],
        "Replace steps to Both (all is the default, left out), for that part's receive only, and commits"
    );
    // The engine's answer now: Keys' receive for modulation is all, so it is shown Both.
    p.out.clear();
    p.graph(&json!({"parts": [{"id": 10, "name": "Keys", "input": keys_input(json!({}))}, {"id": 11, "name": "Lead"}]}));
    p.shown();
    p.reply(Request::Controls, Ok(json!({"controls": [{"control": "wheel:2", "function": "modulation", "follows": "", "status": "default",
        "default": {"target": target("none", 0), "label": "", "layer": ""}, "target": target("none", 0), "label": "", "layer": "",
        "also": [], "parts": [{"part": 10, "target": target("parameter", 3)}], "passes": false, "unlinked": false, "momentary": false}]})));
    s.frame();
    assert_eq!(rows(&s.ui)[2].1, "Both", "the row shows what the engine says");
    // A step takes it Off: the part's receive for modulation is none.
    p.out.clear();
    p.step_row(2, 1);
    assert_eq!(
        std::mem::take(&mut p.out),
        vec![
            (Request::Take, "parts.input", json!({"part": 10, "input": keys_input(json!({"modulation": "none"}))})),
            (Request::Take, "graph.commit", json!({})),
        ],
        "Both steps to Off and commits"
    );
    // A part that never took a control has nothing to take, so its dial says nothing.
    p.out.clear();
    p.step_row(3, 1);
    assert!(p.out.is_empty(), "an Off part with no control assigned changes nothing");
}

/// The cursor on row `at` by the dial alone, then a press.
fn press_on(p: &mut Panel, at: i32) {
    p.act(Action::Cancel(None)); // a change ends
    p.act(Action::Cancel(None)); // and the cursor goes
    p.act(Action::Move { pane: None, by: 1 });
    p.act(Action::Move { pane: None, by: at });
    p.act(Action::Confirm(None));
}

#[test]
fn a_parts_row_and_the_scene_select_change_without_touch() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    press_on(&mut p, 5);
    p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(
        std::mem::take(&mut p.out),
        vec![
            (Request::Take, "parts.input", json!({"part": 10, "input": keys_input(json!({}))})),
            (Request::Take, "graph.commit", json!({})),
        ],
        "a press on Keys' row, then the dial steps Replace to Both and commits"
    );
    press_on(&mut p, 7);
    p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::SetSceneSelect, "controllers.sceneSelect", json!({"control": "knob:1"}))]);
}

#[test]
fn the_last_row_chooses_the_control_that_selects_scenes_in_every_performance() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    let row = |s: &Screen| {
        let r = rows(&s.ui);
        (r[7].0.clone(), r[7].1.clone(), r[7].2.clone())
    };
    let of = |value: &str, detail: &str| ("Scene select".to_string(), value.to_string(), detail.to_string());
    assert_eq!(row(&s), of("None", "Every Performance"));
    // Only the controls with a position and no function of their own: neither the button nor the mod wheel.
    let mut asked = vec![];
    for _ in 0..4 {
        p.step_row(7, 1);
        asked.extend(std::mem::take(&mut p.out).into_iter().map(|(_, _, params)| params["control"].as_str().unwrap().to_string()));
    }
    assert_eq!(asked, ["knob:1", "knob:2"]);
    assert_eq!(row(&s), of("Knob 2", "Every Performance · here it plays Synth: Drive"), "the Performance's own assignment plays instead");
    // A refusal is said, and what the engine has is read again.
    p.reply(Request::SetSceneSelect, Err(crate::client::Error { code: -32603, message: "Internal error".into(), data: Default::default() }));
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::SceneSelect, "controllers.sceneSelect", json!({}))]);
    p.reply(Request::SceneSelect, Ok(json!({"control": "fader:9"})));
    assert_eq!(row(&s), of("Fader 9", "Every Performance · not on this device"));
    p.step_row(7, -1);
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::SetSceneSelect, "controllers.sceneSelect", json!({"control": ""}))], "back to none");
    p.reply(Request::SceneSelect, Ok(json!({"control": 7})));
    assert_eq!(row(&s).1, "None", "a wrong type is none");
    // The control's own row says where its job comes from.
    p.reply(Request::Controls, Ok(json!({"controls": [{"control": "knob:1", "status": "default", "label": "Scene by value", "layer": "system", "default": {"label": "Scene by value", "layer": "system"}}]})));
    assert_eq!(rows(&s.ui)[1], ("Knob 1".into(), "Scene by value".into(), "Every Performance".into(), false));
    // Opened, the screen reads it.
    p.open();
    assert!(p.out.contains(&(Request::SceneSelect, "controllers.sceneSelect", json!({}))));
}

/// What a Performance has for the menus: Keys (a synth, sending to Hall), Hall (a bus), a control and a scene.
fn graph() -> serde_json::Value {
    json!({
        "nodes": [{"id": 1, "name": "Synth", "parameterRevision": 3}],
        "parts": [{"id": 10, "name": "Keys", "chain": [1], "sends": [{"bus": 11, "level": 0.5}], "input": keys_input(json!({}))}, {"id": 11, "name": "Hall"}],
        "controls": [{"id": 20, "name": "Swell"}],
        "scenes": [{"id": 30, "name": "Verse"}],
    })
}

fn listed() -> serde_json::Value {
    json!({"parameters": [{"id": 5, "name": "Drive", "minimum": 0., "maximum": 1.}, {"id": 6, "name": "Meter", "minimum": 0., "maximum": 1., "flags": 8}]})
}

/// The list read again: what every change is followed by.
fn read_again(part: u64) -> Vec<crate::panel::Out> {
    vec![(Request::Controls, "assignments.controls", json!({"part": part})), (Request::Assigned, "assignments.get", json!({}))]
}

/// The menu's choices as a path of labels, with their numbers.
fn choices(items: &[crate::menu::Item]) -> Vec<(String, usize)> {
    use crate::menu::Kind;
    let mut out = vec![];
    for i in items {
        match &i.kind {
            Kind::Choice(id) => out.push((i.label.clone(), *id)),
            Kind::Sub(sub) => out.extend(choices(sub).into_iter().map(|(l, id)| (format!("{} > {l}", i.label), id))),
            Kind::Head => {}
        }
    }
    out
}

/// The menu a press on row `at` opens, the plugins' parameters given when asked.
fn menu_of(p: &mut Panel, at: i32) -> Vec<(String, usize)> {
    press_on(p, at);
    if std::mem::take(&mut p.out) == vec![(Request::List(1), "params.list", json!({"node": 1}))] {
        assert!(p.take_menu().is_none(), "not before the parameters are read");
        p.reply(Request::List(1), Ok(listed()));
    }
    choices(&p.take_menu().expect("a menu").1)
}

#[test]
fn a_press_on_a_control_opens_what_it_may_play() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    p.graph(&graph());
    p.out.clear();
    let menu = menu_of(&mut p, 2);
    let labels: Vec<&str> = menu.iter().map(|m| m.0.as_str()).collect();
    assert_eq!(labels, ["Default", "Plugin parameter > Keys: Synth > Drive", "Control > Swell", "Part level > Keys", "Part level > Hall", "Part mute > Keys", "Part mute > Hall", "Part send > Keys to Hall", "Plugin bypass > Keys: Synth", "Scene > By value", "Scene > Verse"], "a knob: no read-only parameter, no transport");
    // Each choice says it to the engine, for that control.
    let mut asked = |label: &str| {
        p.chosen(menu.iter().find(|m| m.0 == label).unwrap().1);
        let (_, method, params) = std::mem::take(&mut p.out).remove(0);
        (method, params)
    };
    assert_eq!(asked("Default"), ("assignments.reset", json!({"control": "knob:2"})));
    assert_eq!(asked("Plugin parameter > Keys: Synth > Drive"), ("assignments.set", json!({"control": "knob:2", "kind": "parameter", "node": 1, "param": 5})));
    assert_eq!(asked("Part send > Keys to Hall"), ("assignments.set", json!({"control": "knob:2", "kind": "sendLevel", "id": 10, "bus": 11})));
    assert_eq!(asked("Plugin bypass > Keys: Synth"), ("assignments.set", json!({"control": "knob:2", "kind": "bypass", "node": 1})));
    p.chosen(999); // no such choice
    assert!(p.out.is_empty());
    // A control left at its default has none to go back to; a button plays the transport and Panic, and no scene by value.
    let menu = menu_of(&mut p, 1);
    assert_ne!(menu[0].0, "Default");
    let menu = menu_of(&mut p, 3);
    assert!(menu.iter().any(|m| m.0 == "Panic") && !menu.iter().any(|m| m.0 == "Scene > By value"));
    p.chosen(menu.iter().find(|m| m.0 == "Play / Stop").unwrap().1);
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::Assign, "assignments.set", json!({"control": "button:1", "kind": "transport"}))]);
    p.reply(Request::Assign, Ok(json!({"accepted": true})));
    assert_eq!((message(&s.ui).as_str(), std::mem::take(&mut p.out)), ("Assigned", read_again(0)));
    p.reply(Request::Reset, Ok(json!({"accepted": true})));
    assert_eq!((message(&s.ui).as_str(), std::mem::take(&mut p.out)), ("Back to the default", read_again(0)));
}

#[test]
fn learn_opens_the_menu_of_the_next_control_moved() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    p.graph(&graph());
    p.out.clear();
    let moved = |control: &str, touches: u64| json!({"touched": control, "touches": touches});
    p.controllers(&moved("knob:2", 3));
    assert!(p.out.is_empty(), "nothing is learned until asked");
    p.bar_tool(1);
    assert!(p.bar_tools()[1].on && message(&s.ui) == "Move a control on the panel");
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::Touches, "controllers.get", json!({}))]);
    p.controllers(&moved("knob:1", 4));
    p.reply(Request::Touches, Ok(moved("knob:1", 4)));
    p.controllers(&moved("knob:1", 4));
    assert!(p.out.is_empty(), "what was moved before is not learned");
    p.controllers(&moved("knob:2", 5));
    assert!(!p.bar_tools()[1].on, "one control is learned");
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::List(1), "params.list", json!({"node": 1}))]);
    // A plugin that gives no list does not hold the menu up.
    p.reply(Request::List(1), Err(crate::client::Error { code: -32602, message: "unknown node".into(), data: Default::default() }));
    let (title, items) = p.take_menu().expect("the control's menu");
    assert_eq!((title.as_str(), choices(&items)[0].0.as_str()), ("Knob 2", "Default"));
    // A control with no row here is said; Cancel ends Learn and stays.
    p.bar_tool(1);
    p.reply(Request::Touches, Ok(moved("knob:2", 5)));
    p.controllers(&moved("ribbon:9", 6));
    assert_eq!(message(&s.ui), "Ribbon 9 takes no assignment here");
    p.bar_tool(1);
    assert_eq!(p.act(Action::Cancel(None)), Outcome::Stay);
    assert!(!p.bar_tools()[1].on);
}

#[test]
fn assignments_of_controls_this_device_lacks_are_shown_and_reset() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    p.graph(&graph());
    p.out.clear();
    p.reply(Request::Assigned, Ok(json!({"assignments": [
        {"control": "knob:2", "kind": "parameter", "node": 1, "param": 5, "id": 0, "part": 0},
        {"control": "fader:9", "kind": "parameter", "node": 1, "param": 5, "id": 0, "part": 0},
        {"control": "fader:9", "kind": "partLevel", "node": 0, "param": 0, "id": 10, "part": 0},
        {"control": "pedal:3", "kind": "sendLevel", "node": 0, "param": 0, "id": 10, "bus": 11, "part": 0},
    ]})));
    assert_eq!(rows(&s.ui)[5], ("Fader 9".into(), "A plugin's parameter".into(), "Not on this device · +1 more targets".into(), true));
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::List(1), "params.list", json!({"node": 1}))], "its name is read");
    p.reply(Request::List(1), Ok(listed()));
    assert_eq!(rows(&s.ui)[5].1, "Synth: Drive");
    assert_eq!(rows(&s.ui)[6], ("Pedal 3".into(), "Keys to Hall".into(), "Not on this device".into(), true));
    assert_eq!(rows(&s.ui)[7].0, "Keys", "then the parts, as before");
    let menu = menu_of(&mut p, 5);
    assert_eq!(menu.len(), 1, "it is only put back");
    p.chosen(menu[0].1);
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::Reset, "assignments.reset", json!({"control": "fader:9"}))]);
    // Gone from the Performance, gone from the list.
    p.reply(Request::Assigned, Ok(json!({"assignments": []})));
    assert_eq!(rows(&s.ui)[5].0, "Keys");
}

#[test]
fn the_dial_follows_a_part_and_the_bar_takes_its_mapping_up() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    assert!(!p.bar_tools()[0].enabled, "no part, nothing to take up");
    p.bar_tool(0);
    assert!(p.out.is_empty());
    // A press on the first row starts the change; the dial steps the part: the Performance, Keys, Lead.
    p.tap(0);
    p.step_row(0, 1);
    assert_eq!(std::mem::take(&mut p.out), read_again(10));
    assert_eq!(rows(&s.ui)[0].1, "Keys");
    assert!(p.bar_tools()[0].enabled);
    p.bar_tool(0);
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::TakeUp, "assignments.takeUp", json!({"part": 10}))]);
    p.reply(Request::TakeUp, Ok(json!({"added": 3})));
    assert_eq!(message(&s.ui), "Took up 3 controls");
    assert_eq!(p.out, read_again(10), "and what the controls play now is read again");
    p.out.clear();
    p.reply(Request::TakeUp, Ok(json!({"added": 0})));
    assert_eq!(message(&s.ui), "Nothing new to take up");
    // A part that is removed is followed no more.
    p.out.clear();
    p.graph(&json!({"parts": [{"id": 11, "name": "Lead"}]}));
    assert_eq!(p.out, read_again(0));
    // Cancel drops the cursor, then goes back.
    p.act(Action::Cancel(None)); // the change ends
    p.act(Action::Cancel(None)); // the cursor goes
    assert_eq!(p.act(Action::Cancel(None)), Outcome::Back);
}

#[test]
fn a_refusal_is_said() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    p.reply(Request::Reset, Err(crate::client::Error { code: -32003, message: "not a physical control".into(), data: Default::default() }));
    assert_eq!(message(&s.ui), "The engine refused: not a physical control");
}

/// On the shell, by the dial and buttons alone: the bar's Learn, a control moved on the panel, its menu, a choice.
#[test]
fn a_control_is_learned_on_the_shell_without_touch() {
    let mut f = super::bar::play_on_the_shell("panel-learn", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph());
    let serve = |f: &mut Fixture| {
        let mut saw = vec![];
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
            saw.push((r["method"].as_str().unwrap_or_default().to_string(), r["params"].clone()));
            let result = match r["method"].as_str().unwrap_or_default() {
                "graph.get" => graph(),
                "assignments.controls" => controls(),
                "params.list" => listed(),
                "controllers.get" => json!({"touched": "knob:1", "touches": 4}),
                "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
                "edit.history" => json!({"undo": "", "redo": ""}),
                "parts.meters" => json!({"meters": []}),
                _ => json!({}),
            };
            f.reply(&r, json!({"result": result}));
        }
        saw
    };
    serve(&mut f);
    let ui = f.screen.ui.clone_strong();
    shell::goto(shell::Screen::Panel);
    serve(&mut f);
    shell::act(Action::Move { pane: Some(2), by: 1 });
    for _ in 0..20 {
        if ui.global::<crate::Bar>().get_actions().iter().any(|a| a.label == "Learn" && a.cursor) {
            break;
        }
        shell::act(Action::Move { pane: None, by: 1 });
    }
    shell::act(Action::Confirm(None));
    serve(&mut f);
    assert_eq!(message(&ui), "Move a control on the panel");
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"touched": "button:1", "touches": 5, "positions": [], "navigation": {}, "waiting": []}})));
    f.pump();
    serve(&mut f);
    let menu = ui.global::<crate::MenuState>();
    assert!(menu.get_open());
    assert_eq!(menu.get_title(), "Button 1");
    shell::act(Action::End(1)); // the last choice: Panic
    shell::act(Action::Confirm(None));
    let mut sent = serve(&mut f);
    assert!(sent.iter().any(|(m, _)| m == "graph.get"), "the engine announces no assignment, so Play is read again");
    sent.retain(|(m, _)| m == "assignments.set");
    let sent: Vec<_> = sent.into_iter().map(|(_, p)| p).collect();
    assert_eq!(sent, [json!({"control": "button:1", "kind": "panic", "id": 0})]);
    assert_eq!(message(&ui), "Assigned");
}
