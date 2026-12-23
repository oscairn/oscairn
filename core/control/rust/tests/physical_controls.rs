// SPDX-License-Identifier: AGPL-3.0-or-later
//! physical_controls.cpp's roles on the Rust Session: the Basic Synth and the Delay declare theirs through oscairn.ui (the names
//! alone are role_from_name's unit test). The role banks and the controls' transcripts are physical_controls.txt's.
//! Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::session::{role_name, ChainPlace, PartInput};

#[test]
fn the_basic_synth_and_the_delay_declare_their_roles() -> Res {
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("roles")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (synth, fx) = (s.add("synth", &synth, "")?, s.add("fx", &delay, "")?);
    let keys = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    s.insert_into_part(keys, 1, fx, ChainPlace::default())?;
    s.commit()?;
    block(&mut s, FRAMES)?;
    let role = |s: &Rig, node: u32, name: &str| -> Res<&'static str> {
        s.parameters(node)?.iter().find(|p| p.name.to_str() == Ok(name)).map(|p| role_name(p.role)).ok_or_else(|| format!("no {name}"))
    };
    for (node, name, expected) in
        [(synth, "Brightness", "cutoff"), (synth, "Level", "level"), (synth, "Detune", ""), (synth, "Attack", "attack"), (synth, "Release", "release"), (fx, "Wet", "mix")]
    {
        assert_eq!(role(&s, node, name)?, expected, "{name}'s declared role");
    }
    Ok(())
}
