// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's own heap does not grow with the Performances opened (#12): the same ones opened round after round leave as
//! many bytes allocated once what is kept warm is released, with plugins in the engine and in workers.
//! Its own test binary: the allocator, the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput};
use std::sync::atomic::Ordering::Relaxed;

/// Performances opened in a round, each a folder of its own.
const PERFORMANCES: usize = 8;
const ROUNDS: usize = 3;

/// Each Performance opened, played and rung out, the last one's instances released; the bytes held then.
fn round(s: &mut Rig, performances: &[String]) -> Res<i64> {
    for p in performances {
        s.load_performance(p, false)?;
        blocks(s, FRAMES, 4)?;
        for _ in 0..48000 * 31 / FRAMES {
            if s.leaving().is_empty() {
                break;
            }
            block(s, FRAMES)?;
        }
    }
    s.release_residents();
    let begun = std::time::Instant::now();
    while !s.releases_ended() {
        if begun.elapsed().as_secs() > 30 {
            return Err("the workers let go do not end".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    blocks(s, FRAMES, 4)?;
    oscairn_engine_core::drop_spare_workers();
    Ok(LIVE.load(Relaxed))
}

#[test]
fn opening_performances_leaves_no_heap_behind() -> Res {
    let Some([synth, effect, fixture]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("heap-growth")?;
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut performances = Vec::new();
        for i in 0..PERFORMANCES {
            let mut s = session(FRAMES)?;
            for at in 0..=i % 3 {
                let part = s.add_part(&format!("Part {at}"), PartInput::default(), None)?;
                let chain: [(&str, &str); 2] = if i % 2 == 0 { [(&synth, ""), (&effect, "")] } else { [(&fixture, "org.kick.test.synth"), (&fixture, "org.kick.test.effect")] };
                for (place, (path, id)) in (0..).zip(chain) {
                    let n = s.add(&format!("plugin {at}-{place}"), path, id)?;
                    s.insert_into_part(part, place, n, ChainPlace::default())?;
                }
            }
            s.commit()?;
            performances.push(home.path(&format!("{name}-{i}")));
            s.save_performance(performances.last().ok_or("none")?)?;
        }
        let mut s = session(FRAMES)?;
        // The history of changes, kept up to 4096 long, filled first: its growth up to there is not the loads'.
        let n = s.add("history", &synth, "")?;
        let param = s.graph().node(n).ok_or("no node")?.host.parameters(|p| p.first().map(|p| p.id)).ok_or("no parameter")?;
        for _ in 0..4096 {
            s.set_parameter(n, param, 0.5)?;
        }
        round(&mut s, &performances)?; // what is made once: the library, the caches, the plugins' builds
        let first = round(&mut s, &performances)?;
        let mut last = first;
        for _ in 0..ROUNDS {
            last = round(&mut s, &performances)?;
        }
        let each = (last - first) / (ROUNDS * PERFORMANCES) as i64;
        eprintln!("{name}: {first} bytes held after 2 rounds, {last} after {}: {each} a load", ROUNDS + 2);
        assert!(each < 32, "{name}: each load leaves {each} bytes behind");
    }
    Ok(())
}
