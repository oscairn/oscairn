// SPDX-License-Identifier: AGPL-3.0-or-later
//! refused_state_restart.cpp on the Rust Session: a plugin's worker restarts while it plays, and the plugin refuses for
//! good the state it is given back (oscairn#331). The restarts are given up within the minute; that part stays failed, with
//! one notice saying the state was refused (not the crash that began it), and the other part plays on.
//! Its own test binary: the environment and the placement policy are the process's.
#![cfg(unix)] // finds the workers with pgrep
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput};
use std::time::{Duration, Instant};

const REFUSED: &str = "refused the saved state it was given back on restart";

#[test]
fn a_restart_whose_state_is_refused_stays_failed() -> Res {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("refused-restart")?;
    let (refuse, saved) = (home.path("refuse"), home.path("pair"));
    std::env::set_var("KICK_FIXTURE_REFUSE_STATE", &refuse);
    std::env::set_var("OSCAIRN_PLUGIN_WRITES", home.path("")); // the fixture counts the file down
    place(&worker, 0);
    {
        let mut s = session(FRAMES)?;
        for (name, id) in [("lead", "org.kick.test.synth"), ("bare", "org.kick.test.no-state")] {
            let n = s.add(name, &fixture, id)?;
            let p = s.add_part(name, PartInput::default(), None)?;
            s.insert_into_part(p, 0, n, ChainPlace::default())?;
        }
        s.commit()?;
        let n = node(&s, "lead")?;
        s.set_parameter(n, 7, 0.8)?;
        s.service()?;
        s.save_performance(&saved)?;
    }
    let mut s = session(FRAMES)?;
    s.load_performance(&saved, false)?;
    assert!(failures(&s).is_empty(), "a Performance opens with no part failed: {}", failures(&s));
    std::fs::write(&refuse, "x").map_err(|e| e.to_string())?; // every state load refused from now on
    kill_workers()?;
    // Given up, it must stay so: held for two seconds before it is trusted.
    let mut since: Option<Instant> = None;
    let settled = until(&mut s, FRAMES, Duration::from_secs(45), |s| {
        let (failed, notices) = (failures(s), s.session_status().notices);
        let stays = failed.contains("lead") && failed.contains(REFUSED) && !failed.contains("bare") && matches!(notices.as_slice(), [n] if n.contains("lead"));
        since = stays.then(|| since.unwrap_or_else(Instant::now));
        since.is_some_and(|at| at.elapsed() > Duration::from_secs(2))
    })?;
    std::thread::sleep(Duration::from_millis(500));
    block(&mut s, FRAMES)?;
    let (failed, notices) = (failures(&s), s.session_status().notices);
    assert!(settled && failed.contains("lead") && failed.contains(REFUSED) && !failed.contains("bare"), "it stays failed with that reason, and only it: {failed}");
    assert!(matches!(notices.as_slice(), [n] if n.contains("lead") && n.contains("refused the saved state")), "one notice says so: {notices:?}");
    node(&s, "lead").and(node(&s, "bare")).map(|_| ())
}
