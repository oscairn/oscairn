// SPDX-License-Identifier: AGPL-3.0-or-later
//! shared_engine.cpp on the Rust engine's Graph (RFC 0021 slice 3): two parts on one Basic Synth instance, each a node playing its own
//! sound on its own MIDI channel and output bus (SoundContext), render what two instances of their own render: notes, a pitch bend
//! sent on the keyboard's channel to both, and a parameter edit on one part's node, which changes only that part's sound. Each node
//! meters its own bus. With a shared budget, the instance is told each part's reserve and priority under the sound its channel selects,
//! an entry per part (read from the worker's request, so in workers and plugin hosts; the engine's own plugin keeps no such record).
//! Its own test binary: the environment and the placement policy are the process's.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_clap_sys::oscairn_sound_parameter_t as SoundValue;
use oscairn_engine_core::context::{Engine, SoundContext};
use oscairn_engine_core::graph::{Listener, Zone, GRAPH_OUTPUT};
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::Event;
use std::sync::Arc;

const FRAMES: usize = 64;

fn keys(low: u8, high: u8, reserve: u16, priority: u8, part: u32) -> Zone {
    let mut z = Zone::new([low, high], [0.0, 1.0], 0xFFFF, 0, 1.0, 0.0);
    z.reserve = reserve;
    z.priority = priority;
    z.part = part;
    z
}
fn first() -> [SoundValue; 3] {
    [SoundValue { id: 1, value: 0.4 }, SoundValue { id: 4, value: 1.0 }, SoundValue { id: 5, value: 9.0 }]
}
fn second() -> [SoundValue; 3] {
    [SoundValue { id: 1, value: 0.8 }, SoundValue { id: 4, value: 2.0 }, SoundValue { id: 5, value: 3.0 }]
}
/// The timeline: notes in each part's keys, a pitch bend on channel 1 (the keyboard's), an edit.
fn events(block: u32) -> Vec<Event> {
    match block {
        2 => vec![Event::note(true, 40, 0.8, 0, 0, 0), Event::note(true, 90, 0.6, 5, 0, 0)],
        20 => vec![Event::midi(0xe0, 0, 96, 3)], // a bend up, on channel 1
        60 => vec![Event::note(false, 40, 0.0, 7, 0, 0), Event::note(true, 43, 1.0, 9, 0, 0)],
        90 => vec![Event::note(false, 43, 0.0, 0, 0, 0), Event::note(false, 90, 0.0, 1, 0, 0)],
        _ => Vec::new(),
    }
}
/// The note-ons each node hears, as recording's MIDI taps do.
#[derive(Default)]
struct Heard([i32; 8]);
impl Listener for Heard {
    fn events(&mut self, node: u32, events: &[Event], emitted: bool) {
        for e in events {
            let (space, kind) = (u16::from_le_bytes([e.0[8], e.0[9]]), u16::from_le_bytes([e.0[10], e.0[11]]));
            if !emitted && space == 0 && kind == 0 && (node as usize) < self.0.len() {
                self.0[node as usize] += 1; // CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_ON
            }
        }
    }
}
/// One block with no allocation or free on this thread, into `out`, as a device's callback runs it.
fn render(g: &mut GraphRig, events: &[Event], heard: Option<&mut Heard>, out: &mut Vec<f32>) {
    let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
    let outs = [l.as_mut_ptr(), r.as_mut_ptr()];
    let listener = heard.map(|h| h as &mut dyn Listener);
    g.audio.begin_block();
    let ok = forbid_allocation(|| g.audio.process_with_listener(&[], &outs, FRAMES as u32, None, events, None, None, listener));
    assert!(ok, "rendered");
    out.extend_from_slice(&l);
    out.extend_from_slice(&r);
}

