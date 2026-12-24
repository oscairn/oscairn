// SPDX-License-Identifier: AGPL-3.0-or-later
//! reload_recovery.cpp on the Rust Session: a Performance opened again while it plays, whose new instances are slow in
//! their first blocks (on the FANTOM-07 three parts failed as too slow, were given up, and every later load was refused).
//! Lateness while loading is neither "too slow" (no worker is restarted or failed) nor the plugin's cost, whose certain
//! figures stay as they were; then an empty Performance and the first again open.
//! Its own test binary: the environment and the placement policy are the process's.
#![cfg(unix)] // the voice fixture is
mod common;
use common::*;
use oscairn_control::session::{Budget, ChainPlace, PartInput};
use oscairn_control::Session;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const BUDGET: Budget = Budget { cpu: 0.9, memory: 0, device: 0, system: 0, floor: 0, margin: 0, available: 0, app_cap: 0 };

fn save(fixture: &str, to: &str, parts: usize) -> Res {
    let mut s = session(FRAMES)?;
    for i in 0..parts {
        let part = s.add_part(&format!("Part {i}"), PartInput::default(), None)?;
        let n = s.add(&format!("Voices {i}"), fixture, "org.oscairn.test.voices")?;
        s.insert_into_part(part, 0, n, ChainPlace::default())?;
    }
    s.commit()?;
    s.save_performance(to)
}
/// Played a few seconds offline; its figures then marked certain, as a plugin played for a while on the device.
fn seed(home: &Home, performance: &str) -> Res {
    let mut s = session(FRAMES)?;
    s.set_budget(BUDGET)?;
    s.load_performance(performance, false)?;
    for on in [None, Some(true), Some(false)] {
        for key in 60..63 {
            if let Some(on) = on {
                s.note(on, key, 0.8, 0)?;
            }
        }
        blocks(&mut s, FRAMES, 1500)?;
    }
    drop(s); // saves the measurements
    let file = home.0.join("home/measurements.json");
    let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    let mut parts = text.split("\"samples\":");
    let mut certain = parts.next().unwrap_or_default().to_owned();
    for rest in parts {
        certain += &format!("\"samples\":20000{}", rest.trim_start_matches(|c: char| c.is_ascii_digit()));
    }
    std::fs::write(&file, certain).map_err(|e| e.to_string())
}
/// The dearest plugin a Performance is estimated with, as a share of a block.
fn dearest(s: &mut Session, performance: &str) -> Res<f64> {
    Ok(s.estimate(performance)?.plugins.iter().fold(0.0, |most, c| most.max(c.cpu)))
}

#[test]
fn a_reloads_slow_first_blocks_fail_nothing() -> Res {
    let Some([voices, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("reload-recovery")?;
    std::env::remove_var("OSCAIRN_WORKER_BUDGET_US"); // the default allowance, which the slow blocks pass (control-rust has a longer one)
    place(&worker, 0);
    let (three, empty) = (home.path("three"), home.path("empty"));
    save(&voices, &three, 3)?;
    save(&voices, &empty, 0)?;
    seed(&home, &three)?;
    let seeded = {
        let mut s = session(FRAMES)?;
        s.set_budget(BUDGET)?;
        dearest(&mut s, &three)?
    };
    eprintln!("seeded: {seeded:.3} of a block");
    let Rig { mut audio, mut s } = session(FRAMES)?;
    s.set_budget(BUDGET)?;
    s.load_performance(&three, false)?;
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
            let mut next = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32);
                next += Duration::from_secs_f64(FRAMES as f64 / 48000.0);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Res {
            let serve = |s: &mut Session, seconds: f64| -> Res {
                let until = Instant::now() + Duration::from_secs_f64(seconds);
                while Instant::now() < until {
                    s.service()?;
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            };
            serve(&mut s, 0.5)?;
            for key in 60..63 {
                s.note(true, key, 0.8, 0)?;
            }
            serve(&mut s, 0.5)?;
            std::env::set_var("OSCAIRN_FIXTURE_SPIKE", "1:400:3000"); // an instance loaded from here: its first 400 blocks 3 ms late
            s.load_performance(&three, true)?;
            serve(&mut s, 4.0)?; // past the slow blocks; without the exemption, three restarts and given up by now
            assert!(failures(&s).is_empty(), "a reload's slow first blocks fail no worker: {}", failures(&s));
            let late: u64 = s.session_status().workers.iter().map(|w| w.late + w.silent).sum();
            assert!(late > 0, "the blocks were slow");
            // Nor are they the plugin's cost, which would refuse the Performance from then on.
            let most = dearest(&mut s, &three)?;
            assert!(most < 2.0 * seeded + 0.02, "its load's blocks are not its cost: {most} of a block, {seeded} before");
            std::env::remove_var("OSCAIRN_FIXTURE_SPIKE");
            s.load_performance(&empty, false).map_err(|e| format!("the empty one opens after it: {e}"))?;
            serve(&mut s, 0.5)?;
            s.load_performance(&three, false).map_err(|e| format!("the first opens again: {e}"))?;
            serve(&mut s, 1.0)?;
            assert!(failures(&s).is_empty(), "and nothing failed after: {}", failures(&s));
            Ok(())
        }));
        stop.store(true, Ordering::Relaxed);
        done.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}
