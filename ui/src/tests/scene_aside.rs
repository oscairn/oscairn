// SPDX-License-Identifier: AGPL-3.0-or-later
//! The parameters scenes leave alone (issue #317, src/aside.rs): the list from the Scene screen and from the chain, by
//! the dial and by touch, against a fake engine that keeps `sceneUntouched` as the real one does.

use super::bar::play_on_the_shell;
use super::*;
use crate::aside::{Act, Aside, Level};

const AUTO: u64 = 1 << 5;

fn param(id: u64, name: &str, module: &str, flags: u64, role: &str) -> serde_json::Value {
    json!({"id": id, "name": name, "module": module, "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.0, "stepped": false, "flags": flags, "role": role})
}

fn list(node: u64) -> serde_json::Value {
    json!({"node": node, "parameters": match node {
        1 => vec![
            param(1, "Pitch", "Oscillator 1", AUTO, ""),
            param(2, "Detune", "Oscillator 1", AUTO, ""),
            param(3, "Attack", "Envelope/Amp", AUTO, "attack"),
            param(4, "Expression", "Pedals", AUTO, ""),
            param(5, "Swell", "Pedals", AUTO, ""),
            param(6, "Volume", "Output", AUTO, "level"),
            param(7, "Meter", "Output", AUTO | 1 << 3, ""), // read only
            param(8, "Seed", "Output", AUTO | 1 << 2, ""),  // hidden from the plugin's pages, recalled all the same
        ],
        3 => vec![param(1, "Size", "", AUTO, ""), param(2, "Mix", "", AUTO, "mix"), param(3, "Quality", "", 0, "")], // the last not automatable
        4 => vec![param(1, "Volume", "", AUTO, "level")],
        _ => vec![],
    }})
}

fn graph() -> serde_json::Value {
    let mut g = play_graph();
    g["scenes"] = json!([{"id": 2, "name": "Chorus", "scope": ["mix", "parameters"], "glide": 0, "curve": "linear", "launch": "now", "parts": [], "values": []}]);
    g["sceneUntouched"] = json!([{"node": 3, "param": 2}]);
    g
}

/// Answers everything the shell asks until it is quiet, `scenes.untouched` kept in the graph; the methods and
/// parameters of the edits and the lists asked.
fn serve(f: &mut Fixture, g: &mut serde_json::Value) -> Vec<(String, serde_json::Value)> {
    let mut saw = vec![];
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(60)) {
        let (method, params) = (r["method"].as_str().unwrap().to_string(), r["params"].clone());
        let result = match method.as_str() {
            "graph.get" => g.clone(),
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "edit.history" => json!({"undo": "", "redo": ""}),
            "library.query" => json!({"items": [], "total": 0}),
            "session.status" => json!({"midiInputs": [], "midiOutputs": []}),
            "window.info" => json!({"available": false}),
            "params.list" => {
                saw.push((method, params.clone()));
                list(params["node"].as_u64().unwrap())
            }
            "scenes.untouched" => {
                if let Some(p) = params.get("parameters") {
                    g["sceneUntouched"] = p.clone();
                }
                if let Some(p) = params.get("parts") {
                    g["sceneUntouchedParts"] = p.clone();
                }
                saw.push((method, params));
                json!({"accepted": true})
            }
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
    saw
}

fn rows(f: &Fixture) -> Vec<(String, String)> {
    f.screen.ui.global::<crate::PartState>().get_rows().iter().map(|r| (r.label.to_string(), r.value.to_string())).collect()
}

fn info(f: &Fixture) -> Vec<String> {
    f.screen.ui.global::<crate::PartState>().get_info().iter().map(|l| l.text.to_string()).collect()
}

/// The dial to the row called `label`, then a press.
fn press(f: &mut Fixture, label: &str) {
    let state = |f: &Fixture| f.screen.ui.global::<crate::PartState>().get_rows();
    let to = state(f).iter().position(|r| r.label == label).unwrap_or_else(|| panic!("no row {label} in {:?}", rows(f)));
    while state(f).iter().position(|r| r.cursor) != Some(to) {
        let by = if state(f).iter().position(|r| r.cursor).is_some_and(|at| at > to) { -1 } else { 1 };
        shell::act(Action::Move { pane: None, by });
    }
    shell::act(Action::Confirm(None));
}

fn row(label: &str, value: &str) -> (String, String) {
    (label.into(), value.into())
}

fn untouched(keys: &[(u64, u64)]) -> (String, serde_json::Value) {
    ("scenes.untouched".into(), json!({"parameters": keys.iter().map(|(n, p)| json!({"node": n, "param": p})).collect::<Vec<_>>()}))
}

fn untouched_parts(keys: &[(u64, &str)]) -> (String, serde_json::Value) {
    ("scenes.untouched".into(), json!({"parts": keys.iter().map(|(p, k)| json!({"part": p, "kind": k})).collect::<Vec<_>>()}))
}

/// The Scene screen's list, by the dial.
fn opened(name: &str) -> (Fixture, serde_json::Value) {
    let mut g = graph();
    let mut f = play_on_the_shell(name, json!({"id": "p1", "name": "Grand", "unsaved": false}), g.clone());
    serve(&mut f, &mut g);
    f.screen.ui.global::<Bar>().invoke_action(3); // Scene
    serve(&mut f, &mut g);
    assert_eq!(rows(&f)[6], row("Parameters left alone", "1 ›"));
    press(&mut f, "Parameters left alone");
    let asked = serve(&mut f, &mut g);
    assert_eq!(asked, [1, 4, 3].map(|n| ("params.list".to_string(), json!({"node": n}))), "every plugin's, in the parts' order");
    (f, g)
}

#[test]
fn groups_and_single_parameters_are_left_alone_by_the_dial() {
    let (mut f, mut g) = opened("aside-dial");
    // At a glance: per part and plugin, on the left how many, on the right which.
    assert_eq!(
        rows(&f),
        [
            row("Every plugin's output level", "Recalled"),
            row("Keys › Level & sends", "Recalled ›"),
            row("Keys › Rhodes", "Recalled ›"),
            row("Bass › Level & sends", "Recalled ›"),
            row("Bass › Bass", "Recalled ›"),
            row("Reverb › Level & sends", "Recalled ›"),
            row("Reverb › Hall", "1 of 2 left alone ›"),
        ]
    );
    assert_eq!(info(&f), ["Every scene leaves alone", "Reverb › Hall", "Mix"]);
    assert_eq!(title(&f.screen.ui), "Chorus › Parameters left alone");
    // A plugin's groups, as its pages; the meter cannot be recalled, the hidden one is not lost.
    press(&mut f, "Keys › Rhodes");
    assert_eq!(rows(&f), ["All parameters", "Oscillator 1", "Envelope", "Pedals", "Output", "Not on its pages"].map(|l| row(l, if l == "All parameters" { "Recalled" } else { "Recalled ›" })));
    // The pedals in one press, the others kept.
    press(&mut f, "Pedals");
    assert_eq!(title(&f.screen.ui), "Chorus › Parameters left alone › Rhodes › Pedals");
    assert_eq!(rows(&f), [row("All of Pedals", "Recalled"), row("Expression", "Recalled"), row("Swell", "Recalled")]);
    press(&mut f, "All of Pedals");
    assert_eq!(rows(&f), [row("All of Pedals", "Left alone"), row("Expression", "Left alone"), row("Swell", "Left alone")], "shown at once");
    assert_eq!(serve(&mut f, &mut g), [untouched(&[(3, 2), (1, 4), (1, 5)])]);
    assert_eq!(rows(&f)[0], row("All of Pedals", "Left alone"), "and as the engine then has it");
    // One of them taken back; then the group's switch leaves the rest alone too, and once more takes all back.
    press(&mut f, "Swell");
    assert_eq!(serve(&mut f, &mut g), [untouched(&[(3, 2), (1, 4)])]);
    assert_eq!(rows(&f)[0], row("All of Pedals", "1 of 2 left alone"));
    press(&mut f, "All of Pedals");
    assert_eq!(serve(&mut f, &mut g), [untouched(&[(3, 2), (1, 4), (1, 5)])]);
    press(&mut f, "All of Pedals");
    assert_eq!(serve(&mut f, &mut g), [untouched(&[(3, 2)])]);
    assert!(f.screen.ui.global::<crate::PartState>().get_message().contains("its value now in every scene"), "what taking back does is said");
    press(&mut f, "Expression");
    serve(&mut f, &mut g);
    // EXIT goes up a level at a time, the cursor where it was.
    shell::act(Action::Cancel(None));
    let state = f.screen.ui.global::<crate::PartState>().get_rows();
    assert_eq!(state.iter().find(|r| r.cursor).map(|r| (r.label.to_string(), r.value.to_string())), Some(row("Pedals", "1 of 2 left alone ›")));
    // The whole plugin.
    press(&mut f, "All parameters");
    assert_eq!(serve(&mut f, &mut g), [untouched(&[(3, 2), (1, 4), (1, 1), (1, 2), (1, 3), (1, 5), (1, 6), (1, 8)])], "not the read-only meter");
    assert_eq!(info(&f), ["Every scene leaves alone", "Keys › Rhodes", "All parameters", "Reverb › Hall", "Mix"]);
    shell::act(Action::Cancel(None));
    assert_eq!(rows(&f)[2], row("Keys › Rhodes", "Left alone ›"));
    shell::act(Action::Cancel(None));
    assert_eq!(rows(&f)[6], row("Parameters left alone", "8 ›"), "the setup again");
    shell::act(Action::Cancel(None));
    assert_eq!(f.screen.ui.get_screen(), 3, "Play");
}

#[test]
fn every_plugins_output_level_is_one_switch() {
    let (mut f, mut g) = opened("aside-levels");
    press(&mut f, "Every plugin's output level");
    assert_eq!(serve(&mut f, &mut g), [untouched(&[(3, 2), (1, 6), (4, 1)])], "the parameters whose role is level, in every part");
    assert_eq!(
        rows(&f)[..5],
        [
            row("Every plugin's output level", "Left alone"),
            row("Keys › Level & sends", "Recalled ›"),
            row("Keys › Rhodes", "1 of 7 left alone ›"),
            row("Bass › Level & sends", "Recalled ›"),
            row("Bass › Bass", "Left alone ›"),
        ]
    );
}

#[test]
fn a_tap_does_what_a_press_does_and_a_refusal_is_undone() {
    let (mut f, mut g) = opened("aside-touch");
    let ui = f.screen.ui.clone_strong();
    let part = ui.global::<crate::PartState>();
    part.invoke_tapped(6); // Hall: one group, so its parameters at once
    assert_eq!(rows(&f), [row("All parameters", "1 of 2 left alone"), row("Size", "Recalled"), row("Mix", "Left alone")], "not the one that cannot be automated");
    part.invoke_tapped(1);
    assert_eq!(rows(&f)[1], row("Size", "Left alone"));
    loop {
        let r = f.engine.request();
        if r["method"] == "scenes.untouched" {
            f.reply(&r, json!({"error": {"code": -32602, "message": "unknown parameter"}}));
            break;
        }
        f.reply(&r, json!({"result": {}}));
    }
    assert!(part.get_message().contains("unknown parameter"));
    serve(&mut f, &mut g);
    assert_eq!(rows(&f)[1], row("Size", "Recalled"), "as the engine has it");
}

#[test]
fn the_list_follows_the_graph_while_it_is_shown() {
    let (mut f, mut g) = opened("aside-follows");
    press(&mut f, "Keys › Rhodes");
    press(&mut f, "Pedals");
    let changed = |f: &mut Fixture| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
    };
    // An undo, or another editor.
    g["sceneUntouched"] = json!([{"node": 1, "param": 5}]);
    changed(&mut f);
    assert!(serve(&mut f, &mut g).is_empty(), "the lists are kept");
    assert_eq!(rows(&f)[2], row("Swell", "Left alone"));
    // The plugin's parameters changed: its list alone is read again.
    g["nodes"][0]["parameterRevision"] = json!(9);
    changed(&mut f);
    assert_eq!(serve(&mut f, &mut g), [("params.list".to_string(), json!({"node": 1}))]);
    // The plugin removed: back at the plugins.
    g["nodes"].as_array_mut().unwrap().remove(0);
    g["parts"][0]["chain"] = json!([]);
    g["sceneUntouched"] = json!([]);
    changed(&mut f);
    serve(&mut f, &mut g);
    assert_eq!(
        rows(&f).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        [
            "Every plugin's output level",
            "Keys › Level & sends",
            "Bass › Level & sends",
            "Bass › Bass",
            "Reverb › Level & sends",
            "Reverb › Hall",
        ]
    );
    assert_eq!(info(&f)[1], "Nothing: they recall every parameter");
}

#[test]
fn the_chain_opens_one_plugins_and_back_returns_to_it() {
    let mut g = graph();
    let mut f = play_on_the_shell("aside-chain", json!({"id": "p1", "name": "Grand", "unsaved": false}), g.clone());
    serve(&mut f, &mut g);
    let ui = f.screen.ui.clone_strong();
    ui.global::<crate::PlayState>().invoke_part_tapped(0);
    serve(&mut f, &mut g);
    super::part_page::choose(&ui, "Insert effects…", "", &mut |key, by| {
        shell::act(if key == "confirm" { Action::Confirm(None) } else { Action::Move { pane: None, by: by as i32 } });
        serve(&mut f, &mut g);
    });
    assert_eq!(ui.get_screen(), shell::Screen::Chain as i32);
    press(&mut f, "1. Rhodes");
    serve(&mut f, &mut g);
    press(&mut f, "Scene controls...");
    assert_eq!(serve(&mut f, &mut g), [("params.list".to_string(), json!({"node": 1}))], "that plugin's alone");
    assert_eq!(title(&ui), "Parameters left alone › Rhodes");
    assert_eq!(rows(&f)[1], row("Oscillator 1", "Recalled ›"));
    press(&mut f, "All parameters");
    assert_eq!(serve(&mut f, &mut g)[0].0, "scenes.untouched");
    shell::act(Action::Cancel(None));
    serve(&mut f, &mut g);
    assert_eq!(ui.get_screen(), shell::Screen::Chain as i32, "Back is the chain");
    assert!(rows(&f).iter().any(|r| r.0 == "Scene controls..."), "at the plugin's actions");
}

#[test]
fn the_list_at_rest_costs_no_request_and_no_frame() {
    let (mut f, mut g) = opened("aside-idle");
    serve(&mut f, &mut g);
    f.screen.frame();
    f.screen.frame();
    assert_eq!(f.screen.frame(), None, "nothing is drawn at rest");
    std::thread::sleep(std::time::Duration::from_millis(1200));
    slint::platform::update_timers_and_animations();
    assert!(f.engine.try_request(std::time::Duration::from_millis(500)).is_none(), "nothing is asked at rest");
}

// The keyboard's 1280x720 at 1.55 and a desktop window, in target/screens as scene-aside-*.png.
#[test]
fn pictures_of_the_parameters_left_alone() {
    let (mut f, mut g) = opened("aside-pics");
    let mut take = |f: &mut Fixture, what: &str| {
        for (window, w, h, scale) in [("fantom", 1280, 720, 1.55f32), ("desktop", 1600, 1000, 1.)] {
            f.screen.resize(w, h);
            f.screen.set_scale(scale);
            f.screen.frame();
            serve(f, &mut g);
            f.screen.frame();
            png(&f.screen, &format!("scene-aside-{window}-{what}"));
        }
    };
    take(&mut f, "plugins");
    press(&mut f, "Keys › Rhodes");
    press(&mut f, "Pedals");
    press(&mut f, "Expression");
    take(&mut f, "group");
    shell::act(Action::Cancel(None));
    take(&mut f, "plugin");
}

#[test]
fn a_splits_own_plugins_are_left_out_and_one_list_is_asked_at_a_time() {
    let mut a = Aside::default();
    a.graph(&json!({
        "nodes": [{"id": 1, "name": "Synth"}, {"id": 2, "name": "Delay"}, {"id": 7, "name": "Split"}, {"id": 8, "name": "Join"}, {"id": 9, "name": "Shared"}],
        "parts": [{"id": 1, "name": "Keys", "chain": [1, {"split": 4}], "splits": [{"id": 4, "splitter": 7, "joiner": 8, "lanes": [{"chain": [2]}, {"chain": []}]}]}],
    }));
    let mut asked = vec![];
    while let Some(node) = a.ask(&Level::Plugins) {
        assert_eq!(a.ask(&Level::Plugins), None, "one out at a time");
        assert!(!a.ready(&Level::Plugins));
        asked.push(node);
        a.listed(99, &json!({})); // another's answer is not this one's
        a.listed(node, &if node == 2 { serde_json::Value::Null } else { json!({"parameters": [param(1, "Gain", "", AUTO, "")]}) });
    }
    assert_eq!(asked, [1, 2, 9], "not the Split and Join plugins, which no scene touches");
    assert!(a.ready(&Level::Plugins));
    let labels: Vec<_> = a.rows(&Level::Plugins).into_iter().map(|(r, act)| (r.label.to_string(), r.value.to_string(), act != Act::Nothing)).collect();
    assert_eq!(
        labels,
        [
            ("Keys › Level & sends".into(), "Recalled ›".into(), true),
            ("Keys › Synth".into(), "Recalled ›".into(), true),
            ("Keys › Delay".into(), "Nothing to recall".into(), false),
            ("Shared".into(), "Recalled ›".into(), true),
        ],
        "the part mix row and its plugins, the one outside every part by its name; a refused list has nothing"
    );
}

#[test]
fn part_level_and_sends_are_left_alone_by_dial_and_touch() {
    let (mut f, mut g) = opened("aside-part-mix");
    // Open Keys › Level & sends via dial.
    press(&mut f, "Keys › Level & sends");
    assert_eq!(title(&f.screen.ui), "Chorus › Parameters left alone › Keys › Level & sends");
    assert_eq!(
        rows(&f),
        [row("Level & sends", "Recalled"), row("Level & pan", "Recalled"), row("Sends", "Recalled")]
    );
    // Toggle Level & pan via dial.
    press(&mut f, "Level & pan");
    assert_eq!(rows(&f), [row("Level & sends", "1 of 2 left alone"), row("Level & pan", "Left alone"), row("Sends", "Recalled")]);
    assert_eq!(serve(&mut f, &mut g), [untouched_parts(&[(10, "level")])]);
    assert_eq!(info(&f), ["Every scene leaves alone", "Keys › Level & sends", "Level & pan", "Reverb › Hall", "Mix"]);

    // Toggle both at once via touch tap on row 0 ("Level & sends").
    let ui = f.screen.ui.clone_strong();
    let part = ui.global::<crate::PartState>();
    part.invoke_tapped(0);
    assert_eq!(rows(&f), [row("Level & sends", "Left alone"), row("Level & pan", "Left alone"), row("Sends", "Left alone")]);
    assert_eq!(serve(&mut f, &mut g), [untouched_parts(&[(10, "level"), (10, "sends")])]);
    assert_eq!(info(&f), ["Every scene leaves alone", "Keys › Level & sends", "Level & sends", "Reverb › Hall", "Mix"]);

    // Back to Plugins list: Keys › Level & sends shows Left alone, and Scene setup counts 3 (1 param + 2 part mix).
    shell::act(Action::Cancel(None));
    assert_eq!(rows(&f)[1], row("Keys › Level & sends", "Left alone ›"));
    shell::act(Action::Cancel(None));
    assert_eq!(rows(&f)[6], row("Parameters left alone", "3 ›"));

    // Re-enter and take all back.
    press(&mut f, "Parameters left alone");
    serve(&mut f, &mut g);
    press(&mut f, "Keys › Level & sends");
    press(&mut f, "Level & sends");
    assert_eq!(serve(&mut f, &mut g), [untouched_parts(&[])]);
    assert_eq!(rows(&f), [row("Level & sends", "Recalled"), row("Level & pan", "Recalled"), row("Sends", "Recalled")]);
}

// A graph read before the switch was answered still has the old list: the rows keep what was sent.
#[test]
fn a_graph_from_before_the_answer_does_not_undo_the_switch() {
    let s = Screen::new();
    tall(&s.ui);
    let mut c = crate::scene::Screen::new(&s.ui);
    c.open_plugin(4, &graph());
    c.shown();
    c.reply(crate::scene::Request::List(4), Ok(list(4)));
    c.tap(0); // All parameters
    let value = || s.ui.global::<crate::PartState>().get_rows().row_data(0).unwrap().value.to_string();
    c.graph(&graph());
    assert_eq!(value(), "Left alone");
    c.reply(crate::scene::Request::Edit, Ok(json!({"accepted": true})));
    c.graph(&graph());
    assert_eq!(value(), "Recalled", "answered: as the engine has it");
}