fn separate(synth: &str) -> Res<Vec<f32>> {
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let (a, b) = (g.graph.add(synth, "")?, g.graph.add(synth, "")?);
    g.feed(a, Some(keys(0, 63, 0, 0, 0)))?;
    g.feed(b, Some(keys(64, 127, 0, 0, 0)))?;
    g.wire(a, GRAPH_OUTPUT)?;
    g.wire(b, GRAPH_OUTPUT)?;
    g.commit()?;
    let host = |n: u32| g.graph.node(n).unwrap().host.clone();
    let (ha, hb) = (host(a), host(b));
    let sound = |h: &Host, name: &str, v: &[SoundValue]| h.prepare_sound(name, v, "", "", "", "", "").map_err(|f| f.message);
    let (sa, sb) = (sound(&ha, "A", &first())?, sound(&hb, "B", &second())?);
    assert!(ha.select_sound(sa, -1).map_err(|f| f.message)? && hb.select_sound(sb, -1).map_err(|f| f.message)?, "each instance its sound");
    let mut out = Vec::new();
    for i in 0..400 {
        if i == 40 {
            assert!(hb.set_parameter(1, 0.2), "the second instance's brightness");
        }
        render(&mut g, &events(i), None, &mut out);
    }
    Ok(out)
}

fn shared(synth: &str, in_worker: bool) -> Res<Vec<f32>> {
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let plugin = Arc::new(Host::wrap(Plugin::load(synth, "", 48000.0, FRAMES as u32, false, 0, None).map_err(|f| f.message)?, 48000.0, FRAMES as u32));
    let bus = SoundContext::bus_parameter(&plugin).ok_or("the Basic Synth cannot share")?;
    assert_eq!(bus, 8, "the Basic Synth can share: its Output bus is parameter 8");
    let engine = Engine::new(plugin.clone(), bus);
    plugin.set_active_outputs(0b111); // main and the two buses, as a Session tells a shared instance
    assert_eq!(engine.room(), 7, "seven more sounds beside its Default");
    let sound = |name: &str, v: &[SoundValue]| plugin.prepare_sound(name, v, "", "", "", "", "").map_err(|f| f.message);
    let (sa, sb) = (sound("A", &first())?, sound("B", &second())?);
    let (ca, cb) = (SoundContext::new(engine.clone(), 0, 1, Some(sa), false)?, SoundContext::new(engine.clone(), 1, 2, Some(sb), false)?);
    assert_eq!(engine.room(), 5, "two channels, two buses and two sounds taken");
    assert!(SoundContext::new(engine.clone(), 1, 3, Some(sb), false).is_err(), "a channel taken is refused");
    let (a, b) = (g.graph.add_host(Arc::new(Host::Context(ca.clone())))?, g.graph.add_host(Arc::new(Host::Context(cb.clone())))?);
    assert_eq!(g.graph.effect_source(b, &[]), a, "the two nodes are one engine, as effect contexts are");
    let port = |n: u32| g.graph.node(n).unwrap().host.ports(false, |ps| (ps.len(), ps[0].id));
    assert!(port(a) == (1, 0) && port(b) == (1, 0) && ca.bus == 1 && cb.bus == 2, "each node's one output is its bus, under the main port's ID");
    g.feed(a, Some(keys(0, 63, 2, 3, 1)))?;
    g.feed(b, Some(keys(64, 127, 1, 7, 2)))?;
    g.wire(a, GRAPH_OUTPUT)?;
    g.wire(b, GRAPH_OUTPUT)?;
    g.commit()?;
    g.graph.set_voice_budget(1e6); // so the plugin is told its voices
    let (ha, hb) = (g.graph.node(a).unwrap().host.clone(), g.graph.node(b).unwrap().host.clone());
    let mut heard = Heard::default();
    let (mut peak_a, mut peak_b) = (0f32, 0f32);
    let shown_a = ha.parameter_value(1);
    let mut out = Vec::new();
    for i in 0..400 {
        if i == 40 {
            assert!(hb.set_parameter(1, 0.2), "the second part's brightness");
        }
        render(&mut g, &events(i), Some(&mut heard), &mut out);
        if i == 30 {
            (peak_a, peak_b) = (g.graph.take_peaks(a)[0], g.graph.take_peaks(b)[0]);
        }
        if i == 100 {
            g.graph.take_peaks(a);
        }
    }
    assert!(peak_a > 0.0 && peak_b > 0.0, "each node meters its own bus");
    assert!(heard.0[a as usize] == 2 && heard.0[b as usize] == 1, "each node hears its own notes: {} and {}", heard.0[a as usize], heard.0[b as usize]);
    assert!(hb.parameter_value(1) == 0.2 && ha.parameter_value(1) == shown_a, "each node shows its own sound's values");
    assert!(!hb.set_parameter(8, 4.0) && hb.set_parameter(8, 2.0), "a node's bus is its place in the engine");
    // Per-part voice budget entries: each part's reserve and priority under its own sound.
    let given = plugin.workers().first().map(|w| w.voice_limits_given());
    if let Some((_, last)) = &given {
        assert!(last.len() == 2, "an entry per part: {}", last.len());
        assert!(last[0].0 == sa && last[0].2 == 2 && last[0].3 == 3, "the first part's sound, reserve and priority: {:?}", last[0]);
        assert!(last[1].0 == sb && last[1].2 == 1 && last[1].3 == 7, "the second's: {:?}", last[1]);
    } else {
        assert!(!in_worker, "a worker holds the instance");
    }
    // A sound selected on a node is its channel's, and goes on its bus.
    let next = ha.prepare_sound("A2", &[SoundValue { id: 1, value: 0.5 }], "", "", "", "", "").map_err(|f| f.message)?;
    assert!(ha.select_sound(next, -1).map_err(|f| f.message)?, "a sound selected on the first node");
    for _ in 0..2 {
        render(&mut g, &[], None, &mut Vec::new());
    }
    let only_first = plugin.sound_contexts().iter().any(|c| c.id == next && c.selected_channels == 1);
    assert!(only_first, "selected on its channel only");
    for _ in 0..2 {
        render(&mut g, &[], None, &mut Vec::new());
    }
    if let Some(w) = plugin.workers().first() {
        let (_, last) = w.voice_limits_given();
        assert!(last.len() == 2 && last[0].0 == next, "the budget names the sound its channel now selects");
    }
    Ok(out)
}

