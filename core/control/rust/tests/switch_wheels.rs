// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pitch bend and the wheels across a Performance switch (#866): a new Performance takes them where they are, as a hardware
//! keyboard does, so a plugin kept through the switch and a fresh one agree, and nothing of the last Performance comes back later.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{ALLOCATIONS, COUNTING, fixtures, kill_workers, place, placements, GraphRig, Home, Res};
use oscairn_control::session::{EndpointKind, MidiEndpoint, PartInput, Session};
use oscairn_engine_core::graph::{Graph, MidiTap, Zone, GRAPH_INPUT};
use oscairn_engine_core::Event;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
type Message = [u8; 3];
const UP: Message = [0xE0, 0x7F, 0x7F];
fn midi(m: Message) -> Event {
    Event::midi(m[0], m[1], m[2], 0)
}
fn why(r: oscairn_engine_core::graph::Refused) -> String {
    r.0.to_owned()
}
/// A zone that takes all but the bend (note_zone.h's Receive None for its Function 0).
fn no_bend() -> Vec<Zone> {
    vec![Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0).hearing(!0, 0, 1)]
}

/// How far key 57 sounds from its 220 Hz, in semitones.
fn semitones(x: &[f32]) -> f64 {
    let crossings: Vec<f64> = (1..x.len()).filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0).map(|i| i as f64 - 1.0 + f64::from(x[i - 1]) / f64::from(x[i - 1] - x[i])).collect();
    assert!(crossings.len() > 20, "a note sounds");
    12.0 * (RATE * (crossings.len() - 1) as f64 / (crossings[crossings.len() - 1] - crossings[0]) / 220.0).log2()
}
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.05
}

/// The bend each of `nodes` plays key 57 with, struck now and held a third of a second.
fn bends(g: &mut GraphRig, nodes: &[u32]) -> Vec<f64> {
    let mut heard = vec![Vec::new(); nodes.len()];
    for b in 0..130 {
        let on = [Event::note(true, 57, 0.8, 0, 0, 0)];
        assert!(g.block(FRAMES, if b == 0 { &on } else { &[] }).0, "a block renders");
        for (x, &n) in heard.iter_mut().zip(nodes).filter(|_| b > 30) {
            x.extend_from_slice(g.audio.audio_output(n, 0, FRAMES as u32).expect("the node plays"));
        }
    }
    g.render(FRAMES, 400, &[Event::note(false, 57, 0.0, 0, 0, 0)]); // silent again
    heard.iter().map(|x| semitones(x)).collect()
}
/// A new Performance: the plugin at `kept` as Session::open keeps it, its notes going on under a new ID (`holds`) or not, through
/// `zones`, and a fresh one through the same.
fn switch(g: &mut GraphRig, synth: &str, kept: u32, holds: bool, zones: &[Zone]) -> Res<[u32; 2]> {
    let mut next: Graph = g.graph.prepare_replacement().map_err(why)?;
    let now = next.add_host(g.host(kept))?;
    let fresh = next.add(synth, "")?;
    for n in [now, fresh] {
        next.connect_notes(GRAPH_INPUT, n, zones).map_err(why)?;
        next.connect_audio(&oscairn_engine_core::graph::Connection { from: (n, 0, 0), to: (u32::MAX, 0, 0), channels: 2, gain: 0.5, live: [0; 4] }).map_err(why)?;
    }
    if holds {
        next.take_notes(&g.graph, kept, now);
    }
    g.graph.publish_replacement(&mut next, || {}).map_err(why)?;
    Ok([now, fresh])
}

#[test]
fn a_new_performance_takes_the_wheels_where_they_are() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("switch-wheels")?;
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut g = GraphRig::new(RATE, FRAMES as u32)?;
        g.graph.set_offline(true)?;
        g.transport.set_playing(false);
        let first = g.plug(&synth, "", &[])?;
        g.render(FRAMES, 4, &[midi(UP)]);
        let was = bends(&mut g, &[first]);
        assert!(near(was[0], 2.0), "{name}: bent up: {was:?}");
        let nodes = switch(&mut g, &synth, first, true, &[])?;
        let now = bends(&mut g, &nodes);
        assert!(near(now[0], 2.0) && near(now[1], 2.0), "{name}: held through the switch, on the kept and the fresh plugin: {now:?}");
        // Parts that take no bend: neither has it; and both do again in the Performance after, from where it still is. With the
        // connection that sent the bend going on, and with it gone.
        let mut kept = nodes[0];
        for holds in [true, false] {
            let nodes = switch(&mut g, &synth, kept, holds, &no_bend())?;
            let now = bends(&mut g, &nodes);
            assert!(near(now[0], 0.0) && near(now[1], 0.0), "{name}, {holds}: neither where the parts take no bend: {now:?}");
            let nodes = switch(&mut g, &synth, nodes[0], holds, &[])?;
            let now = bends(&mut g, &nodes);
            assert!(near(now[0], 2.0) && near(now[1], 2.0), "{name}, {holds}: and both in the Performance after: {now:?}");
            kept = nodes[0];
        }
    }
    place("", 0);
    Ok(())
}

