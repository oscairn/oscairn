// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Basic Synth's sound contexts on the engine's Graph alone, as core/engine/tests/sound_contexts.cpp drove them: what each oscillator and LFO
//! setting does, a held sound surviving a switch, which context a release reaches (by note ID, key, channel, pedal), the bounded selection
//! queue, uneven blocks, parts, preparation beside rendering, and one sound saved on its own.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, Direct, GraphRig, Home, Res};
use oscairn_clap_sys::oscairn_sound_parameter_t as Parameter;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::Event;
use std::sync::Arc;

const RATE: f64 = 48000.0;
const DARK: [(u32, f64); 5] = [(1, 0.08), (2, 0.3), (3, 0.5), (4, 1.0), (5, 7.0)];
const BRIGHT: [(u32, f64); 6] = [(1, 0.95), (2, 0.8), (3, 0.5), (4, 2.0), (6, 18.0), (7, 70.0)];

fn patch(values: &[(u32, f64)]) -> Vec<Parameter> {
    values.iter().map(|&(id, value)| Parameter { id, value }).collect()
}
fn with_id(mut e: Event, id: i32) -> Event {
    e.set_i32(16, id);
    e
}
fn note(on: bool, key: i16, velocity: f64, time: u32, channel: i16, id: i32) -> Event {
    with_id(Event::note(on, key, velocity, time, channel, 0), id)
}

/// The Basic Synth as the one node of a Graph, as the C++ test's `Instrument`.
struct Instrument {
    g: GraphRig,
    node: u32,
    left: Vec<f32>,
}
impl Instrument {
    fn new(path: &str) -> Res<Instrument> {
        let mut g = GraphRig::new(RATE, 512)?;
        let node = g.plug(path, "", &[])?;
        Ok(Instrument { g, node, left: Vec::new() })
    }
    fn host(&self) -> Arc<Host> {
        self.g.host(self.node)
    }
    fn run_n(&mut self, events: &[Event], frames: usize) {
        let (ok, l, _) = self.g.block(frames, events);
        assert!(ok, "context graph render");
        self.left = l;
    }
    fn run(&mut self, events: &[Event]) {
        self.run_n(events, 512);
    }
    fn one(&mut self, e: Event) {
        self.run(&[e]);
    }
    fn prepare(&self, name: &str, values: &[(u32, f64)]) -> Res<u32> {
        self.host().prepare_sound(name, &patch(values), "", "", "", "", "").map_err(|f| f.message)
    }
    fn select(&self, id: u32) -> bool {
        self.host().select_sound(id, -1).map_err(|f| f.message).unwrap()
    }
    fn info(&self, id: u32) -> oscairn_clap_sys::oscairn_sound_context_info_t {
        self.host().sound_contexts().into_iter().find(|s| s.id == id).expect("a context of that id")
    }
    fn voices(&self, id: u32) -> u32 {
        self.info(id).active_voices
    }
    fn tail(&mut self) {
        (0..120).for_each(|_| self.run(&[]));
    }
}
fn near_sum(mixed: &[f32], a: &[f32], b: &[f32], n: usize, why: &str) {
    for i in 0..n {
        assert!((mixed[i] - (a[i] + b[i])).abs() < 1e-7, "{why} (sample {i})");
    }
}

