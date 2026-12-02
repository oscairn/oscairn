// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Panel screen (issues #287 and #15): every control with what it plays, marked default, custom or
//! replaced, a press back to the default, the part the controls follow, and the bar's take-up of that
//! part's mapping, each as the engine's `assignments.controls`, `assignments.reset` and
//! `assignments.takeUp` (docs/control-protocol.md). Under Follows one row per part shows how it takes
//! the functioned control assigned to it, its own `input.receive` for that control's function
//! (`own` Replace, `all` Both, `none` Off); the dial steps it by `parts.input` for that part only.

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
fn the_dial_steps_how_a_part_takes_a_control_assigned_to_it() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    // Keys took the mod wheel as its own mapping (Replace, its receive is own). A step goes Both:
    // the engine is asked to set the part's receive (`parts.input`), not the assignment.
    p.step_row(5, 1);
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::Take, "parts.input",
        json!({"part": 10, "input": keys_input(json!({}))}))], "Replace steps to Both (all is the default, left out), for that part's receive only");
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
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::Take, "parts.input",
        json!({"part": 10, "input": keys_input(json!({"modulation": "none"}))}))], "Both steps to Off");
    // A part that never took a control has nothing to take, so its dial says nothing.
    p.out.clear();
    p.step_row(3, 1);
    assert!(p.out.is_empty(), "an Off part with no control assigned changes nothing");
}

#[test]
fn a_press_on_a_control_goes_back_to_its_default() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    p.tap(2);
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::Reset, "assignments.reset", json!({"control": "knob:2"}))], "a replaced control resets");
    p.tap(1);
    assert!(p.out.is_empty() && message(&s.ui) == "Already the default", "a default has nothing to reset");
    p.tap(4);
    assert_eq!(p.out.len(), 1, "a function with a Sound's own mapping resets too (the Sound's goes)");
    p.out.clear();
    p.reply(Request::Reset, Ok(json!({"accepted": true})));
    assert_eq!(p.out, vec![(Request::Controls, "assignments.controls", json!({"part": 0}))], "the list is read again after a reset");
    assert_eq!(message(&s.ui), "Back to the default");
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
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::Controls, "assignments.controls", json!({"part": 10}))]);
    assert_eq!(rows(&s.ui)[0].1, "Keys");
    assert!(p.bar_tools()[0].enabled);
    p.bar_tool(0);
    assert_eq!(std::mem::take(&mut p.out), vec![(Request::TakeUp, "assignments.takeUp", json!({"part": 10}))]);
    p.reply(Request::TakeUp, Ok(json!({"added": 3})));
    assert_eq!(message(&s.ui), "Took up 3 controls");
    assert_eq!(p.out, vec![(Request::Controls, "assignments.controls", json!({"part": 10}))], "and what the controls play now is read again");
    p.out.clear();
    p.reply(Request::TakeUp, Ok(json!({"added": 0})));
    assert_eq!(message(&s.ui), "Nothing new to take up");
    // A part that is removed is followed no more.
    p.out.clear();
    p.graph(&json!({"parts": [{"id": 11, "name": "Lead"}]}));
    assert_eq!(p.out, vec![(Request::Controls, "assignments.controls", json!({"part": 0}))]);
    // Cancel drops the cursor, then goes back.
    p.act(Action::Cancel(None)); // the change ends
    p.act(Action::Cancel(None)); // the cursor goes
    assert_eq!(p.act(Action::Cancel(None)), Outcome::Back);
}

#[test]
fn a_refusal_is_said() {
    let mut s = Screen::sized(1280, 900);
    let mut p = panel(&mut s);
    p.reply(Request::Reset, Err(crate::client::Error { code: -32003, message: "not a physical control".into() }));
    assert_eq!(message(&s.ui), "The engine refused: not a physical control");
}
