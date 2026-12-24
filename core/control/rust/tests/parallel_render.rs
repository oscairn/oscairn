// SPDX-License-Identifier: AGPL-3.0-or-later
//! parallel_render.cpp on the Rust engine's Graph (RFC 0034): a graph whose parts render at the same time renders exactly what it
//! renders one part after another: every sample, and the events each node gets and sends, in the same order. Run once with plugins in
//! the engine and once with every plugin in a worker, and in plugin hosts.
//! Its own test binary: the environment and the placement policy are the process's.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::graph::{Listener, Zone, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::Event;

/// Each node's events, in and out, as the graph reports them: node, direction, time and type.
struct Recorder(Vec<u64>);
impl Listener for Recorder {
    fn events(&mut self, node: u32, events: &[Event], emitted: bool) {
        for e in events {
            if self.0.len() >= self.0.capacity() {
                return;
            }
            let (kind, time) = (u16::from_le_bytes([e.0[10], e.0[11]]), u32::from_le_bytes([e.0[4], e.0[5], e.0[6], e.0[7]]));
            self.0.push(u64::from(node) << 48 | u64::from(emitted) << 47 | u64::from(kind) << 32 | u64::from(time));
        }
    }
}

fn parts(transpose_path: &str, synth: &str, delay_path: &str, parallel: bool) -> Res<GraphRig> {
    let mut g = GraphRig::new(48000.0, 256)?;
    g.audio.set_parallel(parallel);
    // Three parts from the input: one through a note effect, two straight; two go through delays sharing one engine (effect
    // contexts, which never render at the same time).
    let transpose = g.graph.add(transpose_path, "")?;
    let (a, b, c) = (g.graph.add(synth, "")?, g.graph.add(synth, "")?, g.graph.add(synth, "")?);
    let delay = g.graph.add(delay_path, "")?;
    let context = g.graph.add_effect_context(delay)?;
    g.feed(transpose, Some(Zone::new([0, 127], [0.0, 1.0], 0x0003, 0, 1.0, 0.0)))?;
    g.graph.connect_notes(transpose, a, &[]).map_err(|r| r.0)?;
    g.feed(b, Some(Zone::new([0, 127], [0.0, 1.0], 0x0004, 0, 1.0, 0.0)))?;
    g.feed(c, None)?;
    g.wire(a, delay)?;
    g.wire(delay, GRAPH_OUTPUT)?;
    g.wire(b, context)?;
    g.wire(context, GRAPH_OUTPUT)?;
    g.wire(c, GRAPH_OUTPUT)?;
    g.graph.node(delay).unwrap().host.set_parameter(1, 0.125);
    g.graph.node(context).unwrap().host.set_parameter(1, 0.25);
    g.commit()?;
    let _ = GRAPH_INPUT;
    Ok(g)
}

fn compare(transpose: &str, synth: &str, delay: &str, name: &str) -> Res {
    let (mut serial, mut parallel) = (parts(transpose, synth, delay, false)?, parts(transpose, synth, delay, true)?);
    let (mut seen_a, mut seen_b) = (Recorder(Vec::with_capacity(1 << 20)), Recorder(Vec::with_capacity(1 << 20)));
    let (mut x, mut y) = ([[0f32; 256]; 2], [[0f32; 256]; 2]);
    let mut seed = 1u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 8
    };
    let (mut energy, mut held) = (0f64, [false; 128]);
    for block in 0..1500u32 {
        // Uneven blocks, some larger than a worker's shared buffer is not: all within maxFrames.
        let frames = if block % 3 != 0 { 128 } else { 37 };
        let mut events = [Event::default(); 4];
        let mut count = 0;
        let mut time = 0;
        while time < frames && count < events.len() {
            let (key, channel) = (48 + (next() % 24) as i16, (next() % 4) as i16);
            events[count] = if held[key as usize] { Event::note(false, key, 0.0, time, channel, 0) } else { Event::note(true, key, 0.5 + f64::from(next() % 50) / 100.0, time, channel, 0) };
            held[key as usize] = !held[key as usize];
            count += 1;
            time += 1 + next() % 64;
        }
        let [xl, xr] = &mut x;
        let [yl, yr] = &mut y;
        let (xs, ys) = ([xl.as_mut_ptr(), xr.as_mut_ptr()], [yl.as_mut_ptr(), yr.as_mut_ptr()]);
        serial.audio.begin_block();
        parallel.audio.begin_block();
        let ok = forbid_allocation(|| {
            let a = serial.audio.process_with_listener(&[], &xs, frames, None, &events[..count], None, Some(&mut seen_a));
            let b = parallel.audio.process_with_listener(&[], &ys, frames, None, &events[..count], None, Some(&mut seen_b));
            a & b
        });
        assert!(ok, "{name}: both render");
        for c in 0..2 {
            for i in 0..frames as usize {
                assert!(x[c][i].to_bits() == y[c][i].to_bits(), "{name}: every sample the same, rendered serially and in parallel (block {block}, channel {c}, frame {i})");
                energy += f64::from(x[c][i].abs());
            }
        }
        serial.graph.service();
        parallel.graph.service();
    }
    assert!(energy > 1.0, "{name}: the parts sound");
    assert!(seen_a.0.len() > 1000 && seen_a.0 == seen_b.0, "{name}: the same events in and out of every node, in the same order ({} against {})", seen_a.0.len(), seen_b.0.len());
    assert!(serial.graph.event_drops() == 0 && parallel.graph.event_drops() == 0, "{name}: no events dropped");
    Ok(())
}

#[test]
fn parallel_rendering_matches_serial_rendering() -> Res {
    let Some([transpose, synth, delay]) = fixtures(["OSCAIRN_TEST_TRANSPOSE", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("parallel-render")?;
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        compare(&transpose, &synth, &delay, name)?;
    }
    place("", 0);
    Ok(())
}