#[test]
fn oscillator_and_lfo_settings_alter_the_audio_one_by_one_and_invalid_ones_are_refused() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-sound-contexts-tone")?;
    place("", 0);
    let tone = |values: &[(u32, f64)]| -> Res<Vec<f32>> {
        let mut s = Instrument::new(&synth)?;
        let id = s.prepare("Tone", values)?;
        s.select(id);
        let mut samples = Vec::new();
        s.one(note(true, 60, 0.7, 0, 0, -1));
        samples.extend(s.left.clone());
        for _ in 1..30 {
            s.run(&[]);
            samples.extend(s.left.clone());
        }
        Ok(samples)
    };
    let (saw, unison, detuned) = (tone(&[])?, tone(&[(4, 1.0), (5, 0.0)])?, tone(&[(4, 1.0), (5, 7.0)])?);
    let (square, vibrato) = (tone(&[(4, 2.0)])?, tone(&[(4, 2.0), (6, 18.0), (7, 70.0)])?);
    let (mut detune, mut square_difference, mut vibrato_difference) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..saw.len() {
        assert!((saw[i] - unison[i]).abs() < 1e-7, "zero-detune pair preserves single-saw level");
        detune += f64::from((saw[i] - detuned[i]).abs());
        square_difference += f64::from((saw[i] - square[i]).abs());
        vibrato_difference += f64::from((square[i] - vibrato[i]).abs());
    }
    assert!(detune > 1.0 && square_difference > 1.0 && vibrato_difference > 1.0, "oscillator and LFO changes alter audio independently of brightness");
    assert!(square == tone(&[(4, 2.0), (6, 18.0), (7, 0.0)])? && square == tone(&[(4, 2.0), (6, 0.0), (7, 70.0)])?, "zero LFO rate or depth disables vibrato");
    let validation = Instrument::new(&synth)?;
    for bad in [(4, 3.0), (4, 0.5), (5, 51.0), (6, 41.0), (7, 201.0)] {
        assert!(validation.prepare("Invalid", &[bad]).is_err(), "invalid oscillator/LFO settings rejected before preparation: {bad:?}");
    }
    let h = validation.host();
    assert!(h.parameter_text(4, 2.0) == b"Square" && h.parameter_text(6, 18.0) == b"18.0 Hz", "oscillator names and physical LFO units exposed");
    Ok(())
}

#[test]
fn a_held_sound_survives_a_switch_and_a_release_reaches_the_context_that_owns_the_note() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-sound-contexts-switch")?;
    place("", 0);
    let (mut mixed, mut a, mut b) = (Instrument::new(&synth)?, Instrument::new(&synth)?, Instrument::new(&synth)?);
    let (x, y) = (mixed.prepare("Dark", &DARK)?, mixed.prepare("Bright", &BRIGHT)?);
    let (ax, by) = (a.prepare("Dark", &DARK)?, b.prepare("Bright", &BRIGHT)?);
    assert!(mixed.select(x) && a.select(ax) && b.select(by), "prepare and select");
    let (first, second) = (note(true, 60, 1.0, 0, 0, 101), note(true, 60, 1.0, 0, 0, 102));
    mixed.one(first);
    a.one(first);
    b.run(&[]);
    assert!(mixed.left == a.left, "first context matches standalone sound");
    assert!(mixed.select(y), "switch while held");
    for side in [&mut mixed, &mut a, &mut b] {
        side.run(&[]);
    }
    assert!(mixed.left == a.left, "switch leaves held sound byte-identical");
    mixed.run_n(&[second], 37);
    a.run_n(&[], 37);
    b.run_n(&[second], 37);
    near_sum(&mixed.left, &a.left, &b.left, 37, "new and old sounds render simultaneously in one engine");
    let mut pressure = Event::header(40, 17, 0, 4, 0);
    pressure.set_i32(16, 6); // CLAP_NOTE_EXPRESSION_PRESSURE
    pressure.set_address(20, 101, 0, 0, 60);
    pressure.set_f64(32, 0.9);
    mixed.one(pressure);
    a.one(pressure);
    b.run(&[]);
    near_sum(&mixed.left, &a.left, &b.left, 512, "expression follows the old note ID across switching");
    mixed.host().set_parameter(1, 0.4);
    b.host().set_parameter(1, 0.4);
    for side in [&mut mixed, &mut a, &mut b] {
        side.run(&[]);
    }
    near_sum(&mixed.left, &a.left, &b.left, 512, "parameter edits affect selected sound while outgoing patch stays frozen");
    assert!(!mixed.host().discard_sound(x, false).map_err(|f| f.message).unwrap(), "sounding old context cannot be discarded");
    let off = note(false, 60, 0.0, 13, 0, 101);
    mixed.one(off);
    a.one(off);
    b.run(&[]);
    near_sum(&mixed.left, &a.left, &b.left, 512, "note ID releases its old context at the exact sample");
    mixed.tail();
    assert!(mixed.voices(x) == 0 && mixed.voices(y) == 1, "old voice ends while new voice remains");
    assert!(mixed.host().discard_sound(x, false).map_err(|f| f.message).unwrap(), "silent unselected context is reclaimable");
    let replacement = mixed.prepare("Reused slot", &DARK)?;
    assert_ne!(replacement, x, "context IDs are never reused");
    assert!(!mixed.select(x), "stale context ID rejected");
    Ok(())
}

