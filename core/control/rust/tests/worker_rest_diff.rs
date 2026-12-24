// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_rest_diff.cpp on the Rust engine's Graph (RFC 0045, sleeping plugins): leaving a worker uncalled while its plugin sleeps
//! changes nothing it plays. One session, run three times in processes of its own (OSCAIRN_WORKER_REST is read once at the engine's
//! start; this test runs itself, its `render` test the child): all (any worker asleep with nothing for it rests, playable or not),
//! unset (the default, all: the same as it) and 0 (every worker called every block, its host leaving the plugin uncalled). Every
//! node's outputs and the graph's, every block, must be the same, sample for sample. The nodes, each in its own worker, all
//! playable: the fixture's sleep instrument into its effect (sleeping on silent input), the sound-snapshots example (a 5 ms release,
//! then asleep) and the follower (asleep after every block, showing the free-running beat). The session: notes after long silence
//! and at the hold's edge (the blocks before, at and after the one where resting starts), a note in the block right after a tail
//! ends, parameter changes and a panic while asleep, the instrument waking itself (request_process from its main thread,
//! KICK_FIXTURE_SELF_WAKE), the transport starting, crossing a bar and stopping while they rest. With all, the rested counts rise
//! at rest and each note's block calls the instrument (no block late).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
mod common;
use common::*;
use oscairn_engine_core::{load_in_worker, placement_policy, plugin::Plugin, pool::Host, Event};
use std::sync::Arc;

const FRAMES: usize = 64;
const RATE: f64 = 48000.0;
const HOLD: usize = 192; // WorkerHost's: blocks asleep still called before a worker rests
const OUT: &str = "OSCAIRN_REST_DIFF_OUT";

