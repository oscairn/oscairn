// SPDX-License-Identifier: AGPL-3.0-or-later
//! A native effect's contexts and a synth's sound buses, as core/engine/tests/effect_contexts.cpp drove them with the Delay and the Basic
//! Synth: a shared context renders as a separate instance does, its tail, state, capacity and life beside its parent, the same in the
//! Graph in series and in parallel, two sounds on two buses, one multitimbral synth with shared delays against two independent chains,
//! and a shared send that mixes its inputs.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use clap_sys::events::{clap_event_header, clap_event_midi, clap_event_note, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON};
use common::{fixtures, param_event, place, ClapEvent, Direct, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Connection, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::Event;

const RATE: f64 = 48000.0;
const FRAMES: usize = 127;

fn clap_note(on: bool, key: i16, velocity: f64, time: u32, id: i32) -> ClapEvent {
    let header = clap_event_header { size: size_of::<clap_event_note>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: if on { CLAP_EVENT_NOTE_ON } else { CLAP_EVENT_NOTE_OFF }, flags: 0 };
    ClapEvent::from(&clap_event_note { header, note_id: id, port_index: 0, channel: 0, key, velocity })
}
fn clap_cc(controller: u8, value: u8) -> ClapEvent {
    let header = clap_event_header { size: size_of::<clap_event_midi>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_MIDI, flags: 0 };
    ClapEvent::from(&clap_event_midi { header, port_index: 0, data: [0xb0, controller, value] })
}
fn render(p: &Direct, frames: usize, input: Option<&[f32]>, events: &[ClapEvent], channels: usize) -> Res<Vec<Vec<f32>>> {
    let inputs: Vec<Vec<f32>> = input.map(|i| vec![i[..frames].to_vec(), i[..frames].to_vec()]).unwrap_or_default();
    let mut out = vec![vec![0.0; frames]; channels];
    p.process_audio(frames as u32, &inputs, &mut out, events, None)?;
    Ok(out)
}
fn energy(v: &[f32]) -> f64 {
    v.iter().map(|x| f64::from(x.abs())).sum()
}

#[test]
fn a_shared_context_renders_as_a_separate_instance_and_lives_beside_its_parent() -> Res {
    let Some([delay]) = fixtures(["OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("graph-effect-contexts-direct")?;
    place("", 0);
    let root = Direct::load(&delay, "", RATE, FRAMES as u32)?;
    let child = Direct(root.0.effect_context().map_err(|f| f.message)?);
    let reference = Direct::load(&delay, "", RATE, FRAMES as u32)?;
    let initial = root.0.effect_resources().ok_or("no resources")?;
    assert!(initial.prepared == 2 && !initial.tail_active, "two contexts share one engine");
    assert!(initial.context_bytes >= 768_008, "per-context history accounted");
    for p in [&child, &reference] {
        assert!(p.0.set_parameter(1, 0.125) && p.0.set_parameter(2, 0.7) && p.0.set_parameter(3, 0.8), "parameters");
    }
    let mut input = vec![0.0f32; FRAMES];
    for block in 0..1400 {
        let n = if block % 2 == 1 { 37 } else { 127 };
        input.fill(0.0);
        if block < 4 {
            input[0] = 0.6;
        }
        let events = if block == 127 { vec![param_event(2, 0.25, 13)] } else { vec![] };
        let (a, b) = (render(&child, n, Some(&input), &events, 2)?, render(&reference, n, Some(&input), &events, 2)?);
        let quiet = render(&root, n, None, &[], 2)?;
        assert!(a == b, "shared context equals separate instance, uneven blocks and sample automation (block {block})");
        assert!(quiet.iter().all(|c| c.iter().all(|&v| v == 0.0)), "history isolation");
    }
    assert_eq!(root.0.parameter_value(2), 0.45, "parameter isolation");
    assert!(child.0.effect_resources().is_some_and(|r| r.tail_active), "outgoing tail retained");
    // A tail can retire authoritatively after sufficient silence, without a control reset.
    assert!(child.0.set_parameter(2, 0.0), "stop feedback");
    for _ in 0..1800 {
        if !child.0.effect_resources().is_some_and(|r| r.tail_active) {
            break;
        }
        render(&child, FRAMES, None, &[], 2)?;
    }
    assert!(child.0.effect_resources().is_some_and(|r| !r.tail_active), "tail completion");
    // The patch state round-trips; malformed states are refused with no partial change.
    let dir = std::env::temp_dir().join(format!("oscairn-effects-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    child.0.save_state(&dir.to_string_lossy()).map_err(|f| f.message)?;
    let restored = Direct::load(&delay, "", RATE, FRAMES as u32)?;
    restored.0.load_state(&dir.to_string_lossy()).map_err(|f| f.message)?;
    assert_eq!((restored.0.parameter_value(1), restored.0.parameter_value(2), restored.0.parameter_value(3)), (0.125, 0.0, 0.8), "context patch state round trip");
    for bad in ["oscairn-delay-1 nan .2 .3\n", "oscairn-delay-1 1 2 .3\n", "oscairn-delay-1 1 .2 .3 junk", "oscairn-delay-2 1 .2 .3\n"] {
        std::fs::write(dir.join("state.clap"), bad).map_err(|e| e.to_string())?;
        assert!(restored.0.load_state(&dir.to_string_lossy()).is_err(), "{bad:?} rejected");
        assert!(restored.0.parameter_value(1) == 0.125 && restored.0.parameter_value(2) == 0.0, "malformed state rejected without partial parameter mutation");
    }
    std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    // Capacity is bounded; the child outlives the interface that made it.
    let mut extra = Vec::new();
    while root.0.effect_resources().ok_or("no resources")?.prepared < initial.capacity {
        extra.push(root.0.effect_context().map_err(|f| f.message)?);
    }
    assert!(root.0.effect_context().is_err(), "bounded capacity");
    render(&child, FRAMES, None, &[], 2)?;
    drop(extra);
    drop(root);
    assert_eq!(child.0.effect_resources().ok_or("no resources")?.prepared, 1, "child outlives originating interface");
    render(&child, FRAMES, Some(&input), &[], 2)?;
    // Siblings are prepared and retired while the existing context renders.
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                render(&child, FRAMES, None, &[], 2).unwrap();
            }
        });
        for _ in 0..40 {
            let sibling = child.0.effect_context().map_err(|f| f.message).unwrap();
            assert_eq!(sibling.effect_resources().unwrap().prepared, 2, "concurrent preparation");
        }
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        audio.join().unwrap();
    });
    Ok(())
}

