// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_extra_block.cpp on the Rust worker host (RFC 0045's extra block, OSCAIRN_WORKER_EXTRA_BLOCK, experimental): a plugin listed
//! there renders each block in its worker while the engine plays the block before, so it sounds exactly one block late, sample for
//! sample, with its output events, and the result of each call one call late too; notes off and a panic take effect one block late
//! as well. Plugins not listed are not delayed, in a worker or in the engine. After its worker restarts, nothing the old worker
//! rendered is played. In a graph, the delayed part and the effect after it come out one block late, rendered either way.
//! Identical results, not timing: a period more for every block on a loaded machine (the budget is 500 ms). Where CI says so, the
//! check that no block was late is skipped; the sound is still compared.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use clap_sys::events::CLAP_EVENT_PARAM_VALUE;
use common::*;
use oscairn_clap_host::event::Event as ClapEvent;
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::Event;
use std::time::{Duration, Instant};

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
const LISTED: &str = "org.kick.test.synth,org.oscairn.basic-synth";

struct Block {
    l: Vec<f32>,
    r: Vec<f32>,
    ok: bool,
    values: Vec<u64>, // the fixture's gain reports, as bits
}
fn clap(events: &[Event]) -> Vec<ClapEvent> {
    events.iter().map(|e| ClapEvent { bytes: e.0 }).collect()
}
/// One block on a host, by process() or, as the graph's waves do, start_process and finish_process.
#[allow(unsafe_code)] // the host's process calls on this one thread, the buffers its own
fn render(host: &Plugin, events: &[Event], halves: bool, input: Option<&[Vec<f32>; 2]>) -> Block {
    let events = clap(events);
    // Not silence: what the host writes is checked.
    let (mut l, mut r) = (vec![7.0f32; FRAMES], vec![7.0f32; FRAMES]);
    let out = [l.as_mut_ptr(), r.as_mut_ptr()];
    let pointers = input.map(|i| [i[0].as_ptr(), i[1].as_ptr()]);
    let (inputs, ni) = pointers.as_ref().map_or((std::ptr::null(), 0), |p| (p.as_ptr(), 2));
    let ok = if halves {
        // SAFETY: the buffers are this call's and outlive finish_process; the events too.
        assert!(unsafe { host.start_process(inputs, ni, out.as_ptr(), 2, FRAMES as u32, events.as_ptr(), events.len() as u32, std::ptr::null()) }, "a block starts");
        host.finish_process()
    } else {
        // SAFETY: as above.
        unsafe { host.process(inputs, ni, out.as_ptr(), 2, FRAMES as u32, events.as_ptr(), events.len() as u32, std::ptr::null()) }
    };
    let values = host
        .output_events()
        .iter()
        .filter(|e| e.header().type_ == CLAP_EVENT_PARAM_VALUE)
        .map(|e| e.get::<clap_sys::events::clap_event_param_value>().value.to_bits())
        .collect();
    Block { l, r, ok, values }
}
fn silent(b: &Block) -> bool {
    b.l.iter().chain(&b.r).all(|&x| x == 0.0)
}
fn same(a: &Block, b: &Block) -> bool {
    a.l == b.l && a.r == b.r && a.ok == b.ok && a.values == b.values
}
fn notes_at(block: u32) -> Vec<Event> {
    // Each at its frame in the block.
    match block {
        3 => vec![Event::note(true, 60, 0.8, 37, 0, 0)],
        9 => vec![Event::note(false, 60, 0.0, 5, 0, 0)],
        14 => vec![Event::note(true, 64, 0.5, 0, 0, 0)],
        22 => vec![Event::note(true, 67, 0.5, 100, 0, 0)],
        _ => Vec::new(),
    }
}
fn load(worker: &str, path: &str, id: &str) -> Res<Plugin> {
    place(worker, 0);
    Plugin::load(path, id, RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message)
}
fn setup(name: &str) -> Res<Option<(Home, [String; 4])>> {
    let Some(f) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_NOTE_CRASH", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(None) };
    let home = Home::new(name)?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("500000"));
    fixture_env("OSCAIRN_WORKER_EXTRA_BLOCK", Some(LISTED));
    Ok(Some((home, f)))
}
fn stats(p: &Plugin) -> oscairn_clap_host::oscairn_clap_statistics {
    p.worker().expect("a plugin in a worker").worker_statistics()
}