/// A worker's restart plays its plugin what it was last sent: only what this Performance sent.
#[test]
#[cfg(unix)]
fn a_restart_brings_no_bend_of_the_last_performance_back() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("switch-wheels-restart")?;
    place(&worker, 0);
    let restart = |g: &mut GraphRig, nodes: &[u32]| {
        let before: u64 = nodes.iter().map(|&n| g.host(n).statistics().restarts).sum();
        kill_workers().expect("the workers killed");
        let back = (0..4000).any(|_| {
            std::thread::sleep(Duration::from_millis(2));
            let rendered = g.block(FRAMES, &[]).0;
            g.graph.service();
            rendered && nodes.iter().map(|&n| g.host(n).statistics().restarts).sum::<u64>() >= before + nodes.len() as u64
        });
        assert!(back, "the workers restart");
    };
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    g.transport.set_playing(false);
    let first = g.plug(&synth, "", &[])?;
    let paced = |g: &mut GraphRig, nodes: &[u32]| {
        g.graph.set_offline(true).unwrap(); // every block waits for its worker
        bends(g, nodes)
    };
    g.render(FRAMES, 4, &[midi(UP)]);
    restart(&mut g, &[first]);
    let now = paced(&mut g, &[first]);
    assert!(near(now[0], 2.0), "a restart keeps the bend this Performance was sent: {now:?}");
    let nodes = switch(&mut g, &synth, first, true, &no_bend())?;
    g.render(FRAMES, 4, &[]);
    restart(&mut g, &nodes);
    let now = paced(&mut g, &nodes);
    assert!(near(now[0], 0.0) && near(now[1], 0.0), "and not the last one's: {now:?}");
    // Kept warm and taken over again, a plugin is reset first (Session::take_over): the restart after must not undo that.
    let nodes = switch(&mut g, &synth, nodes[0], true, &[])?;
    g.render(FRAMES, 4, &[]);
    let host = g.host(nodes[0]);
    g.graph.remove(nodes[0]);
    g.graph.commit(true).map_err(why)?;
    g.render(FRAMES, 4, &[]);
    assert!(host.reset());
    let again = g.graph.add_host(host)?;
    g.feed(again, no_bend().pop())?;
    g.wire(again, u32::MAX)?;
    g.commit()?;
    g.render(FRAMES, 4, &[]);
    restart(&mut g, &[again]);
    let now = paced(&mut g, &[again]);
    assert!(near(now[0], 0.0), "a plugin reset comes back with its wheel at rest: {now:?}");
    place("", 0);
    Ok(())
}

/// A plugin removed while bent and brought back (an undo), to a part that takes no bend now.
#[test]
fn a_plugin_brought_back_is_not_left_bent() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("switch-wheels-undo")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    g.transport.set_playing(false);
    let node = g.plug(&synth, "", &[])?;
    g.render(FRAMES, 4, &[midi(UP)]);
    let kept = g.graph.node(node).cloned().ok_or("no node")?;
    g.graph.remove(node);
    g.graph.commit(true).map_err(why)?;
    g.render(FRAMES, 4, &[]);
    g.graph.restore(node, kept).map_err(why)?;
    g.feed(node, no_bend().pop())?;
    g.wire(node, u32::MAX)?;
    g.commit()?;
    let now = bends(&mut g, &[node]);
    assert!(near(now[0], 0.0), "{now:?}");
    Ok(())
}

/// A hardware output is a part's instrument too: told where the controls are when it comes, put at rest when it goes.
#[test]
fn a_hardware_output_starts_where_the_wheels_are_and_is_left_at_rest() -> Res {
    let _home = Home::new("switch-wheels-tap")?;
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    let bytes = |g: &mut GraphRig, events: &[Event]| -> Vec<[u8; 3]> {
        g.block_midi(FRAMES, events);
        g.audio.midi_out().iter().map(|m| m.bytes).collect()
    };
    let tap = |key, zones| MidiTap { key, from: GRAPH_INPUT, zones, ports: 1, channel: 3, destination: 0 };
    g.graph.commit(true).map_err(why)?;
    bytes(&mut g, &[midi(UP), midi([0xB0, 1, 90]), midi([0xB0, 11, 100]), midi([0xB0, 11, 80])]);
    g.graph.set_midi_taps(&[tap(1, no_bend())]).map_err(why)?;
    g.graph.commit(true).map_err(why)?;
    assert_eq!(bytes(&mut g, &[]), [[0xB2, 1, 90], [0xB2, 11, 80]], "where they are, on its channel, once each, but for the bend it does not take");
    assert_eq!(bytes(&mut g, &[]), [[0u8; 3]; 0], "once");
    g.graph.set_midi_taps(&[]).map_err(why)?;
    g.graph.commit(true).map_err(why)?;
    assert_eq!(bytes(&mut g, &[]), [[0xB2, 1, 0], [0xB2, 11, 127]], "at rest");
    Ok(())
}

