// SPDX-License-Identifier: AGPL-3.0-or-later
//! Audio routes on the engine's Graph alone, over a five-channel capture and playback layout, as core/engine/tests/audio_routing.cpp
//! drove them with the audio ports fixture: independent buses and a sidechain, port IDs, ranges, gains and their ramp, a failed
//! commit, aliased buffers, edits while another thread renders, capacity, the main bus, many buses, a rescan, and live-gain routes.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Connection, Port, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::rpc::JsonRpc;
use oscairn_control::Session;
use oscairn_engine_core::transport::Transport;

const RATE: f64 = 48000.0;
const DECK_A: u32 = 7;
const SIDECHAIN: u32 = 9;
const DECK_B: u32 = 11;
const MASTER: u32 = 100;
const CUE: u32 = 200;
const RECORD: u32 = 300;
const VALUES: [f32; 5] = [1.0, 2.0, 3.0, 11.0, 13.0];

fn port(id: u32, channels: u32) -> Port {
    Port { id, channels }
}
fn layout() -> Res<GraphRig> {
    let (graph, audio) = oscairn_engine_core::graph::Graph::with_layout(
        RATE,
        64,
        vec![port(DECK_A, 2), port(SIDECHAIN, 1), port(DECK_B, 2)],
        vec![port(MASTER, 2), port(CUE, 2), port(RECORD, 1)],
    )
    .map_err(|r| r.0.to_owned())?;
    Ok(GraphRig { audio, graph, transport: Transport::new(RATE, 120.0), sends: None })
}
fn route(from: (u32, u32, u32), to: (u32, u32, u32), channels: u32, gain: f64) -> Connection {
    Connection { from, to, channels, gain, live: [0; 4] }
}
fn connect(g: &mut GraphRig, c: Connection) -> Res {
    g.graph.connect_audio(&c).map_err(|r| r.0.to_owned())
}
fn commit(g: &mut GraphRig, ramp: bool) -> Res {
    g.graph.commit(ramp).map_err(|r| r.0.to_owned())
}
fn refused(g: &mut GraphRig, c: Connection, why: &str) {
    assert!(g.graph.connect_audio(&c).is_err(), "{why}");
}

/// What the five channels held: the capture's input values `VALUES` or the given inputs, and what each output channel played.
struct Played {
    ok: bool,
    out: [Vec<f32>; 5],
}
fn render(g: &mut GraphRig, frames: usize) -> Played {
    render_of(g, frames, VALUES)
}
fn render_of(g: &mut GraphRig, frames: usize, values: [f32; 5]) -> Played {
    let input: Vec<Vec<f32>> = values.iter().map(|&v| vec![v; frames]).collect();
    let ins: Vec<*const f32> = input.iter().map(|c| c.as_ptr()).collect();
    let mut out: [Vec<f32>; 5] = std::array::from_fn(|_| vec![-1.0; frames]);
    let outs: Vec<*mut f32> = out.iter_mut().map(|c| c.as_mut_ptr()).collect();
    g.audio.begin_block();
    let ok = g.audio.process_with_listener(&ins, &outs, frames as u32, None, &[], None, None, None);
    Played { ok, out }
}
fn expect(p: &Played, values: [f32; 5]) {
    for (c, want) in values.iter().enumerate() {
        assert!(p.out[c].iter().all(|v| v == want), "channel {c} is {:?}, expected {want}", &p.out[c][..3]);
    }
}
fn play(g: &mut GraphRig, values: [f32; 5]) {
    let p = render(g, 64);
    assert!(p.ok, "renders");
    expect(&p, values);
}

