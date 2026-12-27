//! What performance_switch.txt cannot tell apart from the C++ (it renders too few blocks, and a kept instance and one
//! claimed with sounds beside sound alike): an instance kept as it is gets no sounds prepared beside, and the last
//! Performance's nodes go once they rang out (performance.cpp's holding, parts.cpp's ringOut). And the note a kept instance
//! holds goes on through its node here, not cut at the change, and is released there (open's takeNotes).
use oscairn_control::session::{PartInput, Session};

#[test]
fn kept_instance_and_ring_out() -> Result<(), String> {
    // ctest's control-rust passes a fixture plugin; a bare cargo test has none to load.
    let Some(path) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
        return Ok(());
    };
    let folder = std::env::temp_dir().join(format!("oscairn-switch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_DATA_HOME", folder.join("data")); // never the user's own data folder
    let saved = folder.join("a").to_string_lossy().into_owned();
    let mut session = Session::new(48000.0, 256)?;
    let mut audio = session.take_audio().ok_or("no audio half")?;
    let (mut left, mut right) = (vec![0f32; 256], vec![0f32; 256]);
    let mut render = |session: &mut Session, blocks: u32| {
        for _ in 0..blocks {
            assert!(session.service().is_ok());
            audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256);
            assert!(session.service().is_ok());
        }
    };
    let node = session.add("synth", &path, "")?;
    let part = session.add_part("Keys", PartInput::default(), None)?;
    session.insert_into_part(part, 0, node, Default::default())?;
    session.commit()?;
    session.save_performance(&saved)?;
    session.note(true, 60, 0.8, 0)?;
    render(&mut session, 1);
    session.load_performance(&saved, false)?;
    render(&mut session, 4);
    let contexts = |s: &Session| -> Result<usize, String> {
        let n = *s.graph().nodes().map(|(id, _)| id).filter(|id| !s.leaving().contains(id)).collect::<Vec<_>>().first().ok_or("no node")?;
        Ok(s.graph().node(n).ok_or("no node")?.host.sound_contexts().len())
    };
    let before = contexts(&session)?;
    // Held through a load of the same file: kept as it is, no sounds prepared beside its own.
    session.note(true, 60, 0.8, 0)?;
    render(&mut session, 4);
    session.load_performance(&saved, false)?;
    let open = session.engine_timing(false).open;
    assert_eq!(open.kept, 1, "the same-state instance is counted as kept");
    assert_eq!(open.loaded, 0, "the same-state instance is not loaded again");
    assert_eq!(contexts(&session)?, before, "the instance holding the file's state is kept as it is");
    assert_eq!(session.leaving().len(), 1, "the graph.add node rings out beside it");
    render(&mut session, 8);
    let kept = *session.graph().nodes().map(|(id, _)| id).filter(|id| !session.leaving().contains(id)).collect::<Vec<_>>().first().ok_or("no node")?;
    assert!(!session.graph().silent(kept, 256 * 4), "the note it holds goes on through its node here, not cut at the change");
    session.note(false, 60, 0.0, 0)?;
    // The last Performance's nodes go once silent three seconds.
    render(&mut session, 48000 * 4 / 256);
    assert!(session.leaving().is_empty(), "rung out");
    let kept = *session.graph().nodes().map(|(id, _)| id).collect::<Vec<_>>().first().ok_or("no node")?;
    assert!(session.graph().silent(kept, 48000 * 3), "the kept instance's held note was released through its node here");
    session.load_performance(&saved, false)?;
    let open = session.engine_timing(false).open;
    assert_eq!(open.kept, 1, "the warm same-state instance is counted as kept: {open:?}");
    assert_eq!(open.loaded, 0, "the warm same-state instance is not loaded again: {open:?}");
    let _ = std::fs::remove_dir_all(&folder);
    Ok(())
}
