// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0025's CPU estimates must not be spoiled by one stall or burst (estimates.cpp): one stalled block does not move a plugin's cost
//! at rest, whether it slept (a plugin's thread not scheduled) or computed (longer than a block's time, no sample); notes held feed the
//! cost per voice, not the rest. The files that are not trusted, forgetting, and a plugin update are in the replayed transcripts
//! (estimates.txt, estimates_untrusted.txt, estimates_v5.txt).
mod common;
use common::*;
use oscairn_control::session::{Budget, PartInput, GRAPH_OUTPUT};
use std::path::Path;
use std::time::Duration;

const FRAMES_PER_BLOCK: usize = 128;

/// A figure of the file's first plugin, or -1.
fn figure(home: &Path, name: &str) -> f64 {
    let text = std::fs::read_to_string(home.join("measurements.json")).unwrap_or_default();
    let mark = format!("\"{name}\":");
    text.find(&mark).map_or(-1.0, |at| {
        let rest = &text[at + mark.len()..];
        rest.split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E' | '+'))).next().and_then(|n| n.parse().ok()).unwrap_or(-1.0)
    })
}
/// `blocks` blocks, a service tick each, a pause after each (a stall is real time).
fn play(s: &mut Rig, blocks: usize, pause: Duration) -> Res {
    for _ in 0..blocks {
        block(s, FRAMES_PER_BLOCK)?;
        if !pause.is_zero() {
            std::thread::sleep(pause);
        }
    }
    Ok(())
}
/// How far the rest moves over a stall in the plugin's call number 2500 (the blocks around it steady), and the rest before it.
fn stall(home: &Path, fixture: &str, spec: &str) -> Res<(f64, f64)> {
    std::env::set_var("OSCAIRN_DATA_HOME", home);
    fixture_env("KICK_FIXTURE_STALL", Some(spec));
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let mut p = session(FRAMES_PER_BLOCK)?;
    p.set_budget(Budget { cpu: 0.9, ..Budget::default() })?;
    let node = p.add("Effect", fixture, "org.kick.test.effect")?;
    p.connect_audio(node, GRAPH_OUTPUT)?;
    p.commit()?;
    let pause = Duration::from_micros(1000);
    play(&mut p, 2450, pause)?;
    p.save_measurements_now();
    let before = figure(home, "rest");
    play(&mut p, 600, pause)?; // the stall, the blocks it silences, and ordinary ones
    p.save_measurements_now();
    let after = figure(home, "rest");
    fixture_env("KICK_FIXTURE_STALL", None);
    Ok((after - before, before))
}

#[test]
fn a_stall_does_not_move_the_rest_asleep_or_computing() -> Res {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("estimates-stalls")?;
    place(&worker, 0);
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "10000");
    fixture_env("OSCAIRN_WORKER_REST", Some("all")); // the default, but set: read on the audio thread it would allocate on every system
    // 100 ms in one block. Asleep, its CPU time is a block's; computing, it is more than a block's time, which is no sample (RFC 0025).
    // Entered as only a whole block's time it would weigh at least 1/3100, so raise the rest by 3.2e-4 or more; half of that is
    // the bound. The rest also wanders by itself, by up to 1.6e-4 here, so the least of up to three.
    for (name, spec) in [("asleep", "2500:100000:0:0"), ("computing", "2500:100000:0:1")] {
        let mut moved = f64::INFINITY;
        for again in 0..3 {
            let (by, before) = stall(&home.0.join(format!("{name}{again}")), &fixture, spec)?;
            eprintln!("{name}: rest {before:.6e} before the stall, moved {by:.3e}");
            assert!(before > 0.0, "the rest is measured before it: {before}");
            moved = moved.min(by);
            if moved < 1.6e-4 {
                break;
            }
        }
        assert!(moved < 1.6e-4, "a stall {name} does not move the rest: {moved}");
    }
    Ok(())
}

/// In the engine's process, with notes: held notes feed the cost per voice and the most notes, never the rest.
#[test]
fn held_notes_feed_the_cost_per_voice_never_the_rest() -> Res {
    let Some([voices]) = fixtures(["OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let home = Home::new("estimates-held")?;
    place("", 0);
    fixture_env("OSCAIRN_FIXTURE_VOICE_US", Some("60")); // 60 us a note a block: 9% of a block for four
    let data = home.0.join("home");
    {
        let mut p = session(FRAMES_PER_BLOCK)?;
        p.set_budget(Budget { cpu: 0.9, ..Budget::default() })?;
        let node = p.add("Voices", &voices, "org.oscairn.test.voices")?;
        let part = p.add_part("A", PartInput::default(), None)?;
        p.insert_into_part(part, 0, node, oscairn_control::session::ChainPlace::default())?;
        p.commit()?;
        play(&mut p, 700, Duration::ZERO)?; // nothing played: 0.5 s quiet, then more than enough samples at rest
        p.save_measurements_now();
        let before = figure(&data, "rest");
        for key in 60..64 {
            p.note(true, key, 1.0, 0)?;
        }
        play(&mut p, 800, Duration::ZERO)?;
        p.save_measurements_now();
        let after = figure(&data, "rest");
        let (voice, count) = (figure(&data, "voice"), figure(&data, "voices"));
        eprintln!("held notes: rest {before:.6e} before, {after:.6e} after; voice {voice:.6e}, voices {count}");
        assert!(before > 0.0 && (after - before).abs() < (2e-5_f64).max(0.05 * before), "notes held do not change the rest: {before} then {after}");
        assert!(count == 4.0 && voice > 0.015 && voice < 0.04, "they give the cost per voice (60 us of 2667 us), for the voices seen: {voice}, {count}");
    }
    fixture_env("OSCAIRN_FIXTURE_VOICE_US", None);
    assert!(std::fs::read_to_string(data.join("measurements.json")).is_ok_and(|t| t.contains(r#""version":6"#)), "the file is versioned");
    Ok(())
}