#[test]
fn independent_buses_and_a_sidechain_route_exactly_and_a_failed_commit_keeps_the_plan() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("graph-audio-routing-buses")?;
    place("", 0);
    let mut g = layout()?;
    let n = g.graph.add(&fixture, "org.oscairn.test.audio-ports")?;
    connect(&mut g, route((GRAPH_INPUT, DECK_A, 0), (n, 10, 0), 2, 1.0))?;
    connect(&mut g, route((GRAPH_INPUT, SIDECHAIN, 0), (n, 20, 0), 1, 1.0))?;
    connect(&mut g, route((n, 30, 0), (GRAPH_OUTPUT, MASTER, 0), 2, 1.0))?;
    let cue = route((GRAPH_INPUT, DECK_B, 0), (GRAPH_OUTPUT, CUE, 0), 2, 1.0);
    connect(&mut g, cue)?;
    connect(&mut g, cue)?;
    connect(&mut g, route((n, 40, 0), (GRAPH_OUTPUT, RECORD, 0), 1, 1.0))?;
    commit(&mut g, false)?;
    play(&mut g, [31.0, 62.0, 11.0, 13.0, 3.0]);
    assert_eq!(g.graph.audio_routes().len(), 8, "duplicate route idempotent");
    // Buffer sizes, sidechains and routing remain correct with uneven render blocks.
    let uneven = render(&mut g, 37);
    assert!(uneven.ok, "uneven blocks");
    expect(&uneven, [31.0, 62.0, 11.0, 13.0, 3.0]);
    refused(&mut g, route((n, 0, 0), (GRAPH_OUTPUT, MASTER, 0), 1, 1.0), "port IDs are not array indices");
    refused(&mut g, route((n, 30, 1), (GRAPH_OUTPUT, MASTER, 0), 2, 1.0), "range cannot cross port boundary");
    refused(&mut g, route((GRAPH_INPUT, DECK_A, 0), (GRAPH_OUTPUT, 999, 0), 1, 1.0), "missing output bus rejected");
    refused(&mut g, route((n, 30, 0), (n, 10, 0), 0, 1.0), "zero count rejected");
    let cycle = route((n, 30, 0), (n, 10, 0), 2, 1.0);
    connect(&mut g, cycle)?;
    assert!(g.graph.commit(false).is_err(), "explicit-route cycle rejected");
    play(&mut g, [31.0, 62.0, 11.0, 13.0, 3.0]); // the previous plan survives the failed commit
    g.graph.disconnect_route(&cycle).map_err(|r| r.0.to_owned())?;
    g.graph.disconnect_route(&cue).map_err(|r| r.0.to_owned())?;
    play(&mut g, [31.0, 62.0, 11.0, 13.0, 3.0]); // a staged disconnect leaves live routing until the commit
    commit(&mut g, false)?;
    play(&mut g, [31.0, 62.0, 0.0, 0.0, 3.0]);
    // Deliberate stereo-to-mono fold: each channel gets an explicit half-gain route.
    connect(&mut g, route((GRAPH_INPUT, DECK_B, 0), (GRAPH_OUTPUT, CUE, 0), 1, 0.5))?;
    connect(&mut g, route((GRAPH_INPUT, DECK_B, 1), (GRAPH_OUTPUT, CUE, 0), 1, 0.5))?;
    commit(&mut g, false)?;
    play(&mut g, [31.0, 62.0, 12.0, 0.0, 3.0]);
    Ok(())
}

// A tail too quiet for a normal number is silence (#852), and the thread, a DAW's, has its own setting back after the block.
#[test]
fn a_block_flushes_subnormal_numbers_and_leaves_the_threads_setting() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("graph-audio-routing-subnormal")?;
    place("", 0);
    let mut g = layout()?;
    let n = g.graph.add(&fixture, "org.oscairn.test.audio-ports")?;
    connect(&mut g, route((GRAPH_INPUT, DECK_A, 0), (n, 10, 0), 2, 1.0))?;
    connect(&mut g, route((n, 30, 0), (GRAPH_OUTPUT, MASTER, 0), 2, 1.0))?;
    connect(&mut g, route((GRAPH_INPUT, DECK_B, 0), (GRAPH_OUTPUT, CUE, 0), 2, 0.5))?;
    commit(&mut g, false)?;
    let quiet = || std::hint::black_box(f32::MIN_POSITIVE) * std::hint::black_box(0.5);
    assert!(quiet() > 0.0, "not flushed before");
    let p = render_of(&mut g, 64, [f32::MIN_POSITIVE / 4.0; 5]);
    assert!(p.ok, "renders");
    expect(&p, [0.0; 5]); // through the plugin's sum, and through a route's gain
    assert!(quiet() > 0.0, "nor after");
    Ok(())
}

