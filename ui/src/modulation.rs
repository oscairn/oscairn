// SPDX-License-Identifier: AGPL-3.0-or-later
//! What modulates a plugin's parameters, for its page (RFC 0011 step 5): plugin lanes mapped to a parameter (`graph.get`
//! `mappings`), controls with a target on it, named with what drives them (a lane, a wheel, aftertouch, another control),
//! and the physical controls assigned to it (`assignments.get`). What a knob plays only by default (the role banks) is
//! left out: every parameter has that.

use crate::knobs::{Override, Target};
use crate::play_controls::control_name;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// One control: its name, the lane driving it, and what it sets in the scene that plays.
#[derive(Clone, Debug, Default, PartialEq)]
struct Control {
    id: u32,
    name: String,
    lane: Option<(u64, u64)>,
    params: Vec<(u64, u32)>,
    controls: Vec<u32>,
}

/// The lanes and controls of a `graph.get`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wiring {
    /// A lane, by its node and number, as it is said: "LFO Wave".
    lanes: HashMap<(u64, u64), String>,
    /// A lane, and the parameter it is mapped to.
    mappings: Vec<((u64, u64), (u64, u32))>,
    controls: Vec<Control>,
}

/// Each once, in the order found.
fn add(to: &mut Vec<String>, name: String) {
    if !name.is_empty() && !to.contains(&name) {
        to.push(name);
    }
}

impl Wiring {
    pub fn read(graph: &Value) -> Wiring {
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let id = |v: &Value| v.as_u64();
        let small = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
        let mut lanes = HashMap::new();
        for n in graph["nodes"].as_array().into_iter().flatten() {
            let Some(node) = id(&n["id"]) else { continue };
            for l in n["plugin"]["lanes"].as_array().into_iter().flatten() {
                if let Some(lane) = id(&l["lane"]) {
                    lanes.insert((node, lane), format!("{} {}", n["name"].as_str().unwrap_or_default(), l["name"].as_str().unwrap_or_default()).trim().to_string());
                }
            }
        }
        let mappings = list(&graph["mappings"]).iter().filter_map(|m| Some(((id(&m["from"])?, id(&m["lane"])?), (id(&m["to"])?, small(&m["param"])?)))).collect();
        let scene = id(&graph["scene"]);
        let controls = list(&graph["controls"])
            .iter()
            .filter_map(|c| {
                let mut control = Control { id: small(&c["id"])?, name: c["name"].as_str().unwrap_or_default().into(), lane: id(&c["source"]["node"]).zip(id(&c["source"]["lane"])), ..Control::default() };
                for t in c["targets"].as_array().into_iter().flatten() {
                    // Off in the scene that plays: it moves nothing now.
                    if scene.is_some() && t["offIn"].as_array().is_some_and(|off| off.iter().any(|s| id(s) == scene)) {
                        continue;
                    }
                    match t["kind"].as_str() {
                        Some("parameter") => control.params.extend(id(&t["node"]).zip(small(&t["param"]))),
                        Some("control") => control.controls.extend(small(&t["control"])),
                        _ => {}
                    }
                }
                Some(control)
            })
            .collect();
        Wiring { lanes, mappings, controls }
    }

    /// What modulates each parameter of `node`: "LFO Wave, Wobble (Aftertouch 1)". One nothing modulates is not in it.
    pub fn sources(&self, assignments: &[Override], node: u64) -> HashMap<u32, String> {
        let mut found: HashMap<u32, Vec<String>> = HashMap::new();
        for (lane, (_, param)) in self.mappings.iter().filter(|m| m.1 .0 == node) {
            add(found.entry(*param).or_default(), self.lane(lane));
        }
        for c in &self.controls {
            for (_, param) in c.params.iter().filter(|p| p.0 == node) {
                let drivers = self.drivers(c, assignments);
                add(found.entry(*param).or_default(), if drivers.is_empty() { c.name.clone() } else { format!("{} ({})", c.name, drivers.join(", ")) });
            }
        }
        for a in assignments {
            if let Target::Parameter { node: to, param } = a.target {
                if to == node {
                    add(found.entry(param).or_default(), control_name(&a.control));
                }
            }
        }
        found.into_iter().filter(|f| !f.1.is_empty()).map(|(param, names)| (param, names.join(", "))).collect()
    }

    fn lane(&self, lane: &(u64, u64)) -> String {
        self.lanes.get(lane).filter(|l| !l.is_empty()).cloned().unwrap_or_else(|| "Lane".into())
    }

