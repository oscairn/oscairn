// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn.widget-data/draft-1 (RFC 0051) as core/engine/tests/widget_data.cpp drove it on the plugin itself, in this process and in a worker:
//! what is read when, what a hostile plugin's feeds become, a feed that stalls while the audio goes on, and a table missing a function.
//! The C++ test's guard against allocation on the audio thread is not ported here. Its own test binary: the environment and the placement
//! policy are the process's.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, param_event, place, ClapEvent, Direct, Res};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::time::{Duration, Instant};

const FRAMES: usize = 64;

fn render(p: &Direct, events: &[ClapEvent]) -> Res {
    let mut out = vec![vec![0.0; FRAMES]; 2];
    p.process_audio(FRAMES as u32, &[], &mut out, events, None).map(|_| ())
}
/// Values of a feed, whatever its revision was.
fn read(p: &Direct, name: &str) -> Vec<f32> {
    p.0.widget_feed(name, None).and_then(|(_, values)| values).unwrap_or_default()
}
/// A worker can need more than one block: polled for a bounded time.
fn wait(mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    done()
}

fn exercise(label: &str, fixture: &str, worker: bool) -> Res {
    let p = Direct::load(fixture, "org.kick.test.stepped", 44100.0, FRAMES as u32)?;
    let without = Direct::load(fixture, "org.kick.test.synth", 44100.0, FRAMES as u32)?;
    assert!(without.0.widget_feed("curve", None).is_none(), "{label}: a plugin without the extension has no feed");
    for name in ["taken", "none", "long", "", "unknown"] {
        assert!(p.0.widget_feed(name, None).is_none(), "{label}: no feed '{name}'");
    }
    // Numbers that are not finite are 0; the same revision asked again brings no numbers.
    render(&p, &[])?;
    let first = p.0.widget_feed("curve", None).ok_or("no curve")?;
    assert_eq!(first.1, Some(vec![0.0, 0.0, 0.0]), "{label}: curve");
    let again = p.0.widget_feed("curve", Some(first.0));
    assert!(again.as_ref().is_some_and(|(revision, values)| *revision == first.0 && values.is_none()), "{label}: an unchanged feed brings no numbers");

    // One that follows the state: a count past its room is its room, and it is read again only after feed_changed.
    let once = vec![1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0];
    let twice = vec![2.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0];
    assert_eq!(read(&p, "frames"), once, "{label}: frames");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(read(&p, "frames"), once, "{label}: frames not read again without feed_changed");
    let mode = |m: f64| [param_event(9, m, 0)];
    render(&p, &mode(2.0))?;
    assert!(wait(|| read(&p, "curve") == [2.0, 0.0, 0.0]), "{label}: curve follows its parameter");
    assert!(wait(|| read(&p, "frames") == twice), "{label}: frames read again after feed_changed");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(read(&p, "frames"), twice, "{label}: one feed_changed is one more read");
    let changed = p.0.widget_feed("curve", Some(first.0));
    assert!(changed.is_some_and(|(revision, values)| revision != first.0 && values.is_some()), "{label}: a changed feed brings its numbers");

    // At most 30 reads a second, however often it is asked: "frames" counts its reads.
    let from = Instant::now();
    let mut reads = 2.0;
    while from.elapsed() < Duration::from_millis(300) {
        render(&p, &mode(2.0))?;
        if let Some(&count) = read(&p, "frames").first() {
            reads = count;
        }
    }
    let took = from.elapsed().as_secs_f64();
    assert!(reads > 2.0 && f64::from(reads - 2.0) <= took * 30.0 + 2.0, "{label}: {} reads in {took} s", reads - 2.0);
    if !worker {
        return Ok(());
    }

    // A read that takes 400 ms: no answer, soon; the audio goes on; and the late answer is never taken for another's.
    render(&p, &mode(4.0))?;
    let (stop, blocks) = (AtomicBool::new(false), AtomicU32::new(0));
    std::thread::scope(|scope| -> Res {
        let audio = scope.spawn(|| -> Res {
            let mut out = vec![vec![0.0; FRAMES]; 2];
            while !stop.load(Acquire) {
                p.process_audio(FRAMES as u32, &[], &mut out, &[], None)?;
                blocks.fetch_add(1, Release);
                std::thread::sleep(Duration::from_micros(500));
            }
            Ok(())
        });
        let run = || -> Res {
            std::thread::sleep(Duration::from_millis(50)); // past the 30 a second
            let (asked, before) = (Instant::now(), blocks.load(Acquire));
            assert!(p.0.widget_feed("curve", None).is_none(), "{label}: a stalled feed gives no numbers");
            assert!(p.0.widget_feed("frames", None).is_none(), "{label}: nor does another while it is stalled");
            let waited = asked.elapsed().as_secs_f64();
            assert!(waited < 0.35, "{label}: given up after {waited} s");
            p.0.service();
            let text = String::from_utf8_lossy(&p.0.parameter_text(8, 1.0)).into_owned();
            assert_eq!(text, "1.5 s", "{label}: another request gets its own answer after the stall");
            assert!(blocks.load(Acquire) > before, "{label}: the audio went on");
            Ok(())
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)); // the audio thread is stopped whatever happens
        stop.store(true, Release);
        let outcome = outcome.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        audio.join().map_err(|_| "the audio thread panicked")??;
        outcome
    })?;
    render(&p, &mode(3.0))?;
    assert!(wait(|| read(&p, "curve") == [3.0, 0.0, 0.0]), "{label}: the feed is back after its stall");
    Ok(())
}

#[test]
fn feeds_are_read_when_changed_at_most_30_times_a_second_stall_without_stopping_the_audio_and_an_incomplete_table_is_refused() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    for (label, worker, hosts) in common::placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        exercise(label, &fixture, !worker.is_empty())?;
    }
    place("", 0);
    #[cfg(not(windows))]
    {
        std::env::set_var("KICK_FIXTURE_FEEDS_INCOMPLETE", "1");
        let refused = Direct::load(&fixture, "org.kick.test.stepped", 44100.0, FRAMES as u32).err();
        std::env::remove_var("KICK_FIXTURE_FEEDS_INCOMPLETE");
        assert!(refused.is_some_and(|m| m.contains("Incomplete widget-data interface")), "a table missing a function is refused");
    }
    Ok(())
}