// A changed gain ramps over 5 ms (240 samples here) rather than stepping: a fader swept fast follows without a click.
#[test]
fn a_changed_route_gain_ramps_over_five_milliseconds_not_a_step() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("graph-audio-routing-ramp")?;
    place("", 0);
    let mut g = layout()?;
    let n = g.graph.add(&fixture, "org.oscairn.test.audio-ports")?;
    connect(&mut g, route((GRAPH_INPUT, DECK_A, 0), (n, 10, 0), 2, 1.0))?;
    connect(&mut g, route((n, 30, 0), (GRAPH_OUTPUT, MASTER, 0), 2, 1.0))?;
    for c in 0..2 {
        connect(&mut g, route((GRAPH_INPUT, DECK_B, c), (GRAPH_OUTPUT, CUE, 0), 1, 0.5))?;
    }
    commit(&mut g, false)?;
    let gain = |g: &mut GraphRig, v: f64| -> Res {
        for c in 0..2 {
            connect(g, route((GRAPH_INPUT, DECK_B, c), (GRAPH_OUTPUT, CUE, 0), 1, v))?;
        }
        commit(g, true)
    };
    let cue = |p: &Played, i: usize| p.out[2][i];
    let first = render(&mut g, 64);
    assert!(first.ok && cue(&first, 0) == 12.0, "the cue sums the deck's two channels at half gain");
    gain(&mut g, 0.25)?;
    let p = render(&mut g, 64);
    assert!(p.ok);
    assert!(cue(&p, 0) < 12.0 && cue(&p, 0) > 11.9 && cue(&p, 63) > 10.0 && cue(&p, 63) < cue(&p, 0), "a changed gain starts ramping, not stepping");
    for _ in 0..3 {
        assert!(render(&mut g, 64).ok);
    }
    let p = render(&mut g, 64);
    assert!((cue(&p, 63) - 6.0).abs() < 1e-4, "and reaches its new gain within 5 ms");
    let p = render(&mut g, 64);
    assert!(p.ok && p.out[2].iter().all(|&v| v == 6.0));
    gain(&mut g, 0.5)?;
    for _ in 0..5 {
        assert!(render(&mut g, 64).ok);
    }
    let p = render(&mut g, 64);
    assert!(p.out[2].iter().all(|&v| v == 12.0));
    Ok(())
}

#[test]
fn a_missing_output_fails_the_block_and_aliased_or_absent_buffers_are_handled() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("graph-audio-routing-buffers")?;
    place("", 0);
    let mut g = layout()?;
    let n = g.graph.add(&fixture, "org.oscairn.test.audio-ports")?;
    connect(&mut g, route((GRAPH_INPUT, DECK_A, 0), (n, 10, 0), 2, 1.0))?;
    connect(&mut g, route((GRAPH_INPUT, SIDECHAIN, 0), (n, 20, 0), 1, 1.0))?;
    connect(&mut g, route((n, 30, 0), (GRAPH_OUTPUT, MASTER, 0), 2, 1.0))?;
    connect(&mut g, route((GRAPH_INPUT, DECK_B, 0), (GRAPH_OUTPUT, CUE, 0), 2, 1.0))?;
    commit(&mut g, false)?;
    play(&mut g, [31.0, 62.0, 11.0, 13.0, 0.0]);
    // Two outputs where the layout has five: the block fails and master is silenced, not rerouted.
    let input: Vec<Vec<f32>> = VALUES.iter().map(|&v| vec![v; 64]).collect();
    let ins: Vec<*const f32> = input.iter().map(|c| c.as_ptr()).collect();
    let mut out = [vec![7.0f32; 64], vec![7.0f32; 64]];
    let outs: Vec<*mut f32> = out.iter_mut().map(|c| c.as_mut_ptr()).collect();
    g.audio.begin_block();
    assert!(!g.audio.process_with_listener(&ins, &outs, 64, None, &[], None, None, None), "missing cue outputs fail rather than reroute to master");
    assert!(out[0].iter().all(|&v| v == 0.0), "failed output layout silences master");
    // The same buffers for capture and playback: the input is copied before the outputs are cleared.
    let mut shared: Vec<Vec<f32>> = VALUES.iter().map(|&v| vec![v; 64]).collect();
    let pointers: Vec<*mut f32> = shared.iter_mut().map(|c| c.as_mut_ptr()).collect();
    let ins: Vec<*const f32> = pointers.iter().map(|&p| p.cast_const()).collect();
    g.audio.begin_block();
    assert!(g.audio.process_with_listener(&ins, &pointers, 64, None, &[], None, None, None), "aliased capture/playback");
    assert_eq!((shared[0][0], shared[1][0], shared[2][0]), (31.0, 62.0, 11.0), "input copy precedes output clearing");
    // No capture at all is silence in.
    let mut silent: [Vec<f32>; 5] = std::array::from_fn(|_| vec![5.0; 64]);
    let outs: Vec<*mut f32> = silent.iter_mut().map(|c| c.as_mut_ptr()).collect();
    g.audio.begin_block();
    assert!(g.audio.process_with_listener(&[], &outs, 64, None, &[], None, None, None), "missing capture is silence");
    assert!(silent.iter().all(|c| c.iter().all(|&v| v == 0.0)));
    Ok(())
}