fn compare(synth: &str, in_worker: bool, what: &str) -> Res {
    let (apart, together) = (separate(synth)?, shared(synth, in_worker)?);
    assert_eq!(apart.len(), together.len(), "{what}: same length");
    let worst = apart.iter().zip(&together).fold(0f64, |m, (a, b)| m.max(f64::from((a - b).abs())));
    eprintln!("{what}: shared engine: largest difference from two instances {worst:.3e}");
    assert!(apart.iter().any(|x| *x != 0.0), "{what}: the reference sounds");
    assert!(worst < 1e-6, "{what}: two parts on one engine sound as two instances, bend and edit included");
    Ok(())
}

#[test]
fn parts_sharing_one_engine_sound_as_two_instances() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("shared-engine")?;
    fixture_env("OSCAIRN_WORKER_SERVICE_MS", Some("20"));
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        compare(&synth, !worker.is_empty(), name)?;
    }
    place("", 0);
    Ok(())
}

/// The engine's worker is serviced once an interval for all its contexts (the workers' service interval, RFC 0045): not once for each
/// of five parts, each a request and an answer, and one more to read the sounds the channels select.
#[test]
fn five_contexts_of_one_engine_ask_its_worker_once_a_pass() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("shared-engine-service")?;
    fixture_env("OSCAIRN_WORKER_SERVICE_MS", Some("20")); // read once, as the first test did
    place(&worker, 0);
    let plugin = Arc::new(Host::wrap(Plugin::load(&synth, "", 48000.0, FRAMES as u32, false, 0, None).map_err(|f| f.message)?, 48000.0, FRAMES as u32));
    let engine = Engine::new(plugin.clone(), SoundContext::bus_parameter(&plugin).ok_or("no bus")?);
    plugin.set_active_outputs(0b111111);
    let mut contexts = Vec::new();
    for c in 0..5u16 {
        let sound = plugin.prepare_sound(&format!("Part {c}"), &first(), "", "", "", "", "").map_err(|f| f.message)?;
        contexts.push(SoundContext::new(engine.clone(), c, u32::from(c) + 1, Some(sound), false)?);
    }
    let before = oscairn_engine_core::worker_requests();
    for _ in 0..3 {
        for c in &contexts {
            c.service();
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let asked = oscairn_engine_core::worker_requests() - before;
    // A service and a listing a pass, not a pair for each of the five contexts.
    assert!(asked <= 3 * 2 + 1, "five contexts of one engine ask its worker once a pass, not once each: {asked} requests in 3 passes");
    assert!(asked >= 3, "and they do ask: {asked}");
    place("", 0);
    Ok(())
}

/// Issue #1022: a draft-5 plugin (`basic-synth`) exposes ONLY `Main` in `graph.get` (never `Sound bus 1`..`8`),
/// while two Parts sharing one instance route independently through their own mix/mute paths both in-process and in workers.
#[test]
fn draft_5_shared_parts_route_separately_and_hide_context_buses_from_graph_get() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("shared-engine-draft-5")?;
    fixture_env("OSCAIRN_WORKER_SERVICE_MS", Some("20"));
    fixture_env("OSCAIRN_SHARING", Some("memory"));
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut s = oscairn_control::Session::new(48000.0, FRAMES as u32)?;
        let mut rpc = oscairn_control::JsonRpc::new();
        let n1 = s.add("Part1Synth", &synth, "")?;
        let n2 = s.add("Part2Synth", &synth, "")?;
        assert!(s.graph().node(n1).unwrap().host.context().is_some(), "{name}: n1 is shared");
        assert!(s.graph().node(n2).unwrap().host.context().is_some(), "{name}: n2 is shared");
        assert_eq!(s.graph().effect_source(n2, &[]), n1, "{name}: both parts share one instance");

        let inp = |low: u8, high: u8| oscairn_control::session::PartInput {
            zones: vec![oscairn_control::session::NoteZone { low_key: low, high_key: high, ..Default::default() }],
            ..Default::default()
        };
        let p1 = s.add_part("Part 1", inp(0, 63), None)?;
        let p2 = s.add_part("Part 2", inp(64, 127), None)?;
        s.insert_into_part(p1, 0, n1, Default::default())?;
        s.insert_into_part(p2, 0, n2, Default::default())?;
        // Pan Part 1 hard left (-1.0) and Part 2 hard right (+1.0) so each part's bus is verified independently.
        for (part, pan) in [(p1, -1.0), (p2, 1.0)] {
            let r = ask(&mut rpc, &mut s, "parts.pan", &format!(r#"{{"part":{part},"pan":{pan}}}"#));
            assert!(r.contains(r#""result""#), "{name}: parts.pan: {r}");
        }
        s.commit()?;

        let graph = ask(&mut rpc, &mut s, "graph.get", "{}");
        assert!(!graph.contains("Sound bus"), "{name}: graph.get must never expose internal context buses: {graph}");
        assert!(graph.contains(r#""name":"Main""#), "{name}: graph.get shows Main port: {graph}");

        let mut audio = s.take_audio().ok_or("no audio half")?;
        let render_note = |audio: &mut oscairn_control::session::SessionAudio, key: i16| -> (f32, f32) {
            let mut l = [0f32; FRAMES];
            let mut r = [0f32; FRAMES];
            let (mut peak_l, mut peak_r) = (0f32, 0f32);
            let on = [Event::note(true, key, 0.9, 0, 0, 0)];
            let off = [Event::note(false, key, 0.0, 0, 0, 0)];
            for b in 0..8 {
                let ev = if b == 0 { &on[..] } else if b == 4 { &off[..] } else { &[][..] };
                assert!(audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, ev, &[], &[]));
                peak_l = peak_l.max(l.iter().fold(0f32, |a, x| a.max(x.abs())));
                peak_r = peak_r.max(r.iter().fold(0f32, |a, x| a.max(x.abs())));
            }
            (peak_l, peak_r)
        };
        let (l1, r1) = render_note(&mut audio, 48);
        assert!(l1 > 0.01 && r1 < 1e-5, "{name}: Part 1 (bus 0) routes left only: L={l1} R={r1}");
        // Wait until Part 1's release tail has completely ended before playing Part 2.
        for _ in 0..2000 {
            let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
            if audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32) && l.iter().chain(&r).all(|&x| x == 0.0) {
                break;
            }
        }
        let (l2, r2) = render_note(&mut audio, 84);
        assert!(r2 > 0.01 && l2 < 1e-5, "{name}: Part 2 (context bus 1) routes right only: L={l2} R={r2}");
    }
    place("", 0);
    fixture_env("OSCAIRN_SHARING", None);
    Ok(())
}
