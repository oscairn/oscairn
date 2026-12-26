// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_count.cpp on the Rust Session: the plugin workers alive stay bounded across adding, removing, undoing and loading
//! (the Performance's own, what its undo history holds and the ones kept warm), with a worker each and in plugin hosts.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput};
use std::time::Duration;

/// Workers end in the background after their instance goes: counted once they stop going.
fn settled() -> usize {
    let mut last = workers().len();
    for i in 0..20 {
        std::thread::sleep(Duration::from_millis(100));
        let now = workers().len();
        if now == last && i >= 2 {
            break;
        }
        last = now;
    }
    last
}

#[test]
fn workers_stay_bounded() -> Res {
    let Some([synth, delay, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    for hosts in [0, 3] {
        let home = Home::new(&format!("worker-count-{hosts}"))?;
        place(&worker, hosts);
        let mut s = session(FRAMES)?;
        let n = s.add("synth", &synth, "")?;
        let lead = s.add_part("Lead", PartInput::default(), None)?;
        s.insert_into_part(lead, 0, n, ChainPlace::default())?;
        s.commit()?;
        let saved = home.path("saved");
        s.save_performance(&saved)?;
        block(&mut s, FRAMES)?;
        let start = settled();
        let mut seen = Vec::new();
        for _ in 0..6 {
            let echo = s.add("echo", &delay, "")?;
            s.insert_into_part(lead, 1, echo, ChainPlace::default())?;
            s.commit()?;
            blocks(&mut s, FRAMES, 2)?;
            s.remove(echo, true)?;
            s.commit()?;
            blocks(&mut s, FRAMES, 2)?;
            assert!(s.undo()? && s.undo()?, "both edits are undone");
            blocks(&mut s, FRAMES, 2)?;
            s.load_performance(&saved, false)?;
            blocks(&mut s, FRAMES, 5)?;
            seen.push(settled());
        }
        eprintln!("{hosts} hosts: {start} workers at the start, then {seen:?}");
        assert!(start > 0, "the plugins play in workers");
        assert!(matches!(seen.as_slice(), [_, second, .., last] if last <= second), "the workers grew with the cycles: {seen:?}");
    }
    Ok(())
}
