// SPDX-License-Identifier: AGPL-3.0-or-later
//! performance.reload on the Rust Session (issue 333), as performance_switch.cpp's "fresh" cases do on the C++. Its own test
//! binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::session::PartInput;
use oscairn_control::Session;

/// Reload fresh (issue 333): whatever was changed since it was saved, a parameter, the sound selected, the mix or the scene,
/// performance.reload reads every plugin again and brings the saved file back.
#[test]
fn a_fresh_reload_undoes_every_kind_of_edit() -> Res {
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("reload-fresh")?;
    let saved = home.path("a");
    let mut s = session(FRAMES)?;
    let (node, echo) = (s.add("synth", &synth, "")?, s.add("delay", &delay, "")?);
    let part = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, Default::default())?;
    s.insert_into_part(part, 1, echo, Default::default())?;
    s.commit()?;
    let a = s.add_scene("A")?;
    s.store_scene(a)?;
    s.set_parameter(echo, 2, 0.2)?;
    let b = s.add_scene("B")?;
    s.store_scene(b)?;
    s.select_scene(a)?;
    blocks(&mut s, FRAMES, 4)?;
    // What the file holds: the synth's Pressure, the Delay's feedback, the part's level.
    let held = |s: &Session| -> Res<(f64, f64, f64)> {
        let id = |n: &str| s.node_id(n).ok_or_else(|| format!("no node {n}"));
        Ok((s.parameter(id("synth")?, 3)?, s.parameter(id("delay")?, 2)?, s.parts().first().ok_or("no part")?.level))
    };
    s.save_performance(&saved)?;
    let as_saved = held(&s)?;
    type Edit = fn(&mut Session, u32, u32) -> Res;
    let edits: [(&str, Edit); 4] = [
        ("a parameter", |s, _, echo| s.set_parameter(echo, 2, 0.9).map(drop)),
        ("the sound selected", |s, node, _| {
            let id = s.prepare_sound(node, "Other", &[(1, 0.9)], "", "", "", "", "").map_err(|e| e.message)?;
            s.select_sound(node, id, -1).map(drop).map_err(|e| e.message)
        }),
        ("the mix", |s, _, _| {
            let part = s.parts().first().ok_or("no part")?.id;
            s.set_part_level(part, 0.2, false)
        }),
        ("the scene", |s, _, _| s.select_scene(s.scenes().last().ok_or("no scene")?.id)),
    ];
    for (what, edit) in edits {
        s.load_performance(&saved, false)?;
        blocks(&mut s, FRAMES, 4)?;
        let id = |s: &Session, n: &str| s.node_id(n).ok_or_else(|| format!("no node {n}"));
        let (node, echo) = (id(&s, "synth")?, id(&s, "delay")?);
        edit(&mut s, node, echo)?;
        blocks(&mut s, FRAMES, 4)?;
        // A sound selected shows in none of the values: what is checked of it is that neither plugin was kept.
        assert!(what == "the sound selected" || held(&s)? != as_saved, "{what}: changed");
        s.reload_performance()?;
        let open = s.engine_timing(false).open;
        assert_eq!((open.kept, open.loaded), (0, 2), "{what}: both plugins read again, none kept");
        blocks(&mut s, FRAMES, 4)?;
        assert_eq!(held(&s)?, as_saved, "{what}: as it was saved");
    }
    Ok(())
}