// A shared context in series and in parallel equals separate instances over 600 blocks; removing the parent keeps the child's plan.
#[test]
fn a_shared_context_in_the_graph_equals_separate_instances_in_series_and_in_parallel() -> Res {
    let Some([delay]) = fixtures(["OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("graph-effect-contexts-graph")?;
    place("", 0);
    for serial in [false, true] {
        let (mut shared, mut separate) = (GraphRig::with_input(RATE, FRAMES as u32, 2)?, GraphRig::with_input(RATE, FRAMES as u32, 2)?);
        let (x, rx, ry) = (shared.graph.add(&delay, "")?, separate.graph.add(&delay, "")?, separate.graph.add(&delay, "")?);
        let y = shared.graph.add_effect_context(x)?;
        for (g, first, second) in [(&mut shared, x, y), (&mut separate, rx, ry)] {
            g.host(first).set_parameter(1, 0.125);
            g.host(second).set_parameter(1, 0.25);
            g.host(second).set_parameter(3, 0.9);
            let to = |from: u32, to: u32| Connection { from: (from, 0, 0), to: (to, 0, 0), channels: 2, gain: 1.0, live: [0; 4] };
            g.graph.connect_audio(&to(GRAPH_INPUT, first)).map_err(|r| r.0.to_owned())?;
            g.graph.connect_audio(&to(if serial { first } else { GRAPH_INPUT }, second)).map_err(|r| r.0.to_owned())?;
            if !serial {
                g.graph.connect_audio(&to(first, GRAPH_OUTPUT)).map_err(|r| r.0.to_owned())?;
            }
            g.graph.connect_audio(&to(second, GRAPH_OUTPUT)).map_err(|r| r.0.to_owned())?;
            g.graph.commit(false).map_err(|r| r.0.to_owned())?;
        }
        for k in 0..600 {
            let mut input = vec![0.0f32; FRAMES];
            if k < 3 {
                input[k] = 0.5;
            }
            let inputs = [input.clone(), input];
            let (a, b) = (shared.block_in(&inputs), separate.block_in(&inputs));
            assert!(a.0 && b.0, "serial/parallel graph");
            assert!(a.1 == b.1 && a.2 == b.2, "graph contexts equal separate references (serial: {serial}, block {k})");
        }
        shared.graph.remove(x);
        shared.graph.commit(false).map_err(|r| r.0.to_owned())?;
        assert!(shared.block_in(&[vec![0.0; FRAMES], vec![0.0; FRAMES]]).0, "remove parent while child survives audio plan");
        shared.graph.collect();
        assert_eq!(shared.host(y).effect_resources().ok_or("no resources")?.prepared, 1, "retired plans release originating context");
    }
    Ok(())
}

// Two sound patches use separate buses; a later selection or parameter edit cannot move held voices.
#[test]
fn two_sounds_play_on_two_buses_and_a_later_edit_cannot_move_held_voices() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-effect-contexts-buses")?;
    place("", 0);
    let p = Direct::load(&synth, "", RATE, FRAMES as u32)?;
    p.0.set_active_outputs(0b111); // main and both buses taken: the Basic Synth plays a bus never activated into main
    let sound = |name: &str, values: &[(u32, f64)]| {
        let values: Vec<_> = values.iter().map(|&(id, value)| oscairn_clap_sys::oscairn_sound_parameter_t { id, value }).collect();
        p.0.prepare_sound(name, &values, "", "", "", "", "").map_err(|f| f.message)
    };
    let (first, second) = (sound("saws", &[(4, 1.0), (8, 1.0)])?, sound("square", &[(4, 2.0), (6, 18.0), (7, 70.0), (8, 2.0)])?);
    assert!(p.0.select_sound(first, -1).map_err(|f| f.message)?, "select first bus");
    render(&p, FRAMES, None, &[clap_note(true, 60, 0.8, 0, 1)], 18)?;
    assert!(p.0.select_sound(second, -1).map_err(|f| f.message)?, "select second bus");
    let a = render(&p, FRAMES, None, &[clap_note(true, 67, 0.8, 0, 2)], 18)?;
    assert!(a[0].iter().all(|&x| x == 0.0), "separate sounds absent from main");
    assert!(energy(&a[2]) > 0.0 && energy(&a[4]) > 0.0, "old/new sounds overlap on distinct buses");
    assert!(p.0.set_parameter(8, 3.0), "change next-note output");
    let a = render(&p, FRAMES, None, &[], 18)?;
    assert!(energy(&a[2]) > 0.0 && energy(&a[4]) > 0.0 && energy(&a[6]) == 0.0, "held voices retain bus ownership");
    render(&p, FRAMES, None, &[clap_cc(64, 127), clap_note(false, 60, 0.0, 0, 1), clap_note(false, 67, 0.0, 0, 2)], 18)?;
    let mut a = render(&p, FRAMES, None, &[], 18)?;
    for _ in 0..100 {
        a = render(&p, FRAMES, None, &[], 18)?;
    }
    assert!(energy(&a[2]) > 0.0 && energy(&a[4]) > 0.0, "sustain keeps both bus owners");
    render(&p, FRAMES, None, &[clap_cc(64, 0)], 18)?;
    for _ in 0..1500 {
        a = render(&p, FRAMES, None, &[], 18)?;
    }
    assert!(energy(&a[2]) == 0.0 && energy(&a[4]) == 0.0, "release drains both buses");
    Ok(())
}

// Full transition: one multitimbral synth and shared delays equal two independent chains.
#[test]
fn one_multitimbral_synth_and_shared_delays_equal_two_independent_chains() -> Res {
    let Some([delay, synth]) = fixtures(["OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-effect-contexts-chains")?;
    place("", 0);
    let (mut combined, mut left, mut right) = (GraphRig::new(RATE, FRAMES as u32)?, GraphRig::new(RATE, FRAMES as u32)?, GraphRig::new(RATE, FRAMES as u32)?);
    let (instrument, fx) = (combined.graph.add(&synth, "")?, combined.graph.add(&delay, "")?);
    let engine = oscairn_engine_core::context::Engine::new(combined.host(instrument), 8);
    combined.graph.share(
        instrument,
        std::sync::Arc::new(oscairn_engine_core::graph::Host::Context(
            oscairn_engine_core::context::SoundContext::new(engine.clone(), 0, 0, None, false)?,
        )),
    )?;
    let instrument2 = combined.graph.add_host(std::sync::Arc::new(oscairn_engine_core::graph::Host::Context(
        oscairn_engine_core::context::SoundContext::new(engine, 1, 1, None, true)?,
    )))?;
    let fx2 = combined.graph.add_effect_context(fx)?;
    let (li, lf, ri, rf) = (left.graph.add(&synth, "")?, left.graph.add(&delay, "")?, right.graph.add(&synth, "")?, right.graph.add(&delay, "")?);
    let values = |v: &[(u32, f64)]| v.iter().map(|&(id, value)| oscairn_clap_sys::oscairn_sound_parameter_t { id, value }).collect::<Vec<_>>();
    let warm = combined.host(instrument).prepare_sound("Warm", &values(&[(4, 1.0)]), "", "", "", "", "").map_err(|f| f.message)?;
    let bright = combined.host(instrument2).prepare_sound("Bright", &values(&[(4, 2.0), (6, 18.0), (7, 70.0)]), "", "", "", "", "").map_err(|f| f.message)?;
    combined.host(instrument).select_sound(warm, -1).map_err(|f| f.message)?;
    combined.host(instrument2).select_sound(bright, -1).map_err(|f| f.message)?;
    let lp = left.host(li).prepare_sound("Warm", &values(&[(4, 1.0)]), "", "", "", "", "").map_err(|f| f.message)?;
    let rp = right.host(ri).prepare_sound("Bright", &values(&[(4, 2.0), (6, 18.0), (7, 70.0)]), "", "", "", "", "").map_err(|f| f.message)?;
    left.host(li).select_sound(lp, -1).map_err(|f| f.message)?;
    right.host(ri).select_sound(rp, -1).map_err(|f| f.message)?;
    let wire = |from: (u32, u32), to: u32, channels: u32| Connection { from: (from.0, from.1, 0), to: (to, 0, 0), channels, gain: 1.0, live: [0; 4] };
    combined.graph.connect_notes(GRAPH_INPUT, instrument, &[oscairn_engine_core::graph::Zone::new([0, 127], [0.0, 1.0], 1 << 0, 0, 1.0, 0.0)]).map_err(|r| r.0.to_owned())?;
    combined.graph.connect_notes(GRAPH_INPUT, instrument2, &[oscairn_engine_core::graph::Zone::new([0, 127], [0.0, 1.0], 1 << 1, 0, 1.0, 0.0)]).map_err(|r| r.0.to_owned())?;
    for c in [wire((instrument, 0), fx, 2), wire((instrument2, 0), fx2, 2), wire((fx, 0), GRAPH_OUTPUT, 2), wire((fx2, 0), GRAPH_OUTPUT, 2)] {
        combined.graph.connect_audio(&c).map_err(|r| r.0.to_owned())?;
    }
    combined.host(fx).set_parameter(1, 0.125);
    combined.host(fx2).set_parameter(1, 0.5);
    combined.graph.commit(false).map_err(|r| r.0.to_owned())?;
    for (g, i, f, time) in [(&mut left, li, lf, 0.125), (&mut right, ri, rf, 0.5)] {
        g.graph.connect_notes(GRAPH_INPUT, i, &[]).map_err(|r| r.0.to_owned())?;
        for c in [wire((i, 0), f, 2), wire((f, 0), GRAPH_OUTPUT, 2)] {
            g.graph.connect_audio(&c).map_err(|r| r.0.to_owned())?;
        }
        g.host(f).set_parameter(1, time);
        g.graph.commit(false).map_err(|r| r.0.to_owned())?;
    }
    let mut tail = 0.0;
    for k in 0..1600 {
        let n = if k % 2 == 1 { 37 } else { 127 };
        let (mut event, for_left) = (None, k == 0 || k == 180);
        match k {
            0 => event = Some(Event::note(true, 60, 0.8, 3, 0, 0)),
            80 => event = Some(Event::note(true, 67, 0.8, 5, 1, 0)),
            180 => event = Some(Event::note(false, 60, 0.0, 7, 0, 0)),
            240 => event = Some(Event::note(false, 67, 0.0, 11, 1, 0)),
            _ => {}
        }
        let list = |yes: bool| event.filter(|_| yes).into_iter().collect::<Vec<_>>();
        let (a, b, c) = (combined.block(n, &list(true)), left.block(n, &list(for_left)), right.block(n, &list(!for_left)));
        assert!(a.0 && b.0 && c.0, "sound-chain transition render");
        for (whole, (l, r)) in [(&a.1, (&b.1, &c.1)), (&a.2, (&b.2, &c.2))] {
            for j in 0..n {
                assert!((whole[j] - (l[j] + r[j])).abs() < 1e-7, "held voices and tails equal independent reference chains (block {k}, sample {j})");
                if k > 1000 {
                    tail += f64::from(whole[j].abs());
                }
            }
        }
    }
    assert!(tail > 0.0, "tails overlap after voices finish");
    Ok(())
}

// A shared send deliberately mixes inputs before processing, unlike separate contexts.
#[test]
fn a_shared_send_equals_one_summed_input() -> Res {
    let Some([delay]) = fixtures(["OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("graph-effect-contexts-send")?;
    place("", 0);
    use oscairn_engine_core::graph::Port;
    let (graph, audio) = oscairn_engine_core::graph::Graph::with_layout(RATE, FRAMES as u32, vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }], vec![Port { id: 0, channels: 2 }])
        .map_err(|r| r.0.to_owned())?;
    let mut g = GraphRig { audio, graph, transport: oscairn_engine_core::transport::Transport::new(RATE, 120.0), sends: None };
    let node = g.graph.add(&delay, "")?;
    for port in [0, 1] {
        g.graph.connect_audio(&Connection { from: (GRAPH_INPUT, port, 0), to: (node, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())?;
    }
    g.graph.connect_nodes(node, GRAPH_OUTPUT).map_err(|r| r.0.to_owned())?;
    g.graph.commit(false).map_err(|r| r.0.to_owned())?;
    let summed = Direct::load(&delay, "", RATE, FRAMES as u32)?;
    for k in 0..400 {
        let mut input = vec![0.0f32; FRAMES];
        if k == 0 {
            input[0] = 0.5;
        }
        let ins: Vec<*const f32> = (0..4).map(|_| input.as_ptr()).collect();
        let mut out = [vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]];
        let outs: Vec<*mut f32> = out.iter_mut().map(|c| c.as_mut_ptr()).collect();
        g.audio.begin_block();
        assert!(g.audio.process_with_listener(&ins, &outs, FRAMES as u32, None, &[], None, None, None), "shared send render");
        let twice: Vec<f32> = input.iter().map(|v| 2.0 * v).collect();
        let want = render(&summed, FRAMES, Some(&twice), &[], 2)?;
        assert!(out[0] == want[0] && out[1] == want[1], "shared send equals one summed input (block {k})");
    }
    Ok(())
}