/// One run: every block's outputs, and its counts, for the caller to compare.
fn session(rest: Option<&str>) -> Res<(Vec<u8>, String)> {
    let Some([worker, fixture, snapshots, follower]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_SNAPSHOTS", "OSCAIRN_TEST_FOLLOWER"]) else { return Ok((Vec::new(), String::new())) };
    let _home = Home::new("worker-rest-diff")?;
    let resting = rest.is_none() || rest == Some("all");
    for (name, value) in [("KICK_FIXTURE_EFFECT_SLEEP", "1"), ("KICK_FIXTURE_SELF_WAKE", "1"), ("OSCAIRN_FOLLOWER_SLEEPS", "1")] {
        fixture_env(name, Some(value)); // the workers inherit them
    }
    place(&worker, 0);
    let load = |path: &str, id: &str| -> Res<Arc<Host>> {
        let plugin = load_in_worker(&placement_policy(), path, id, RATE, FRAMES as u32, true, 0, None).map_err(|f| f.message)?;
        Ok(Arc::new(Host::direct(Plugin::Worker(Box::new(plugin)))))
    };
    let (synth, effect) = (load(&fixture, "org.kick.test.sleep")?, load(&fixture, "org.kick.test.effect")?);
    let (sine, follower) = (load(&snapshots, "org.oscairn.example.sound-snapshots")?, load(&follower, "org.oscairn.test.follower")?);
    let sound = sine.prepare_sound("A", &[], "", "", "", "", "").map_err(|f| f.message)?;
    assert!(sine.select_sound(sound, -1).map_err(|f| f.message)?, "the sine's sound selected");
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    let hosts = [synth, effect, sine, follower];
    let ids: Vec<u32> = hosts.iter().map(|h| g.graph.add_host(h.clone())).collect::<Result<_, _>>()?;
    let (a, b, c, d) = (ids[0], ids[1], ids[2], ids[3]);
    g.feed(a, None)?;
    g.wire(a, b)?;
    g.wire(b, 0xFFFF_FFFF)?;
    g.feed(c, None)?;
    g.wire(c, 0xFFFF_FFFF)?;
    g.wire(d, 0xFFFF_FFFF)?;
    g.commit()?;
    let shown = [(a, 2u32), (b, 2), (c, 2), (d, 3)];
    g.transport.set_playing(false);
    let (mut file, mut blocks, mut notes, mut notes_called) = (Vec::<u8>::new(), 0usize, 0u64, 0u64);
    let called = |hosts: &[Arc<Host>; 4]| hosts[0].worker_statistics().calledBlocks;
    let mut run = |g: &mut GraphRig, events: &[Event]| -> u64 {
        let before = called(&hosts);
        let (_, l, r) = g.block(FRAMES, events);
        g.graph.service();
        for x in l.iter().chain(&r) {
            file.extend_from_slice(&x.to_ne_bytes());
        }
        for (n, channels) in shown {
            for ch in 0..channels {
                for x in g.audio.audio_output(n, ch, FRAMES as u32).unwrap_or(&[0.0; FRAMES]) {
                    file.extend_from_slice(&x.to_ne_bytes());
                }
            }
        }
        blocks += 1;
        called(&hosts) - before
    };
    let wait = |g: &mut GraphRig, run: &mut dyn FnMut(&mut GraphRig, &[Event]) -> u64, n: usize| (0..n).for_each(|_| _ = run(g, &[]));
    let rested = |hosts: &[Arc<Host>; 4]| hosts.iter().map(|h| h.worker_statistics().restedBlocks).sum::<u64>();
    // A note to both instruments at a sample in the block, the instrument called on that very block; let go the next block.
    let mut note = |g: &mut GraphRig, run: &mut dyn FnMut(&mut GraphRig, &[Event]) -> u64, key: i16, at: i32| {
        notes += 1;
        notes_called += run(g, &[Event::note(true, key, 0.8, at as u32, 0, 0)]);
        run(g, &[Event::note(false, key, 0.0, (at / 2) as u32, 0, 0)]);
    };
    let settle = |g: &mut GraphRig, run: &mut dyn FnMut(&mut GraphRig, &[Event]) -> u64| {
        for _ in 0..400 {
            if hosts[0].asleep() && hosts[2].asleep() {
                break;
            }
            run(g, &[]);
        }
    };
    let mut failures = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            failures.push(what);
        }
    };

    wait(&mut g, &mut run, 600); // asleep long past the hold
    let rested_at_rest = rested(&hosts);
    check(!resting || rested_at_rest > 4 * 300, format!("at rest every worker rests: {rested_at_rest} rested blocks"));
    note(&mut g, &mut run, 60, 17); // the first note after long silence
    // At the hold's edge: blocks since both instruments went to sleep before the next note.
    for k in [1, 2, HOLD - 1, HOLD, HOLD + 1, HOLD + 2, 3 * HOLD] {
        settle(&mut g, &mut run);
        wait(&mut g, &mut run, k);
        note(&mut g, &mut run, 62 + (k % 7) as i16, (k * 7 % FRAMES) as i32);
    }
    // The block right after the sine's tail ends (its release done, it said it is asleep).
    settle(&mut g, &mut run);
    note(&mut g, &mut run, 67, 0);
    // Parameter changes while asleep: the instrument's gain and the effect's, from the control thread, then a note.
    settle(&mut g, &mut run);
    wait(&mut g, &mut run, HOLD + 50);
    check(hosts[0].set_parameter(7, 0.8) && hosts[1].set_parameter(7, 0.3), "parameters set while asleep".into());
    wait(&mut g, &mut run, HOLD + 50);
    note(&mut g, &mut run, 69, 31);
    // A panic while asleep, then a note.
    settle(&mut g, &mut run);
    wait(&mut g, &mut run, HOLD + 50);
    hosts[0].panic();
    hosts[2].panic();
    wait(&mut g, &mut run, HOLD + 50);
    note(&mut g, &mut run, 71, 5);
    // The instrument waking itself: its block sounds .25 through the effect.
    settle(&mut g, &mut run);
    wait(&mut g, &mut run, HOLD + 50);
    let before = called(&hosts);
    hosts[0].parameter_text(7, 0.5);
    run(&mut g, &[]);
    check(called(&hosts) == before + 1, "the instrument woke itself and was called on the next block".into());
    let heard = g.audio.audio_output(a, 0, FRAMES as u32).map_or(f32::NAN, |o| o[0]);
    check(heard == 0.25, format!("and sounded in it: {heard}"));
    // The transport starting, crossing a bar (4/4 at 120: 2 s) and stopping, with the workers resting between.
    wait(&mut g, &mut run, HOLD + 50);
    g.transport.set_playing(true);
    wait(&mut g, &mut run, 1600);
    note(&mut g, &mut run, 72, 9);
    wait(&mut g, &mut run, HOLD + 50);
    g.transport.set_playing(false);
    wait(&mut g, &mut run, HOLD + 50);
    let rested_after = rested(&hosts);
    check(!resting || rested_after > rested_at_rest + 4 * 1000, format!("resting went on through the session: {rested_after}"));
    check(notes_called == notes, format!("each note's own block called the instrument: {notes_called} of {notes}"));
    let lost: u64 = hosts.iter().map(|h| h.worker_statistics()).map(|s| s.lateBlocks + s.silentBlocks).sum();
    check(lost == 0, format!("no block lost: {lost}"));
    for name in ["KICK_FIXTURE_EFFECT_SLEEP", "KICK_FIXTURE_SELF_WAKE", "OSCAIRN_FOLLOWER_SLEEPS"] {
        fixture_env(name, None);
    }
    if !failures.is_empty() {
        return Err(format!("rest {}: {}", rest.unwrap_or("default"), failures.join("; ")));
    }
    Ok((file, format!("rest {}: {blocks} blocks, {rested_after} rested ({rested_at_rest} at the first note), {notes_called} of {notes} note blocks called", rest.unwrap_or("default"))))
}