#[test]
fn raw_midi_sustain_channels_and_wildcards_reach_the_right_contexts() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-sound-contexts-midi")?;
    place("", 0);
    let mut fifo = Instrument::new(&synth)?;
    let (fx, fy) = (fifo.prepare("A", &DARK)?, fifo.prepare("B", &BRIGHT)?);
    fifo.select(fx);
    fifo.one(Event::midi(0x90, 60, 127, 0));
    fifo.select(fy);
    fifo.one(Event::midi(0x90, 60, 127, 0));
    fifo.one(Event::midi(0x80, 60, 0, 0));
    fifo.tail();
    assert!(fifo.voices(fx) == 0 && fifo.voices(fy) == 1, "Raw MIDI repeated key releases oldest owning context");
    fifo.one(Event::midi(0xb0, 64, 127, 0));
    fifo.one(Event::midi(0x80, 60, 0, 0));
    fifo.select(fx);
    fifo.tail();
    assert!(fifo.voices(fy) == 1 && !fifo.host().discard_sound(fy, false).map_err(|f| f.message).unwrap(), "sustain retains outgoing context");
    fifo.one(Event::midi(0xb0, 64, 0, 0));
    fifo.tail();
    assert_eq!(fifo.voices(fy), 0, "pedal release reaches outgoing context");
    assert!(fifo.host().select_sound(fy, 1).map_err(|f| f.message).unwrap());
    fifo.run(&[note(true, 62, 1.0, 0, 0, -1), note(true, 65, 1.0, 0, 1, -1)]);
    assert!(fifo.voices(fx) == 1 && fifo.voices(fy) == 1, "different channels use independent sounds");
    fifo.one(Event::midi(0xb0, 120, 0, 0));
    assert!(fifo.voices(fx) == 0 && fifo.voices(fy) == 1, "all sound off is channel scoped");
    fifo.one(with_id(Event::note(false, -1, 0.0, 0, -1, -1), -1));
    fifo.tail();
    assert_eq!(fifo.voices(fy), 0, "wildcard panic releases every context");
    fifo.one(Event::midi(0x91, 67, 127, 0));
    assert_eq!(fifo.voices(fy), 1, "advertised MIDI dialect accepts note on");
    fifo.one(Event::midi(0x81, 67, 0, 0));
    fifo.tail();
    assert_eq!(fifo.voices(fy), 0, "advertised MIDI dialect accepts note off");

    let mut wild = Instrument::new(&synth)?;
    wild.run(&[note(true, 60, 1.0, 0, 0, 101), note(true, 60, 1.0, 0, 0, 102)]);
    assert_eq!(wild.voices(0), 2, "distinct CLAP IDs share one key");
    wild.one(note(false, 60, 0.0, 0, 0, -1));
    wild.tail();
    assert_eq!(wild.voices(0), 0, "CLAP wildcard note ID releases every matching voice");
    wild.one(note(true, 60, 0.0, 0, 0, -1));
    assert_eq!(wild.voices(0), 1, "CLAP zero velocity remains a note on");
    Ok(())
}

#[test]
fn the_context_budget_and_the_selection_queue_are_bounded() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-sound-contexts-bounds")?;
    place("", 0);
    let mut s = Instrument::new(&synth)?;
    let ids: Vec<u32> = (0..7).map(|_| s.prepare("Ready", &[])).collect::<Res<_>>()?;
    assert!(s.prepare("Too many", &[]).is_err(), "context budget enforced");
    for _ in 0..32 {
        assert!(s.select(ids[0]), "bounded selection accepted");
    }
    assert!(!s.select(ids[0]) && !s.host().discard_sound(ids[0], false).map_err(|f| f.message).unwrap(), "full queue refuses selection and pending context stays pinned");
    s.run(&[]);
    assert_eq!(s.info(ids[0]).selected_channels, 65535, "queued selection applied");
    s.select(0);
    s.run(&[]);
    assert!(s.host().discard_sound(ids[0], false).map_err(|f| f.message).unwrap(), "queue releases its context pins");
    Ok(())
}

