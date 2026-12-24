// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0025: a plugin's recorded cost is its own CPU time per block as a share of the block period (measured_costs.cpp). The voice
//! fixture in a worker spends a known CPU time every block and a known time per sounding voice (OSCAIRN_FIXTURE_CPU_CLOCK: on the
//! thread's CPU clock, so the cost is exact however the thread is scheduled). Played at rest, with notes held, and at rest again
//! right after its notes' 1 s release tails: the recorded rest and cost per voice are those times, within a tolerance, alone, with
//! the extra block, and with every core kept busy by other threads (the worker sharing a core). A figure from these few seconds of
//! blocks is not yet certain, so admission does not refuse on it alone.
mod common;
use common::*;
use oscairn_control::session::{Budget, ChainPlace, NoteZone, PartInput};
use oscairn_engine_core::Event;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const RATE: f64 = 48000.0;
const FRAMES_PER_BLOCK: usize = 128;
const PERIOD_US: f64 = FRAMES_PER_BLOCK as f64 / RATE * 1e6; // 2,667 us
const BLOCK_US: f64 = 300.0; // the fixture's costs
const VOICE_US: f64 = 200.0;
const NOTES: i16 = 6;

fn figure(home: &Path, name: &str) -> f64 {
    let text = std::fs::read_to_string(home.join("measurements.json")).unwrap_or_default();
    let mark = format!("\"{name}\":");
    text.find(&mark).map_or(-1.0, |at| {
        text[at + mark.len()..].split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E' | '+'))).next().and_then(|n| n.parse().ok()).unwrap_or(-1.0)
    })
}

fn measure(home: &Path, voices: &str, what: &str, extra_block: bool, busy_cores: bool) -> Res {
    std::env::set_var("OSCAIRN_DATA_HOME", home);
    fixture_env("OSCAIRN_WORKER_EXTRA_BLOCK", extra_block.then_some("org.oscairn.test.voices"));
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let stop = AtomicBool::new(false);
    let spinners = if busy_cores { std::thread::available_parallelism().map_or(1, usize::from) } else { 0 };
    std::thread::scope(|scope| -> Res {
        for _ in 0..spinners {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        let done = (|| -> Res {
            let mut s = session(FRAMES_PER_BLOCK)?;
            s.set_budget(Budget { cpu: 0.9, ..Budget::default() })?;
            let node = s.add("Voices", voices, "org.oscairn.test.voices")?;
            let keys = PartInput { zones: vec![NoteZone { low_key: 0, high_key: 127, ..NoteZone::default() }], ..PartInput::default() };
            let part = s.add_part("Part", keys, None)?;
            s.insert_into_part(part, 0, node, ChainPlace::default())?;
            s.commit()?;
            let (mut l, mut r) = ([0f32; FRAMES_PER_BLOCK], [0f32; FRAMES_PER_BLOCK]);
            let mut play = |s: &mut Rig, blocks: usize, events: &[Event]| -> Res {
                for i in 0..blocks {
                    s.service()?;
                    s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES_PER_BLOCK as u32, if i == 0 { events } else { &[] }, &[], &[]);
                }
                Ok(())
            };
            let on: Vec<Event> = (0..NOTES).map(|k| Event::note(true, 60 + k, 0.8, 0, 0, 0)).collect();
            let off: Vec<Event> = (0..NOTES).map(|k| Event::note(false, 60 + k, 0.0, 0, 0, 0)).collect();
            play(&mut s, 1500, &[])?; // past the load's first blocks, then at rest
            play(&mut s, 1500, &on)?; // notes held
            play(&mut s, 1500, &off)?; // their release tails (1 s), then at rest again
            s.save_measurements_now();
            let e = s.estimate("")?;
            assert!(e.plugins.len() == 1 && e.plugins.first().is_some_and(|p| !p.certain), "{what}: a few seconds of blocks is not yet a certain figure");
            Ok(())
        })();
        stop.store(true, Ordering::Relaxed);
        done
    })?;
    let (rest, voice) = (figure(home, "rest") * PERIOD_US, figure(home, "voice") * PERIOD_US);
    eprintln!("{what}: rest {rest:.0} us (spends {BLOCK_US:.0}), per voice {voice:.0} us (spends {VOICE_US:.0})");
    // Within a tenth and the worker's own few microseconds a block: a tenfold error is far outside, and so is the rest taken during
    // the release tails (a third more here) or the wall time of a thread sharing a core. With every core busy, within two fifths:
    // in a virtual machine (the Linux container on a Mac) the time its host takes a virtual core away counts as the guest thread's
    // CPU time (seen: a third more).
    let within = if busy_cores { 0.4 } else { 0.1 };
    let near = |measured: f64, spent: f64| (measured - spent).abs() <= within * spent + 15.0;
    assert!(near(rest, BLOCK_US), "{what}: the rest is the block's own CPU time: {rest}");
    assert!(near(voice, VOICE_US), "{what}: the cost per voice is a voice's CPU time: {voice}");
    Ok(())
}

#[test]
fn a_recorded_cost_is_the_plugins_own_cpu_time_per_block() -> Res {
    let Some([voices, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("measured-costs")?;
    place(&worker, 0);
    fixture_env("OSCAIRN_FIXTURE_CPU_CLOCK", Some("1"));
    fixture_env("OSCAIRN_FIXTURE_BLOCK_US", Some(&BLOCK_US.to_string()));
    fixture_env("OSCAIRN_FIXTURE_VOICE_US", Some(&VOICE_US.to_string()));
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000"); // unpaced: no block is given up
    measure(&home.0.join("alone"), &voices, "alone", false, false)?;
    measure(&home.0.join("extra"), &voices, "with the extra block", true, false)?;
    measure(&home.0.join("busy"), &voices, "every core busy", false, true)
}