    /// What drives a control, through any controls that set it. The engine refuses controls in a loop; one is still
    /// visited once, whatever the graph says.
    fn drivers(&self, control: &Control, assignments: &[Override]) -> Vec<String> {
        let mut names = vec![];
        let mut seen = HashSet::from([control.id]);
        let mut next = vec![control];
        while let Some(c) = next.pop() {
            let before = next.len();
            let mut driven = false;
            if let Some(lane) = &c.lane {
                add(&mut names, self.lane(lane));
                driven = true;
            }
            for a in assignments.iter().filter(|a| a.target == Target::Control(c.id)) {
                add(&mut names, control_name(&a.control));
                driven = true;
            }
            next.extend(self.controls.iter().filter(|p| p.controls.contains(&c.id) && seen.insert(p.id)));
            // A control over it that nothing else drives is its own source: a knob on the screen.
            if !driven && next.len() == before && c.id != control.id {
                add(&mut names, c.name.clone());
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target(kind: &str, node: u64, param: u64, control: u64, off: &[u64]) -> Value {
        json!({"kind": kind, "node": node, "param": param, "control": control, "offIn": off})
    }

    fn graph() -> Value {
        json!({
            "scene": 2,
            "nodes": [{"id": 9, "name": "LFO", "plugin": {"lanes": [{"lane": 0, "name": "Wave"}, {"lane": 1, "name": "Step"}]}}, {"id": 4, "name": "Synth", "plugin": {"lanes": []}}],
            "mappings": [{"from": 9, "lane": 1, "to": 4, "param": 2}, {"from": 9, "lane": 1, "to": 5, "param": 3}],
            "controls": [
                {"id": 1, "name": "Wobble", "source": {"node": 9, "lane": 0}, "targets": [target("parameter", 4, 1, 0, &[])]},
                {"id": 2, "name": "Bright", "source": null, "targets": [target("parameter", 4, 2, 0, &[]), target("parameter", 4, 7, 0, &[2]), target("parameter", 5, 1, 0, &[])]},
                {"id": 3, "name": "Super", "source": null, "targets": [target("control", 0, 0, 2, &[])]},
                {"id": 4, "name": "Plain", "source": null, "targets": [target("parameter", 4, 5, 0, &[]), target("partLevel", 4, 6, 0, &[])]},
            ],
        })
    }

    fn assigned(list: Value) -> Vec<Override> {
        Override::parse(&json!({ "assignments": list }))
    }

    #[test]
    fn a_parameter_names_its_lanes_controls_and_physical_controls() {
        let a = assigned(json!([
            {"control": "aftertouch:1", "kind": "parameter", "node": 4, "param": 1, "id": 0, "part": 10},
            {"control": "wheel:2", "kind": "control", "node": 0, "param": 0, "id": 3, "part": 0},
            {"control": "knob:1", "kind": "parameter", "node": 5, "param": 1, "id": 0, "part": 0},
            {"control": "button:1", "kind": "panic", "node": 4, "param": 1, "id": 0, "part": 0},
        ]));
        let s = Wiring::read(&graph()).sources(&a, 4);
        let mut got: Vec<(u32, &str)> = s.iter().map(|(p, t)| (*p, t.as_str())).collect();
        got.sort_unstable();
        assert_eq!(got, [(1, "Wobble (LFO Wave), Aftertouch 1"), (2, "LFO Step, Bright (Wheel 2)"), (5, "Plain")], "7 is off in the scene that plays");
        // With nothing driving Super, it is what drives Bright.
        assert_eq!(Wiring::read(&graph()).sources(&[], 4)[&2], "LFO Step, Bright (Super)");
    }

    #[test]
    fn a_broken_graph_and_controls_in_a_loop_end() {
        for g in [json!(null), json!([]), json!({"nodes": 3, "mappings": "x", "controls": {"a": 1}}), json!({"nodes": [{"id": -1}], "mappings": [{"from": 1}], "controls": [null, {"id": 1u64 << 40}, {"id": 1, "targets": [7]}]})] {
            assert!(Wiring::read(&g).sources(&[], 4).is_empty(), "{g}");
        }
        let g = json!({"controls": [
            {"id": 1, "name": "A", "targets": [target("control", 0, 0, 2, &[]), target("parameter", 4, 1, 0, &[])]},
            {"id": 2, "name": "B", "targets": [target("control", 0, 0, 1, &[]), target("control", 0, 0, 2, &[])]},
        ], "mappings": [{"from": 8, "lane": 0, "to": 4, "param": 1}]});
        assert_eq!(Wiring::read(&g).sources(&[], 4)[&1], "Lane, A (B)", "a lane nothing names is still said");
    }
}