// Routes edited from the control thread while another thread renders: every block valid, the cue one of the two settings.
#[test]
fn routes_edited_while_another_thread_renders_are_always_whole() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("graph-audio-routing-live")?;
    place("", 0);
    let mut g = layout()?;
    let n = g.graph.add(&fixture, "org.oscairn.test.audio-ports")?;
    connect(&mut g, route((GRAPH_INPUT, DECK_A, 0), (n, 10, 0), 2, 1.0))?;
    connect(&mut g, route((GRAPH_INPUT, SIDECHAIN, 0), (n, 20, 0), 1, 1.0))?;
    connect(&mut g, route((n, 30, 0), (GRAPH_OUTPUT, MASTER, 0), 2, 1.0))?;
    connect(&mut g, route((GRAPH_INPUT, DECK_B, 0), (GRAPH_OUTPUT, CUE, 0), 2, 1.0))?;
    commit(&mut g, false)?;
    let live = route((GRAPH_INPUT, DECK_A, 0), (GRAPH_OUTPUT, CUE, 0), 2, 1.0);
    let (stop, valid) = (std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(true));
    let GraphRig { graph, audio, transport, .. } = &mut g;
    let _ = transport;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let input: Vec<Vec<f32>> = VALUES.iter().map(|&v| vec![v; 64]).collect();
            let ins: Vec<*const f32> = input.iter().map(|c| c.as_ptr()).collect();
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let mut out: [Vec<f32>; 5] = std::array::from_fn(|_| vec![-1.0; 64]);
                let outs: Vec<*mut f32> = out.iter_mut().map(|c| c.as_mut_ptr()).collect();
                audio.begin_block();
                let ok = audio.process_with_listener(&ins, &outs, 64, None, &[], None, None, None);
                let cue = (out[2][0], out[3][0]);
                if !ok || out[0][0] != 31.0 || out[1][0] != 62.0 || !(cue == (11.0, 13.0) || cue == (12.0, 15.0)) {
                    valid.store(false, std::sync::atomic::Ordering::SeqCst);
                }
            }
        });
        for _ in 0..50 {
            graph.connect_audio(&live).unwrap();
            graph.commit(false).unwrap();
            graph.disconnect_route(&live).unwrap();
            graph.commit(false).unwrap();
            graph.collect();
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert!(valid.load(std::sync::atomic::Ordering::SeqCst), "live route editing leaves every block whole");
    Ok(())
}

