// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0052's mode rule as the host plays it: a picker whose layout filters it on a parameter takes only an item that fits the
//! value, falls back to the built-in when the value changes to one the item does not fit, and gets the value's own item back,
//! also after a save and a load, and when the value is set before the load's first control tick (#792).
#![allow(clippy::panic, clippy::unwrap_used, clippy::indexing_slicing)]
mod common;
use common::{ask, blocks, fixtures, in_json, result, session, Home, Res, Rig, FRAMES};
use oscairn_control::json::Value;
use oscairn_control::JsonRpc;

const LAYOUT: &str = r#"{"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":960,"height":560}},"pages":[{"id":"models","title":"Models","elements":[{"element":"item-picker","id":"filtered","type":"org.kick.test.model","label":"Mode model","maxVersion":1,"filter":{"field":"mode","param":9},"place":{"x":3,"y":0,"w":3,"h":1}}]}]}"#;
const TYPE: &str = r#"{"format":"oscairn.type","version":1,"id":"org.kick.test.model","name":"Model","plural":"Models","recognize":{"folder":".tmodel","document":"model.json","format":"org.kick.test.model"},"storage":"managed","folder":"Items/org.kick.test.model","identity":"id"}"#;
const HALL: &str = r#"{"format":"org.kick.test.model","version":1,"info":{"id":"hall","name":"Hall","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null,"fits":{"mode":2}},"scale":0.5}"#;

fn write(path: &std::path::Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}
fn text(v: Option<&Value>) -> &str {
    match v {
        Some(Value::String(s)) => s,
        other => panic!("a string, not {other:?}"),
    }
}
struct Played {
    s: Rig,
    rpc: JsonRpc,
}
impl Played {
    fn call(&mut self, method: &str, params: &str) -> Res<Value> {
        result(method, &ask(&mut self.rpc, &mut self.s, method, params))
    }
    fn set_mode(&mut self, mode: u32) -> Res {
        self.call("params.set", &format!(r#"{{"values":[{{"node":"stepped","param":9,"value":{mode}}}]}}"#)).map(|_| ())
    }
    /// The filtered picker's item by name.
    fn chosen(&mut self) -> Res<String> {
        let r = self.call("assets.chosen", r#"{"node":"stepped"}"#)?;
        let Some(Value::Array(choices)) = r.member("choices") else { panic!("no choices: {r:?}") };
        Ok(text(choices[0].member("name")).to_owned())
    }
    fn after_mode(&mut self, mode: u32) -> Res<String> {
        self.set_mode(mode)?;
        blocks(&mut self.s, FRAMES, 4)?;
        self.chosen()
    }
}

#[test]
fn a_filtered_picker_follows_its_mode_also_from_a_value_set_before_a_loads_first_tick() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("item-modes")?;
    let plugin = home.0.join("copies").join(std::path::Path::new(&fixture).file_name().unwrap());
    write(&home.0.join("copies/Layouts/org.kick.test.stepped/pickers.json"), LAYOUT);
    std::fs::copy(&fixture, &plugin).map_err(|e| e.to_string())?;
    write(&home.0.join("home/Types/org.kick.test/org.kick.test.model.json"), TYPE);
    write(&home.0.join("home/Items/org.kick.test.model/Hall.tmodel/model.json"), HALL);
    let mut p = Played { s: session(FRAMES)?, rpc: JsonRpc::new() };
    p.call("graph.add", &format!(r#"{{"name":"stepped","path":"{}","pluginId":"org.kick.test.stepped"}}"#, in_json(&plugin.to_string_lossy())))?;
    p.call("graph.connect", r#"{"kind":"audio","from":"stepped","to":4294967295}"#)?;
    p.call("graph.commit", "{}")?;
    let items = p.call("assets.items", r#"{"type":"org.kick.test.model"}"#)?;
    let Some(Value::Array(items)) = items.member("items") else { panic!("no items") };
    let hall = format!(r#"{{"node":"stepped","picker":"filtered","id":"hall","sha256":"{}"}}"#, text(items[0].member("sha256")));

    let refused = ask(&mut p.rpc, &mut p.s, "assets.choose", &hall);
    assert!(refused.contains("Model does not fit the current mode"), "at Mode 0: {refused}");
    assert_eq!(p.after_mode(2)?, "Oscairn");
    p.call("assets.choose", &hall)?;
    assert_eq!(p.chosen()?, "Hall");
    assert_eq!(p.after_mode(3)?, "Oscairn", "Hall does not fit Mode 3");
    assert_eq!(p.after_mode(2)?, "Hall", "Mode 2's own item comes back");

    let saved = format!(r#"{{"directory":"{}"}}"#, in_json(&home.path("picked")));
    p.call("performance.save", &saved)?;
    p.call("performance.load", &saved)?;
    assert_eq!(p.chosen()?, "Hall", "opened as saved");
    assert_eq!(p.after_mode(3)?, "Oscairn", "Mode 3 set before the load's first tick");
    assert_eq!(p.after_mode(2)?, "Hall", "kept in the Performance for Mode 2");
    Ok(())
}
