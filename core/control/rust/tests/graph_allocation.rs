// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's audio thread allocates nothing in the graphs the C++ tests of core/engine/tests ran under `forbidAllocation`: a flood of
//! notes through a tight note limit, a pool of prepared instances switching, held by a pedal and released, and a synth through an effect.
//! What the Rust allocator sees is the engine's and the host's; a plugin's own C++ allocations go to the C runtime, which this does not
//! count (the plugins' own are their authors'). The blocks' buffers, events and transport are made before the count starts.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_clap_sys::oscairn_sound_parameter_t as Parameter;
use oscairn_engine_core::graph::{GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::Event;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// Counts what a thread allocates and frees while COUNTING is set.
struct Counting;
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
thread_local!(static COUNTING: Cell<bool> = const { Cell::new(false) });
fn count() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        ALLOCATIONS.fetch_add(1, SeqCst);
    }
}
#[allow(unsafe_code)] // an allocator is unsafe to write; the crate denies it elsewhere
// SAFETY: System's allocator, unchanged; only counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's layout, passed on.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        count();
        // SAFETY: memory System.alloc gave, with its layout.
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const FRAMES: usize = 512;

/// One block of the graph: the allocations the engine made in it.
fn block(g: &mut GraphRig, events: &[Event], out: &mut [Vec<f32>; 2]) -> u64 {
    let now = g.transport.current();
    g.audio.begin_block();
    let outs = [out[0].as_mut_ptr(), out[1].as_mut_ptr()];
    let before = ALLOCATIONS.load(SeqCst);
    COUNTING.with(|c| c.set(true));
    let ok = g.audio.process(&outs, FRAMES as u32, Some(&now), events, None);
    COUNTING.with(|c| c.set(false));
    g.transport.advance(FRAMES as u32);
    assert!(ok, "a block renders");
    ALLOCATIONS.load(SeqCst) - before
}
fn on(key: u8) -> Event {
    Event::midi(0x90, key, 100, 0)
}
fn off(key: u8) -> Event {
    Event::midi(0x80, key, 0, 0)
}

#[test]
fn the_audio_thread_allocates_nothing_through_note_floods_instance_switches_and_an_effect() -> Res {
    let Some([synth, effect, memory]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-allocation")?;
    place("", 0);
    let mut out = [vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]];
    let mut allocated = 0;

    // A flood of notes past a tight limit, then their releases and a panic, in the Basic Synth.
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let node = g.plug(&synth, "", &[])?;
    let flood: Vec<Event> = (0..100u8).map(|k| Event::note(true, 20 + i16::from(k), 1.0, u32::from(k), 0, 0)).collect();
    let releases: Vec<Event> = (0..100u8).map(|k| Event::note(false, 20 + i16::from(k), 0.0, u32::from(k), 0, 0)).collect();
    for _ in 0..8 {
        allocated += block(&mut g, &flood, &mut out);
        allocated += block(&mut g, &[], &mut out);
        allocated += block(&mut g, &releases, &mut out);
    }
    g.host(node).panic();
    allocated += block(&mut g, &[], &mut out);
    assert_eq!(allocated, 0, "a note flood allocates nothing on the audio thread");

    // A pool of prepared instances: switching while held, a pedal, a release, and thousands of notes.
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let node = g.plug(&memory, "org.kick.test.midi", &[])?;
    let host = g.host(node);
    let prepare = |value: f64| host.prepare_sound("Prepared", &[Parameter { id: 7, value }], "", "", "", "", "").map_err(|f| f.message);
    let (a, b) = (prepare(0.25)?, prepare(0.75)?);
    allocated += block(&mut g, &[], &mut out);
    host.select_sound(a, -1).map_err(|f| f.message)?;
    allocated += block(&mut g, &[on(60)], &mut out);
    host.select_sound(b, -1).map_err(|f| f.message)?;
    for events in [vec![], vec![on(60)], vec![Event::midi(0xb0, 64, 127, 0)], vec![off(60)], vec![Event::midi(0xb0, 64, 0, 0)], vec![off(60)]] {
        allocated += block(&mut g, &events, &mut out);
    }
    host.select_sound(0, -1).map_err(|f| f.message)?;
    for _ in 0..600 {
        allocated += block(&mut g, &[on(60)], &mut out);
        allocated += block(&mut g, &[off(60)], &mut out);
    }
    assert_eq!(allocated, 0, "a pool of prepared instances allocates nothing on the audio thread");

    // A synth through an effect, in series.
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let (s, e) = (g.graph.add(&synth, "")?, g.graph.add(&effect, "")?);
    g.graph.connect_notes(GRAPH_INPUT, s, &[]).map_err(|r| r.0.to_owned())?;
    g.graph.connect_nodes(s, e).map_err(|r| r.0.to_owned())?;
    g.graph.connect_nodes(e, GRAPH_OUTPUT).map_err(|r| r.0.to_owned())?;
    g.graph.commit(true).map_err(|r| r.0.to_owned())?;
    for _ in 0..16 {
        allocated += block(&mut g, &[on(60)], &mut out);
        allocated += block(&mut g, &[off(60)], &mut out);
    }
    assert_eq!(allocated, 0, "a synth through an effect allocates nothing on the audio thread");
    Ok(())
}