/// The block that takes a new Performance, on the audio thread: nothing allocated, whatever is put back and handed on.
#[test]
fn the_block_that_takes_a_new_performance_allocates_nothing() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("switch-wheels-allocations")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    let first = g.plug(&synth, "", &[])?;
    let moved: Vec<Event> = (0..16).flat_map(|c| [[0xE0 | c, 0, 9], [0xB0 | c, 1, 9], [0xB0 | c, 2, 9], [0xB0 | c, 4, 9], [0xB0 | c, 11, 9], [0xB0 | c, 65, 9]].map(midi)).collect();
    g.render(FRAMES, 2, &moved);
    let mut kept = first;
    for (holds, zones) in [(true, no_bend()), (false, vec![]), (false, no_bend())] {
        kept = switch(&mut g, &synth, kept, holds, &zones)?[0];
        g.audio.sources_gone(1 << 3);
        let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
        let before = ALLOCATIONS.load(SeqCst);
        COUNTING.with(|c| c.set(true));
        g.audio.begin_block();
        let ok = g.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, None, &moved, None);
        COUNTING.with(|c| c.set(false));
        assert!(ok);
        assert_eq!(ALLOCATIONS.load(SeqCst), before);
    }
    Ok(())
}

/// The same through the Session, from the saved Performance on; and a controller unplugged while its wheel is up.
#[test]
fn a_load_keeps_the_wheels_and_an_input_unplugged_lets_them_go() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("switch-wheels-session")?;
    place("", 0);
    let saved = home.0.join("a").to_string_lossy().into_owned();
    let mut session = Session::new(RATE, FRAMES as u32)?;
    let mut audio = session.take_audio().ok_or("no audio half")?;
    let node = session.add("synth", &synth, "")?;
    let part = session.add_part("Keys", PartInput::default(), None)?;
    session.insert_into_part(part, 0, node, Default::default())?;
    session.commit()?;
    session.save_performance(&saved)?;
    let input = |source| MidiEndpoint { kind: EndpointKind::Usb, source, name: format!("Keys {source}"), port: 0 };
    let mut play = |session: &mut Session, blocks: usize, events: &[Event], sources: &[u8]| -> Vec<f32> {
        let mut heard = Vec::new();
        for b in 0..blocks {
            session.service().expect("serviced");
            let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
            let (events, sources) = if b == 0 { (events, sources) } else { (&[][..], &[][..]) };
            assert!(audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, events, &[], sources));
            heard.extend(l);
        }
        heard
    };
    let mut bend = |session: &mut Session, before: &[(Message, u8)]| {
        let (events, sources): (Vec<_>, Vec<_>) = before.iter().map(|(m, s)| (midi(*m), *s)).unzip();
        play(session, 400, &events, &sources); // what rang out of the last Performance is gone
        let heard = play(session, 130, &[Event::note(true, 57, 0.8, 0, 0, 0)], &[3]);
        play(session, 400, &[Event::note(false, 57, 0.0, 0, 0, 0)], &[3]);
        semitones(&heard[30 * FRAMES..])
    };
    session.set_midi_inputs(vec![input(3), input(4)]);
    session.load_performance(&saved, false)?;
    let now = bend(&mut session, &[(UP, 3)]);
    assert!(near(now, 2.0), "bent up: {now}");
    session.load_performance(&saved, false)?;
    assert_eq!(session.engine_timing(false).open.kept, 1);
    let now = bend(&mut session, &[]);
    assert!(near(now, 2.0), "a plugin kept: {now}");
    session.load_performance(&saved, true)?;
    assert_eq!(session.engine_timing(false).open.loaded, 1);
    let now = bend(&mut session, &[]);
    assert!(near(now, 2.0), "a fresh one: {now}");
    // The other input's wheel moved last, so it is the one in force; that input goes, and the first one's is again.
    let now = bend(&mut session, &[([0xE0, 0, 0], 4)]);
    assert!(near(now, -2.0), "bent down by the other: {now}");
    session.set_midi_inputs(vec![input(3)]);
    let now = bend(&mut session, &[]);
    assert!(near(now, 2.0), "the other unplugged: {now}");
    session.set_midi_inputs(vec![]);
    let now = bend(&mut session, &[]);
    assert!(near(now, 0.0), "both unplugged: {now}");
    session.load_performance(&saved, true)?;
    let now = bend(&mut session, &[]);
    assert!(near(now, 0.0), "and nothing of them in the next: {now}");
    // A panic resets every plugin; a fresh one agrees with those.
    bend(&mut session, &[(UP, 3)]);
    session.all_notes_off();
    let kept = bend(&mut session, &[]);
    session.load_performance(&saved, true)?;
    let fresh = bend(&mut session, &[]);
    assert!(near(kept, 0.0) && near(fresh, 0.0), "after a panic: {kept} {fresh}");
    Ok(())
}
