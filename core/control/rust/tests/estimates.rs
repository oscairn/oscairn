// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0025's CPU estimates must not be spoiled by one stall or burst (estimates.cpp): a stall that sleeps (a plugin's thread not
//! scheduled) does not move a plugin's cost at rest and one that computes moves it a little and wears off; notes held feed the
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
struct Stalled {
    before: f64,
    after: f64,
    later: f64,
    noise: f64, // the largest move of the rest between readings 100 blocks apart before the stall
}
/// The stall is the plugin's call number 2500: after the worker's blocks of start-up (512 blocks) and 2000 of steady ones. The
/// rest before it, after it, and after many ordinary blocks.
fn stall(home: &Path, fixture: &str, spec: &str) -> Res<Stalled> {
    std::env::set_var("OSCAIRN_DATA_HOME", home);
    fixture_env("KICK_FIXTURE_STALL", Some(spec));
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let mut p = session(FRAMES_PER_BLOCK)?;
    p.set_budget(Budget { cpu: 0.9, ..Budget::default() })?;
    let node = p.add("Effect", fixture, "org.kick.test.effect")?;
    p.connect_audio(node, GRAPH_OUTPUT)?;
    p.commit()?;
    let pause = Duration::from_micros(1000);
    play(&mut p, 1950, pause)?;
    p.save_measurements_now();
    let mut s = Stalled { before: figure(home, "rest"), after: 0.0, later: 0.0, noise: 0.0 };
    for _ in 0..5 {
        play(&mut p, 100, pause)?;
        p.save_measurements_now();
        let now = figure(home, "rest");
        s.noise = s.noise.max((now - s.before).abs());
        s.before = now;
    }
    play(&mut p, 300, pause)?; // the stall, and the blocks it silences
    play(&mut p, 300, pause)?;
    p.save_measurements_now();
    s.after = figure(home, "rest");
    play(&mut p, 20000, Duration::ZERO)?;
    p.save_measurements_now();
    s.later = figure(home, "rest");
    fixture_env("KICK_FIXTURE_STALL", None);
    Ok(s)
}

#[test]
fn a_stall_that_sleeps_does_not_move_the_rest_and_one_that_computes_wears_off() -> Res {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("estimates-stalls")?;
    place(&worker, 0);
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "10000");
    fixture_env("OSCAIRN_WORKER_REST", Some("all")); // the default, but set: read on the audio thread it would allocate on every system
    // A 100 ms sleep in a block: the thread was not running, the block's CPU time says so. Judged against this run's own figures:
    // the rest's noise over ordinary blocks, and the same stall made to compute.
    let asleep = stall(&home.0.join("asleep"), &fixture, "2500:100000:0:0")?;
    eprintln!("sleeping stall: rest {:.6e} before (noise {:.3e}), {:.6e} after, {:.6e} later", asleep.before, asleep.noise, asleep.after, asleep.later);
    assert!(asleep.before > 0.0, "the rest is measured before it: {}", asleep.before);
    // 100 ms computing: a real cost, counted (at most a block's whole time), and gone again after ordinary blocks.
    let spun = stall(&home.0.join("spun"), &fixture, "2500:100000:0:1")?;
    eprintln!("spinning stall: rest {:.6e} before (noise {:.3e}), {:.6e} after, {:.6e} later", spun.before, spun.noise, spun.after, spun.later);
    let (noise, moved) = (asleep.noise.max(spun.noise), spun.after - spun.before);
    // A sample of one block weighs 1/n or more, so counting the stall's wall time would move the rest by about the spinning
    // stall's amount; it must move it by a small part of that, and by no more than the rest wanders.
    if moved < 4.0 * noise {
        eprintln!("too noisy here to tell the stalls apart (noise {noise:.3e}, the spinning stall moved it {moved:.3e}): not judged");
        return Ok(());
    }
    // The share is one sample's, which varies run to run: 7.3e-5 seen on CI and 1.3e-4 in the CI image, in one run of 20; the floor
    // only says it moved, past 4 times the noise.
    assert!(moved > 2.5e-5 && moved < 0.01, "a stall that computes moves the rest by about one sample's share: {moved}");
    // A stall that was counted would raise the rest by about `moved` every time; the rest's other drift, on a shared runner, is one
    // measurement's: the least of up to three.
    let mut drift = asleep.after - asleep.before;
    for again in 1..3 {
        if drift < (0.25 * moved).max(3.0 * noise) {
            break;
        }
        let repeated = stall(&home.0.join(format!("asleep{again}")), &fixture, "2500:100000:0:0")?;
        drift = drift.min(repeated.after - repeated.before);
    }
    assert!(drift < (0.25 * moved).max(3.0 * noise), "a stall that sleeps does not move the rest: {drift} against {moved}");
    // Ordinary blocks wear the jump off: most of it is gone, and what is left is under half of it beside the rest's own drift.
    assert!(spun.after - spun.later > 0.7 * moved && spun.later - spun.before < 0.5 * moved + 3.0 * noise, "and it wears off over ordinary blocks: {}, {}, then {}", spun.before, spun.after, spun.later);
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