/// The child of `resting_changes_no_sample`: one session, its outputs written to the file the parent names. Nothing where run by itself.
#[test]
fn render() -> Res {
    let Ok(out) = std::env::var(OUT) else { return Ok(()) };
    let (bytes, line) = session(std::env::var("OSCAIRN_WORKER_REST").ok().as_deref())?;
    std::fs::write(&out, bytes).map_err(|e| e.to_string())?;
    eprintln!("{line}");
    Ok(())
}

#[test]
fn resting_changes_no_sample() -> Res {
    if fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_SNAPSHOTS", "OSCAIRN_TEST_FOLLOWER"]).is_none() {
        return Ok(());
    }
    let base = std::env::temp_dir().join(format!("oscairn-rest-diff-{}", std::process::id()));
    let mut outputs = Vec::new();
    for mode in ["all", "", "0"] {
        let out = format!("{}-{}", base.display(), if mode.is_empty() { "default" } else { mode });
        let mut command = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        command.args(["render", "--exact", "--nocapture", "--test-threads=1"]).env(OUT, &out);
        if mode.is_empty() {
            command.env_remove("OSCAIRN_WORKER_REST"); // the parent's own environment may hold the variable
        } else {
            command.env("OSCAIRN_WORKER_REST", mode);
        }
        let done = command.output().map_err(|e| e.to_string())?;
        let said = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(done.status.success(), "the run with rest {} failed: {said}", if mode.is_empty() { "default" } else { mode });
        eprint!("{}", said.lines().filter(|l| l.starts_with("rest ")).map(|l| format!("{l}\n")).collect::<String>());
        outputs.push(std::fs::read(&out).map_err(|e| e.to_string())?);
        let _ = std::fs::remove_file(&out);
    }
    let reference = outputs.last().expect("the last run"); // every worker called
    for (name, bytes) in ["all", "default"].iter().zip(&outputs) {
        assert!(bytes.len() == reference.len() && !reference.is_empty(), "rest {name} rendered {} bytes, every worker called {}", bytes.len(), reference.len());
        if bytes != reference {
            let at = bytes.iter().zip(reference).position(|(x, y)| x != y).unwrap_or(0);
            let per_block = FRAMES * 4 * (2 + 2 + 2 + 2 + 3);
            panic!("rest {name} differs from every worker called at block {}, byte {} of it", at / per_block, at % per_block);
        }
    }
    Ok(())
}
