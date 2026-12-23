// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! tempo_control.cpp's checks the transcripts (tempo_ramps.txt, scenes.txt) do not make: a scene captures no tempo, a scene's
//! tempo and length come in with performance.import, and the keep-tempo choice is saved in the engine's data folder for the
//! next engine. Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::transport::TempoCurve;

fn tempo(s: &mut Rig) -> Res<f64> {
    block(s, FRAMES)?;
    Ok(s.transport_state().tempo)
}

#[test]
fn a_scene_captures_no_tempo_and_recalling_leaves_it() -> Res {
    let _home = Home::new("tempo-scene")?;
    let mut s = session(FRAMES)?;
    s.set_tempo(150.0)?;
    tempo(&mut s)?;
    let scene = s.add_scene("One")?;
    assert!(s.scenes()[0].tempo.is_none(), "the tempo set before a scene is stored is not stored with it");
    s.set_tempo(200.0)?;
    tempo(&mut s)?;
    s.select_scene(scene)?;
    assert_eq!(tempo(&mut s)?, 200.0, "recalling a stored scene leaves the tempo alone");
    s.set_scene_tempo(scene, Some(300.0), 0.0, TempoCurve::Linear)?;
    s.select_scene(scene)?;
    assert_eq!(tempo(&mut s)?, 300.0, "a scene with a tempo sets it when recalled");
    Ok(())
}

#[test]
fn performance_import_brings_a_scenes_tempo() -> Res {
    let home = Home::new("tempo-import")?;
    let folder = home.path("Scenes.oscairn");
    {
        let mut s = session(FRAMES)?;
        let scene = s.add_scene("Ramp")?;
        s.set_scene_tempo(scene, Some(90.5), -8.0, TempoCurve::SCurve)?;
        s.add_scene("Plain")?;
        s.save_performance(&folder)?;
    }
    let mut into = session(FRAMES)?;
    into.import_performance(&folder, &[], &[])?;
    let imported = into.scenes();
    assert!(imported.len() == 2 && imported[0].tempo == Some(90.5) && imported[0].tempo_length == -8.0, "performance.import brings a scene's tempo");
    assert!(imported[0].tempo_curve == TempoCurve::SCurve && imported[1].tempo.is_none(), "with its curve, and a scene without one stays without");
    Ok(())
}

#[test]
fn keep_tempo_is_saved_for_the_next_engine() -> Res {
    let _home = Home::new("tempo-keep")?;
    assert!(!session(FRAMES)?.keep_tempo(), "keep-tempo is off by default");
    session(FRAMES)?.set_keep_tempo(true)?;
    let mut s = session(FRAMES)?;
    assert!(s.keep_tempo(), "a new engine reads the saved keep-tempo choice");
    s.set_keep_tempo(false)?;
    assert!(!session(FRAMES)?.keep_tempo(), "a new engine reads keep-tempo saved off");
    Ok(())
}
