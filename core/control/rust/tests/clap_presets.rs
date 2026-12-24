// SPDX-License-Identifier: AGPL-3.0-or-later
//! The loading half of core/engine/tests/clap_presets.cpp on the Rust Session, with the memory fixture's preset provider: its own presets and
//! the preset files of the folder it is told of, listed for this plugin only; loading one sets the plugin's sound, a malformed URI and a
//! missing preset are refused with the plugin's own error, and a preset prepares a sound that plays it. The index's limits are unit tests
//! in clap-host's discovery.rs. Its own test binary: the fixture reads the environment.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_control::session::{GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::JsonRpc;

const FRAMES: usize = 128;

#[test]
fn a_plugins_presets_and_preset_files_list_load_and_prepare_a_sound() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("clap-presets")?;
    place("", 0);
    let folder = home.path("presets");
    std::fs::create_dir_all(format!("{folder}/more")).map_err(|e| e.to_string())?;
    for (file, text) in [("Warm.kickpreset", "0.4"), ("more/Soft.kickpreset", "0.1"), ("Ignored.txt", "0.9")] {
        std::fs::write(format!("{folder}/{file}"), text).map_err(|e| e.to_string())?;
    }
    std::env::set_var("KICK_FIXTURE_PRESETS", &folder);
    let mut s = session(FRAMES)?;
    let n = s.add("synth", &fixture, "org.kick.test.midi")?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    // A plugin in a worker has its folders listed by a process of its own, on a thread: asked for until they are.
    let start = std::time::Instant::now();
    let listed = loop {
        match s.presets(n) {
            Err(f) if f.message == "Presets are being listed; ask again" && start.elapsed() < std::time::Duration::from_secs(30) => std::thread::sleep(std::time::Duration::from_millis(20)),
            listed => break listed.map_err(|f| f.message)?,
        }
    };
    let mut names: Vec<&str> = listed.iter().map(|(_, name)| name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["Bright", "Quiet", "Soft", "Warm"], "the plugin's presets and preset files, only this plugin's");
    let uri = |name: &str| listed.iter().find(|(_, n)| n == name).map(|(u, _)| u.clone()).expect("a listed preset");
    let host = s.graph().node(n).map(|x| x.host.clone()).ok_or("no node")?;
    host.load_preset(&uri("Bright")).map_err(|f| f.message)?;
    assert_eq!(host.parameter_value(7), 0.75, "a preset inside the plugin loads");
    host.load_preset(&uri("Soft")).map_err(|f| f.message)?;
    assert!((host.parameter_value(7) - 0.1).abs() < 1e-12, "a preset file in a subfolder loads");
    assert!(host.load_preset("not a preset").is_err_and(|f| f.kind == oscairn_clap_host::INVALID_ARGUMENT), "a malformed preset URI is refused");
    assert!(host.load_preset("clap-preset:1:#missing").is_err_and(|f| f.message.contains("no such preset")), "the plugin's own error comes back");

    // A preset prepares an instant-switch sound for an ordinary instrument, which then plays it.
    let mut rpc = JsonRpc::new();
    let quoted = oscairn_layout::json::quote(&uri("Warm"));
    let prepared = ask(&mut rpc, &mut s, "sounds.prepare", &format!(r#"{{"node":"synth","name":"Warm","preset":{quoted}}}"#));
    assert!(prepared.contains(r#""context""#) && !prepared.contains("error"), "a preset prepares a sound: {prepared}");
    let context = prepared.split(r#""context":"#).nth(1).and_then(|t| t.split(|c: char| !c.is_ascii_digit()).next()).ok_or("no context")?; // the loads above made contexts too
    let selected = ask(&mut rpc, &mut s, "sounds.select", &format!(r#"{{"node":"synth","context":{context}}}"#));
    assert!(selected.contains(r#""accepted":true"#), "the preset's sound is selected: {selected}");
    block(&mut s, FRAMES)?;
    s.note(true, 60, 100.0 / 127.0, 0)?;
    let (l, _) = block(&mut s, FRAMES)?;
    assert!((l[FRAMES - 1] - 0.4).abs() < 1e-6, "it plays the preset: {}", l[FRAMES - 1]);
    Ok(())
}