// Switching renders the same at every block size; two channel parts equal two engines rendered apart.
#[test]
fn switching_is_byte_identical_across_block_sizes_and_channel_parts_equal_independent_engines() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-sound-contexts-blocks")?;
    place("", 0);
    let timeline = |block: usize| -> Res<Vec<f32>> {
        let mut s = Instrument::new(&synth)?;
        let (first, next) = (s.prepare("A", &DARK)?, s.prepare("B", &BRIGHT)?);
        s.select(first);
        let mut result = Vec::new();
        let mut pos = 0usize;
        while pos < 4096 {
            if pos == 256 {
                s.select(next);
            }
            let n = block.min(4096 - pos).min(if pos < 256 { 256 - pos } else { 4096 - pos });
            let events: Vec<Event> = [(64usize, true, 1), (300, true, 2), (700, false, 1), (900, false, 2)]
                .into_iter()
                .filter(|&(at, ..)| at >= pos && at < pos + n)
                .map(|(at, on, id)| note(on, 60, if on { 1.0 } else { 0.0 }, (at - pos) as u32, 0, id))
                .collect();
            s.run_n(&events, n);
            result.extend_from_slice(&s.left[..n]);
            pos += n;
        }
        Ok(result)
    };
    assert!(timeline(37)? == timeline(512)?, "context switching is byte-identical across uneven block sizes");

    let (mut parts, mut part_a, mut part_b) = (Instrument::new(&synth)?, Instrument::new(&synth)?, Instrument::new(&synth)?);
    let (saws, square) = (parts.prepare("Saws", &DARK)?, parts.prepare("Square", &BRIGHT)?);
    parts.host().select_sound(saws, 0).map_err(|f| f.message).unwrap();
    parts.host().select_sound(square, 1).map_err(|f| f.message).unwrap();
    let id = part_a.prepare("Saws", &DARK)?;
    part_a.select(id);
    let id = part_b.prepare("Square", &BRIGHT)?;
    part_b.select(id);
    let notes = [note(true, 60, 0.7, 0, 0, -1), note(true, 67, 0.7, 0, 1, -1)];
    parts.run(&notes);
    part_a.one(notes[0]);
    part_b.one(notes[1]);
    for _ in 0..20 {
        near_sum(&parts.left, &part_a.left, &part_b.left, 512, "channel parts equal independently rendered engines");
        for side in [&mut parts, &mut part_a, &mut part_b] {
            side.run(&[]);
        }
    }
    Ok(())
}

// Contexts are prepared, selected and reclaimed from the control thread while the audio thread renders.
#[test]
fn contexts_are_prepared_and_reclaimed_while_another_thread_renders() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-sound-contexts-concurrent")?;
    place("", 0);
    let Instrument { mut g, node, .. } = Instrument::new(&synth)?;
    let host = g.host(node);
    let (stop, valid, blocks) = (std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(true), std::sync::atomic::AtomicU32::new(0));
    use std::sync::atomic::Ordering::SeqCst;
    let mut prepared = 0;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut i = 0u32;
            while !stop.load(SeqCst) {
                i += 1;
                let (ok, _, _) = g.block(512, &[Event::note(i % 2 == 1, 60, 1.0, 0, 0, 0)]);
                if !ok {
                    valid.store(false, SeqCst);
                }
                blocks.fetch_add(1, SeqCst);
            }
        });
        while blocks.load(SeqCst) < 5 {
            std::thread::yield_now();
        }
        for i in 0..500 {
            for c in host.sound_contexts() {
                if c.id != 0 && c.idle {
                    let _ = host.discard_sound(c.id, false);
                }
            }
            if host.sound_contexts().len() < 8 {
                let values = patch(if i % 2 == 1 { &DARK } else { &BRIGHT[..] });
                let id = host.prepare_sound("Concurrent", &values, "", "", "", "", "").map_err(|f| f.message).unwrap();
                prepared += 1;
                let _ = host.select_sound(id, -1);
            } else {
                let _ = host.select_sound(0, -1);
            }
            if i % 10 == 0 {
                let before = blocks.load(SeqCst);
                while blocks.load(SeqCst) <= before {
                    std::thread::yield_now();
                }
            }
        }
        stop.store(true, SeqCst);
    });
    assert!(valid.load(SeqCst) && prepared > 7, "concurrent preparation reuses retired contexts without interrupting rendering ({prepared})");
    Ok(())
}