/// A delayed synth against the same plugin in the engine, one block apart, and an effect in another worker (not listed) against the
/// engine's, block for block; a panic at block 18 on both.
#[test]
fn a_listed_plugin_sounds_one_block_late_sample_for_sample() -> Res {
    let Some((_home, [worker, fixture, ..])) = setup("extra-shifted")? else { return Ok(()) };
    let reference = load("", &fixture, "org.kick.test.synth")?;
    let delayed = load(&worker, &fixture, "org.kick.test.synth")?;
    let effect_here = load("", &fixture, "org.kick.test.effect")?;
    let effect = load(&worker, &fixture, "org.kick.test.effect")?;
    let mut expected: Vec<Block> = Vec::new();
    let mut effect_same = true;
    for block in 0..40u32 {
        let notes = notes_at(block);
        if block == 18 {
            reference.panic();
            delayed.panic();
        }
        expected.push(render(&reference, &notes, false, None));
        let got = render(&delayed, &notes, block % 2 == 1, None);
        if block == 0 {
            assert!(silent(&got) && got.ok && got.values.is_empty(), "the first block is silent, processed, with no events");
        } else {
            assert!(same(&got, &expected[block as usize - 1]), "block {block} plays block {}, its audio, events and result", block - 1);
        }
        let l: Vec<f32> = (0..FRAMES).map(|i| (block as usize * FRAMES + i) as f32 / 9000.0).collect();
        let input = [l.clone(), l.iter().map(|x| -x).collect()];
        effect_same = effect_same && same(&render(&effect_here, &notes, false, Some(&input)), &render(&effect, &notes, block % 2 == 0, Some(&input)));
    }
    let energy: f64 = expected.iter().flat_map(|b| &b.l).map(|&x| f64::from(x) * f64::from(x)).sum();
    assert!(energy > 0.0, "the comparison covers sound");
    assert!(effect_same, "a plugin not listed renders each block in that block");
    // The blocks handed to the worker (WorkerHost.cpp counted them where a block is started, which the delayed path reaches through
    // its own hand-over): one for each block, delayed or not.
    assert_eq!((stats(&delayed).calledBlocks, stats(&effect).calledBlocks), (40, 40), "each block handed to the worker once, delayed or not");
    assert!(expected[9].l[4] != 0.0 && expected[9].l[5] == 0.0, "the note ends where it was released (block 9, frame 5)");
    if !relaxed() {
        let s = stats(&delayed);
        assert!(s.silentBlocks == 0 && s.lateBlocks == 0, "no block missed with a period more");
    }
    Ok(())
}

/// A worker that crashes on a note (key 0) restarts; nothing it rendered before is played after, and a note played after it sounds
/// one block later, as from a fresh instance.
#[test]
fn nothing_the_old_worker_rendered_is_played_after_a_restart() -> Res {
    let Some((_home, [worker, _, crashing, _])) = setup("extra-restarted")? else { return Ok(()) };
    let delayed = load(&worker, &crashing, "org.kick.test.synth")?;
    let fresh = load("", &crashing, "org.kick.test.synth")?;
    render(&delayed, &[Event::note(true, 60, 0.8, 0, 0, 0)], false, None);
    assert!(!silent(&render(&delayed, &[], true, None)), "a held note sounds a block later");
    render(&delayed, &[Event::note(true, 0, 0.8, 0, 0, 0)], false, None); // the worker aborts on it
    let until = Instant::now() + Duration::from_secs(10);
    let (mut stale, mut after) = (false, 0u32);
    while Instant::now() < until && after < 8 {
        std::thread::sleep(Duration::from_micros(2667));
        let back = stats(&delayed).restarts == 1 && delayed.failure().is_empty();
        let b = render(&delayed, &[], after % 2 == 1, None);
        if back {
            stale = stale || !silent(&b); // the note held before the crash is gone with its voices
            after += 1;
        }
    }
    assert_eq!(after, 8, "the worker restarted: {}", delayed.failure());
    assert!(!stale, "after the restart, nothing the old worker rendered is played");
    let expected = render(&fresh, &[Event::note(true, 62, 0.8, 0, 0, 0)], false, None);
    assert!(silent(&render(&delayed, &[Event::note(true, 62, 0.8, 0, 0, 0)], false, None)), "a note after the restart: silent in its block");
    let got = render(&delayed, &[], true, None);
    // A restored worker reports its parameter values again; the audio is what is compared.
    assert!(got.l == expected.l && got.r == expected.r, "and sounds the next, as from a fresh instance (fading in after the restart aside, which ends in 10 ms)");
    Ok(())
}