// Range and single-channel connections address the same routes; gain is a property, not part of a route's identity.
#[test]
fn overlapping_ranges_share_routes_and_the_main_bus_helper_shares_their_storage() -> Res {
    let _home = Home::new("graph-audio-routing-identity")?;
    place("", 0);
    let mut g = layout()?;
    connect(&mut g, route((GRAPH_INPUT, DECK_A, 0), (GRAPH_OUTPUT, MASTER, 0), 2, 0.5))?;
    connect(&mut g, route((GRAPH_INPUT, DECK_A, 0), (GRAPH_OUTPUT, MASTER, 0), 1, 1.0))?;
    commit(&mut g, false)?;
    play(&mut g, [1.0, 1.0, 0.0, 0.0, 0.0]);
    assert_eq!(g.graph.audio_routes().len(), 2, "overlapping ranges do not duplicate channel pairs");
    g.graph.disconnect_route(&route((GRAPH_INPUT, DECK_A, 0), (GRAPH_OUTPUT, MASTER, 0), 2, 0.0)).map_err(|r| r.0.to_owned())?;
    commit(&mut g, false)?;
    play(&mut g, [0.0; 5]);
    g.graph.connect_nodes(GRAPH_INPUT, GRAPH_OUTPUT).map_err(|r| r.0.to_owned())?;
    connect(&mut g, route((GRAPH_INPUT, DECK_A, 0), (GRAPH_OUTPUT, MASTER, 0), 2, 1.0))?;
    assert_eq!(g.graph.audio_routes().len(), 2, "main bus helper and explicit routes share storage");
    g.graph.disconnect_nodes(GRAPH_INPUT, GRAPH_OUTPUT);
    assert!(g.graph.audio_routes().is_empty(), "node disconnect removes explicit routes");
    Ok(())
}

// Filling a multi-channel operation cannot leave a partial route on failure.
#[test]
fn a_connection_past_the_capacity_leaves_no_partial_edit() -> Res {
    let _home = Home::new("graph-audio-routing-capacity")?;
    place("", 0);
    let (graph, audio) = oscairn_engine_core::graph::Graph::with_layout(RATE, 64, vec![port(0, 1), port(1, 255)], vec![port(0, 2), port(1, 254)]).map_err(|r| r.0.to_owned())?;
    let mut g = GraphRig { audio, graph, transport: Transport::new(RATE, 120.0), sends: None };
    for i in 0..4095 {
        connect(&mut g, route((GRAPH_INPUT, 1, i / 254), (GRAPH_OUTPUT, 1, i % 254), 1, 1.0))?;
    }
    let before = g.graph.audio_routes();
    assert!(g.graph.connect_nodes(GRAPH_INPUT, GRAPH_OUTPUT).is_err(), "whole mono-to-stereo operation respects capacity");
    assert!(g.graph.audio_routes() == before, "failed convenience operation leaves no partial edit");
    Ok(())
}

#[test]
fn the_main_bus_routes_automatically_and_seventeen_stereo_buses_fit_but_eighteen_do_not() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("graph-audio-routing-main")?;
    place("", 0);
    let mut g = layout()?;
    let n = g.graph.add(&fixture, "org.oscairn.test.audio-ports")?;
    g.graph.connect_nodes(GRAPH_INPUT, n).map_err(|r| r.0.to_owned())?;
    g.graph.connect_nodes(n, GRAPH_OUTPUT).map_err(|r| r.0.to_owned())?;
    commit(&mut g, false)?;
    play(&mut g, [1.0, 2.0, 0.0, 0.0, 0.0]);
    let mut many = layout()?;
    let multi = many.graph.add(&fixture, "org.oscairn.test.many-ports")?;
    let host = many.host(multi);
    assert_eq!((host.ports(true, <[_]>::len), host.ports(false, <[_]>::len)), (17, 17), "17 stereo buses fit the 64-channel budget");
    many.graph.connect_nodes(GRAPH_INPUT, multi).map_err(|r| r.0.to_owned())?;
    many.graph.connect_nodes(multi, GRAPH_OUTPUT).map_err(|r| r.0.to_owned())?;
    commit(&mut many, false)?;
    play(&mut many, [1.0, 2.0, 0.0, 0.0, 0.0]);
    connect(&mut many, route((GRAPH_INPUT, DECK_B, 0), (multi, 116, 0), 2, 1.0))?;
    connect(&mut many, route((multi, 216, 0), (GRAPH_OUTPUT, CUE, 0), 2, 1.0))?;
    commit(&mut many, false)?;
    play(&mut many, [1.0, 2.0, 11.0, 13.0, 0.0]); // the last auxiliary bus, routed explicitly
    assert!(many.graph.add(&fixture, "org.oscairn.test.excessive-ports").is_err(), "total channels remain bounded");
    Ok(())
}

