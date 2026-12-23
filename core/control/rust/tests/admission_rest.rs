// SPDX-License-Identifier: AGPL-3.0-or-later
//! admission.cpp's chain past the budget at rest. Its own test binary: what a Session measures of a plugin is the process's
//! (in admission.rs it left the plugin hosts' placement by measured cost reading its figures).
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::session::{Budget, ChainPlace, PartInput};

const MIB: u64 = 1 << 20;

fn refusal<T>(result: Res<T>, what: &str) -> Res<String> {
    result.err().ok_or_else(|| format!("{what} is refused"))
}

/// The plugins' cost as measured over many blocks: `cpu` of a block at rest and `memory` each, under the keys a Session holding
/// them gives them.
fn measured(home: &Home, plugins: &[(&str, &str)], cpu: f64, memory: u64) -> Res {
    let file = home.0.join("home/measurements.json");
    {
        let mut s = session(FRAMES)?;
        s.set_budget(Budget { cpu: 64.0, ..Budget::default() })?;
        for (plugin, id) in plugins {
            s.add("", plugin, id)?;
        }
        s.commit()?;
        blocks(&mut s, FRAMES, 1000)?;
    } // saves what it measured
    let doc = std::fs::read(&file).ok().and_then(|text| json::parse(&text)).ok_or("no measurements saved")?;
    let Some(Value::Object(all)) = doc.member("plugins") else { return Err("no plugin measured".into()) };
    assert_eq!(all.len(), plugins.len(), "each measured: {all:?}");
    let one = |key: &String| format!(r#"{}:{{"cpu":{cpu},"rest":{cpu},"voice":0,"voices":0,"memory":{memory},"samples":1000000,"sounds":1,"declared":{MIB},"contexts":8,"perContext":{MIB}}}"#, json::quote(key));
    let all: Vec<String> = all.iter().map(|(key, _)| one(key)).collect();
    std::fs::write(&file, format!(r#"{{"version":6,"plugins":{{{}}}}}"#, all.join(","))).map_err(|e| e.to_string())
}

/// admission.cpp: a chain whose busiest figures and rest are both past the budget is refused, naming its costliest part (a chain
/// whose rest fits opens, said, in admission.txt).
#[test]
fn a_chain_past_the_budget_at_rest_is_refused() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("admission-rest")?;
    place("", 0);
    const EFFECT: &str = "org.kick.test.effect";
    measured(&home, &[(&fixture, EFFECT)], 0.4, MIB)?; // 40 % of a block, at rest too
    let saved = home.path("chained");
    let mut s = session(FRAMES)?;
    let seat = s.add_part("Two", PartInput::default(), None)?;
    for (i, name) in ["first", "second"].into_iter().enumerate() {
        let node = s.add(name, &fixture, EFFECT)?;
        s.insert_into_part(seat, i as u32, node, ChainPlace::default())?;
    }
    s.commit()?;
    s.save_performance(&saved)?;
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 0.75, ..Budget::default() })?;
    let why = refusal(s.load_performance(&saved, false), "a chain of two at 40 % each, at rest too, against 75 %")?;
    assert!(why.contains("costliest part") && why.contains("needs 80% of the audio time"), "{why}");
    Ok(())
}
