//! A part plays through its fader and pan as live gains (parts.cpp's assignSlots and compileWires): each channel's route
//! names the part's fader slot, its pan slot for that side, then the master's. graph.get does not show the slots, so this
//! reads the routes.
use oscairn_control::session::{PartInput, Session, GRAPH_OUTPUT};

#[test]
fn part_routes_name_fader_pan_and_master_slots() -> Result<(), String> {
    // ctest's control-rust passes a fixture plugin; a bare cargo test has none to load.
    let Some(path) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
        return Ok(());
    };
    let mut session = Session::new(48000.0, 64)?;
    let slots = |session: &Session, node: u32| {
        let mut live: Vec<[u8; 4]> = session.graph().audio_routes().iter().filter(|r| r.from.0 == node && r.to.0 == GRAPH_OUTPUT).map(|r| r.live).collect();
        live.sort();
        live
    };
    let (a, b) = (session.add("a", &path, "")?, session.add("b", &path, "")?);
    let first = session.add_part("first", PartInput::default(), None)?;
    let second = session.add_part("second", PartInput::default(), None)?;
    session.insert_into_part(first, 0, a, Default::default())?;
    session.insert_into_part(second, 0, b, Default::default())?;
    // Each part as it comes, its fader's slot then its pan's left and right (3, 4 and 5; 6, 7 and 8); the master's are 1 and 2.
    assert_eq!(slots(&session, a), [[3, 4, 1, 0], [3, 5, 2, 0]]);
    assert_eq!(slots(&session, b), [[6, 7, 1, 0], [6, 8, 2, 0]]);
    // A removed part's slots are given again, the fader's first.
    session.remove_part(first)?;
    let third = session.add_part("third", PartInput::default(), None)?;
    session.insert_into_part(third, 0, a, Default::default())?;
    assert_eq!(slots(&session, a), [[3, 4, 1, 0], [3, 5, 2, 0]]);
    assert_eq!(slots(&session, b), [[6, 7, 1, 0], [6, 8, 2, 0]]);
    Ok(())
}

#[test]
fn a_part_fader_slot_silences_it() -> Result<(), String> {
    let Some(path) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
        return Ok(());
    };
    let mut session = Session::new(48000.0, 64)?;
    let mut audio = session.take_audio().ok_or("no audio half")?;
    let node = session.add("synth", &path, "")?;
    let part = session.add_part("", PartInput::default(), None)?;
    session.insert_into_part(part, 0, node, Default::default())?;
    session.commit()?;
    let mut peak = |session: &mut Session| {
        let (mut left, mut right) = (vec![0f32; 64], vec![0f32; 64]);
        let mut most = 0f32;
        for _ in 0..8 {
            assert!(session.service().is_ok());
            audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64);
            most = left.iter().chain(&right).fold(most, |m, s| m.max(s.abs()));
        }
        most
    };
    session.note(true, 60, 0.8, 0)?;
    assert!(peak(&mut session) > 0.0, "the part plays through its slots at unity");
    session.graph().set_live_gain(3, 0.0, false);
    peak(&mut session);
    assert_eq!(peak(&mut session), 0.0, "its fader slot at 0 silences it");
    Ok(())
}