// A sound's values while no channel selects it, and the sound saved on its own, which an instance loads as its one sound.
#[test]
fn one_sound_saved_on_its_own_loads_as_the_one_sound_of_an_instance() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("graph-sound-contexts-snapshot")?;
    place("", 0);
    let mut one = Instrument::new(&synth)?;
    let id = one.prepare("Bright", &[(1, 0.95), (4, 2.0), (8, 3.0)])?; // on bus 3
    let values = one.host().sound_values(id);
    assert!(values.len() == 14 && values[0].id == 1 && values[0].value == 0.95 && values[3].value == 2.0 && values[7].value == 3.0, "an unselected sound's values");
    assert!(one.select(id), "selected");
    one.run(&[]);
    assert!(one.host().sound_values(id).is_empty(), "none while a channel selects it");
    // The sound saved on its own, from a plugin driven alone (a Host keeps no such call).
    let alone = Direct::load(&synth, "", RATE, 512)?;
    let sound = alone.0.prepare_sound("Bright", &patch(&[(1, 0.95), (4, 2.0), (8, 3.0)]), "", "", "", "", "").map_err(|f| f.message)?;
    assert!(alone.0.select_sound(sound, -1).map_err(|f| f.message)?);
    alone.process_audio(512, &[], &mut [vec![0.0; 512], vec![0.0; 512]], &[], None)?;
    let saved = home.path("alone");
    alone.0.save_sound(sound, &saved).map_err(|f| f.message)?;
    assert!(alone.0.save_sound(999, &home.path("none")).is_err(), "an unknown sound is refused");
    let loaded = Host::wrap(oscairn_engine_core::plugin::Plugin::load(&synth, "", RATE, 512, false, 0, None).map_err(|f| f.message)?, RATE, 512);
    loaded.load_snapshot(&saved).map_err(|f| f.message)?;
    let sounds = loaded.sound_contexts();
    assert!(sounds.len() == 1 && sounds[0].selected_channels == 0xffff, "saved on its own: one sound, selected on every channel");
    let name: Vec<u8> = sounds[0].name.iter().take_while(|&&c| c != 0).flat_map(|c| c.to_ne_bytes()).collect();
    assert_eq!(name, b"Bright");
    assert!(loaded.parameter_value(1) == 0.95 && loaded.parameter_value(8) == 0.0, "its values, on the main output");
    // It plays as that sound prepared in an instance of its own.
    let (mut a, mut reference) = (GraphRig::new(RATE, 512)?, Instrument::new(&synth)?);
    let node = a.graph.add_host(Arc::new(loaded))?;
    a.graph.connect_notes(oscairn_engine_core::graph::GRAPH_INPUT, node, &[]).map_err(|r| r.0.to_owned())?;
    a.graph.connect_audio(&oscairn_engine_core::graph::Connection { from: (node, 0, 0), to: (oscairn_engine_core::graph::GRAPH_OUTPUT, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())?;
    a.graph.commit(false).map_err(|r| r.0.to_owned())?;
    let id = reference.prepare("Bright", &[(1, 0.95), (4, 2.0)])?;
    assert!(reference.select(id), "the reference");
    let start = Event::note(true, 60, 0.8, 0, 0, 0);
    let (ok, mut left, _) = a.block(512, &[start]);
    reference.one(start);
    let mut same = ok && left == reference.left;
    let mut energy = 0.0f64;
    for _ in 0..10 {
        let (ok, l, _) = a.block(512, &[]);
        reference.run(&[]);
        same = same && ok && l == reference.left;
        energy += l.iter().map(|v| f64::from(v * v)).sum::<f64>();
        left = l;
    }
    let _ = left;
    assert!(same && energy > 0.0, "and it plays as that sound prepared in an instance of its own");
    Ok(())
}