/// A listed plugin's block stays with the worker between two calls, and with the audio stopped there is no next one: a worker that
/// dies then is not restarted, but the plugin can still be let go, and once blocks come again it is.
#[test]
fn a_worker_that_dies_while_nothing_plays_does_not_hold_the_plugin() -> Res {
    let Some((_home, [worker, fixture, ..])) = setup("extra-stopped")? else { return Ok(()) };
    let stopped = || -> Res<Plugin> {
        let p = load(&worker, &fixture, "org.kick.test.synth")?;
        render(&p, &[], false, None);
        oscairn_engine_core::kill_worker(p.worker().ok_or("in a worker")?.worker_pid());
        let until = Instant::now() + Duration::from_secs(10);
        while p.failure().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(500)); // its supervisor at the restart
        assert!(!p.failure().is_empty(), "the worker is gone and not back");
        Ok(p)
    };
    let p = stopped()?;
    let until = Instant::now() + Duration::from_secs(10);
    while (stats(&p).restarts == 0 || !p.failure().is_empty()) && Instant::now() < until {
        render(&p, &[], false, None);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!((stats(&p).restarts, p.failure()), (1, String::new()), "restarted once blocks came again");
    let p = stopped()?;
    let (told, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(p);
        let _ = told.send(());
    });
    answer.recv_timeout(Duration::from_secs(10)).map_err(|_| "the plugin was never let go")?;
    Ok(())
}

/// A graph: notes into the Basic Synth (listed) into the fixture's effect (not listed), each in a worker, against the same graph
/// without the extra block, in waves and one step at a time.
fn graph(parallel: bool) -> Res {
    let Some((_home, [worker, fixture, _, synth])) = setup(if parallel { "extra-graph-waves" } else { "extra-graph-steps" })? else { return Ok(()) };
    place(&worker, 0); // every plugin in a worker
    let build = || -> Res<GraphRig> {
        let mut g = GraphRig::new(RATE, FRAMES as u32)?;
        let (s, e) = (g.graph.add(&synth, "")?, g.graph.add(&fixture, "org.kick.test.effect")?);
        g.feed(s, None)?;
        g.wire(s, e)?;
        g.wire(e, 0xFFFF_FFFF)?;
        g.audio.set_parallel(parallel);
        g.commit()?;
        g.transport.set_playing(false);
        Ok(g)
    };
    fixture_env("OSCAIRN_WORKER_EXTRA_BLOCK", None);
    let mut plain = build()?;
    fixture_env("OSCAIRN_WORKER_EXTRA_BLOCK", Some(LISTED));
    let mut late = build()?;
    let (mut previous, mut shifted_same, mut energy) = (Vec::<f32>::new(), true, 0f64);
    for block in 0..60u32 {
        let notes = notes_at(block);
        let (_, al, ar) = plain.block(FRAMES, &notes);
        let (_, bl, br) = late.block(FRAMES, &notes);
        let a: Vec<f32> = al.into_iter().chain(ar).collect();
        let b: Vec<f32> = bl.into_iter().chain(br).collect();
        energy += a.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>();
        shifted_same = shifted_same && if block == 0 { b.iter().all(|&x| x == 0.0) } else { b == previous };
        previous = a;
    }
    assert!(energy > 0.0, "the graph made sound");
    assert!(shifted_same, "in a graph ({}), the delayed synth and the effect after it come out one block late, sample for sample", if parallel { "waves" } else { "one step at a time" });
    Ok(())
}
#[test]
fn in_a_graph_in_waves_the_delayed_synth_and_the_effect_after_it_come_out_one_block_late() -> Res {
    graph(true)
}
#[test]
fn in_a_graph_one_step_at_a_time_the_delayed_synth_and_the_effect_after_it_come_out_one_block_late() -> Res {
    graph(false)
}