// A plugin whose CLAP port layout changes after a rescan fails the block instead of redirecting the cue; a rejected rescan keeps port identities.
#[test]
fn a_changed_port_layout_after_a_rescan_fails_the_block_instead_of_redirecting_the_cue() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("graph-audio-routing-rescan")?;
    place("", 0);
    let mut g = layout()?;
    let n = g.graph.add(&fixture, "org.oscairn.test.audio-ports")?;
    connect(&mut g, route((GRAPH_INPUT, SIDECHAIN, 0), (n, 20, 0), 1, 1.0))?;
    connect(&mut g, route((n, 30, 0), (GRAPH_OUTPUT, CUE, 0), 2, 1.0))?;
    commit(&mut g, false)?;
    let mut input: Vec<Vec<f32>> = VALUES.iter().map(|&v| vec![v; 64]).collect();
    input[2].fill(99.0); // the fixture asks for a rescan when its sidechain reads 99
    let block = |g: &mut GraphRig| {
        let ins: Vec<*const f32> = input.iter().map(|c| c.as_ptr()).collect();
        let mut out: [Vec<f32>; 5] = std::array::from_fn(|_| vec![-1.0; 64]);
        let outs: Vec<*mut f32> = out.iter_mut().map(|c| c.as_mut_ptr()).collect();
        g.audio.begin_block();
        (g.audio.process_with_listener(&ins, &outs, 64, None, &[], None, None, None), out)
    };
    assert!(block(&mut g).0, "initial layout before rescan");
    g.host(n).service();
    assert_eq!(g.host(n).ports(false, |p| p[0].id), 30, "rejected rescan preserves original port identities");
    let (ok, out) = block(&mut g);
    assert!(!ok, "changed CLAP port layout fails instead of redirecting cue");
    assert!(out.iter().all(|c| c.iter().all(|&v| v == 0.0)));
    Ok(())
}

// One route per set of live gains: two ways between the same channels through different live gains are two routes, each scaled by its
// own slots, and they sum as one baked route would, within float rounding. Reconnecting one keeps the other; disconnect takes its own.
#[test]
fn two_ways_through_different_live_gains_are_two_routes_that_sum_as_one_baked_route() -> Res {
    let _home = Home::new("graph-audio-routing-live-gains")?;
    place("", 0);
    let (mut split, mut baked) = (layout()?, layout()?);
    let (fader, send, bus, master, fixed) = (0.7f64, 0.0003f64, 0.25f64, 0.4973f64, 0.8f64);
    for (slot, v) in [(1, fader), (2, send), (3, master), (4, bus)] {
        split.graph.set_live_gain(slot, v as f32, false);
    }
    let through = |live: [u8; 4], gain: f64| Connection { from: (GRAPH_INPUT, DECK_A, 0), to: (GRAPH_OUTPUT, MASTER, 0), channels: 1, gain, live };
    connect(&mut split, through([1, 3, 0, 0], fixed))?;
    connect(&mut split, through([1, 4, 2, 3], fixed))?;
    commit(&mut split, false)?;
    assert_eq!(split.graph.audio_routes().len(), 2, "two ways through different live gains are two routes");
    connect(&mut baked, through([0; 4], fixed * fader * master + fixed * fader * bus * send * master))?;
    commit(&mut baked, false)?;
    let (mut a, mut b) = (render(&mut split, 64), render(&mut baked, 64));
    for _ in 0..2 {
        (a, b) = (render(&mut split, 64), render(&mut baked, 64));
        assert!(a.ok && b.ok);
    }
    let most = (0..64).map(|f| (a.out[0][f] - b.out[0][f]).abs()).fold(0.0f32, f32::max);
    assert!(most <= 4.0 * f32::EPSILON * b.out[0][63].abs(), "two live routes sum as one baked route, within float rounding: {most}");
    connect(&mut split, through([1, 3, 0, 0], 0.5))?;
    assert_eq!(split.graph.audio_routes().len(), 2, "reconnecting one route updates its gain, the other stays");
    split.graph.disconnect_route(&through([1, 4, 2, 3], 0.0)).map_err(|r| r.0.to_owned())?;
    let left = split.graph.audio_routes();
    assert!(left.len() == 1 && left[0].gain == 0.5, "disconnect takes its own route only");
    Ok(())
}

