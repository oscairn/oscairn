// SPDX-License-Identifier: AGPL-3.0-or-later
//! The part's settings (part.rs) against graph.get's words; the PART page that shows them is part_page.rs's.

use super::*;

pub fn part_graph() -> serde_json::Value {
    json!({
        "nodes": [
            {"id": 1, "name": "Rhodes", "plugin": {"name": "Surge XT"}, "audioInputs": [], "audioOutputs": [{"channels": 2}], "noteInputs": 1, "noteOutputs": 0, "enabled": true},
            {"id": 2, "name": "Chorus", "plugin": {"name": "Chorus"}, "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}], "noteInputs": 0, "noteOutputs": 0, "enabled": false},
            {"id": 3, "name": "Hall", "plugin": {"name": "Verb"}, "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}], "noteInputs": 0, "noteOutputs": 0, "enabled": true},
            {"id": 4, "name": "Bass", "plugin": {"name": "Bassline"}, "audioInputs": [], "audioOutputs": [{"channels": 1}], "noteInputs": 1, "noteOutputs": 0, "enabled": true},
        ],
        "parts": [
            {"id": 10, "name": "Keys", "level": 0.5, "pan": 0.25, "mute": false, "solo": false, "chain": [2, 1], "bus": 0, "sends": [{"bus": 12, "level": 0.5}],
             "from": {"sound": "s1", "name": "Warm Rhodes", "modified": true},
             "input": {"kind": "notes", "port": 0, "devices": [], "maxNotes": 0, "reserve": 0, "priority": 0, "receive": {"sustain": "none"},
                       "zones": [{"keys": [36, 96], "velocities": [0, 1], "channels": 65535, "transpose": -12, "curve": 1, "fixedVelocity": 0}]}},
            {"id": 11, "name": "Low", "level": 1.0, "pan": 0.0, "mute": false, "solo": false, "chain": [4], "bus": 12, "sends": [], "from": null,
             "input": {"kind": "notes", "port": 0, "devices": [], "maxNotes": 0, "reserve": 0, "priority": 0, "receive": {}, "zones": []}},
            {"id": 12, "name": "Reverb", "level": 0.8, "pan": 0.0, "mute": false, "solo": false, "chain": [3], "bus": 0, "sends": [], "input": {"kind": "bus"}},
        ],
        "wires": [], "scenes": [{"id": 1, "name": "Verse"}], "scene": 1, "master": {"level": 1.0, "pan": 0.0},
    })
}

/// The settings of part `id` of `graph`, on a device that offers the on-screen playing keyboard.
pub fn part_screen(graph: &serde_json::Value, id: u32) -> crate::part::Screen {
    let mut part = crate::part::Screen::default();
    part.keys = true;
    part.graph(graph);
    part.open(id);
    part
}

fn harmony(part: &mut crate::part::Screen, scales: &[&str]) {
    let minor = json!({"root": 2, "scale": [0, 2, 3, 5, 7, 8, 10], "name": "Minor"});
    assert!(!part.reply(crate::part::Request::Harmony, Ok(json!({"key": minor, "parts": [], "scales": scales}))));
}

/// The value of the page's parameter `id`, in its words.
fn words(part: &crate::part::Screen, id: u32) -> String {
    let (_, values, texts, _) = part.page();
    let value = values.iter().find(|v| v.0 == id).expect("on the page").1;
    texts[&(id, value.to_bits())].clone()
}

// The part's key (RFC 0033, `harmony.set`): it follows the Performance's (harmony.get names it) until it has a root of its
// own, in the scale the Performance has, and back; a scale of no name shows as custom, and a named one takes its place.
#[test]
fn part_key_follows_the_performance_or_has_its_own_root_and_scale() {
    let (key, scale) = (80, 81);
    let sent = |part: &mut crate::part::Screen, id: u32, value: f64| {
        part.page_set(&[(id, value)]);
        std::mem::take(&mut part.out).into_iter().map(|(_, m, p)| (m, p)).collect::<Vec<_>>()
    };
    let mut part = part_screen(&part_graph(), 10);
    assert_eq!(words(&part, key), "Performance's", "until harmony.get answers");
    harmony(&mut part, &["Major", "Minor"]);
    assert_eq!(words(&part, key), "Performance's (D Minor)");
    assert_eq!(sent(&mut part, key, 1.), [("harmony.set", json!({"part": 10, "key": {"root": 0, "scale": "Minor"}})), ("graph.commit", json!({}))]);
    assert_eq!((words(&part, key), words(&part, scale)), ("C".into(), "Minor".into()));
    assert_eq!(sent(&mut part, key, 0.)[0], ("harmony.set", json!({"part": 10, "key": null})));
    assert_eq!(words(&part, key), "Performance's (D Minor)");
    let mut graph = part_graph();
    graph["parts"][0]["key"] = json!({"root": 7, "scale": [0, 2, 7], "name": null});
    let mut part = part_screen(&graph, 10);
    harmony(&mut part, &["Major", "Minor"]);
    assert_eq!(words(&part, scale), "Custom (0 2 7)");
    assert_eq!(sent(&mut part, scale, 1.)[0], ("harmony.set", json!({"part": 10, "key": {"root": 7, "scale": "Major"}})));
}