// The same routes by JSON: an explicit route with fromPort and toPort is accepted and renders through the Session; the snapshot keeps the ports.
#[test]
fn an_explicit_json_route_renders_through_the_session_and_the_snapshot_keeps_its_ports() -> Res {
    let _home = Home::new("graph-audio-routing-json")?;
    place("", 0);
    let mut s = Session::with_layout(RATE, 64, vec![port(DECK_A, 2), port(SIDECHAIN, 1), port(DECK_B, 2)], vec![port(MASTER, 2), port(CUE, 2), port(RECORD, 1)])?;
    let mut audio = s.take_audio().ok_or("no audio half")?;
    let mut rpc = JsonRpc::new();
    let reply = common::ask(
        &mut rpc,
        &mut s,
        "graph.connect",
        r#"{"kind":"audio","from":4294967294,"to":4294967295,"fromPort":11,"fromChannel":0,"toPort":200,"toChannel":0,"channels":2}"#,
    );
    assert!(!reply.contains("error"), "explicit JSON route accepted: {reply}");
    s.commit()?;
    let input: Vec<Vec<f32>> = VALUES.iter().map(|&v| vec![v; 64]).collect();
    let ins: Vec<*const f32> = input.iter().map(|c| c.as_ptr()).collect();
    let mut out: [Vec<f32>; 5] = std::array::from_fn(|_| vec![-1.0; 64]);
    let outs: Vec<*mut f32> = out.iter_mut().map(|c| c.as_mut_ptr()).collect();
    assert!(audio.process_with(&ins, &outs, 64, &[], &[], &[]), "session external audio render");
    let want = [0.0, 0.0, 11.0, 13.0, 0.0];
    assert!(out.iter().zip(want).all(|(c, v)| c.iter().all(|&x| x == v)), "{:?}", out.iter().map(|c| c[0]).collect::<Vec<_>>());
    let snapshot = common::ask(&mut rpc, &mut s, "graph.get", "{}");
    assert!(snapshot.contains("fromPort"), "snapshot preserves ports and explicit routes");
    let invalid = common::ask(&mut rpc, &mut s, "graph.connect", r#"{"kind":"notes","from":"input","to":"output","fromPort":0}"#);
    assert!(invalid.contains("error"), "note routes reject audio fields");
    Ok(())
}

// An LV2 stereo effect on the main bus, and an LV2 effect and a CLAP one routed by explicit ports.
#[cfg(feature = "lv2")]
#[test]
fn lv2_plugins_route_on_the_main_bus_and_by_explicit_ports_beside_clap_ones() -> Res {
    let Some([audio, lv2]) = fixtures(["OSCAIRN_TEST_AUDIO", "OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let _home = Home::new("graph-audio-routing-lv2")?;
    place("", 0);
    let mut g = layout()?;
    let effect = g.graph.add(&lv2, "urn:oscairn:test:stereo")?;
    g.graph.connect_nodes(GRAPH_INPUT, effect).map_err(|r| r.0.to_owned())?;
    g.graph.connect_nodes(effect, GRAPH_OUTPUT).map_err(|r| r.0.to_owned())?;
    commit(&mut g, false)?;
    play(&mut g, [1.0, 2.0, 0.0, 0.0, 0.0]);
    let mut mixed = layout()?;
    let (lv, cl) = (mixed.graph.add(&lv2, "urn:oscairn:test:effect")?, mixed.graph.add(&audio, "org.oscairn.test.audio-ports")?);
    connect(&mut mixed, route((GRAPH_INPUT, SIDECHAIN, 0), (lv, 1, 0), 1, 1.0))?;
    connect(&mut mixed, route((lv, 2, 0), (cl, 20, 0), 1, 1.0))?;
    connect(&mut mixed, route((cl, 30, 0), (GRAPH_OUTPUT, CUE, 0), 2, 1.0))?;
    commit(&mut mixed, false)?;
    play(&mut mixed, [0.0, 0.0, 15.0, 30.0, 0.0]);
    Ok(())
}
