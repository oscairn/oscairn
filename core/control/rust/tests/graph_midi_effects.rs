// SPDX-License-Identifier: AGPL-3.0-or-later
//! The MIDI effects (Transpose and MIDI Delay) played by themselves and in the engine's Graph, as
//! core/engine/tests/midi_effects.cpp drove them: ownership of mapped notes, sustain, exact samples, stop and overflow recovery,
//! state, and graphs with MIDI processors in the chain.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use clap_sys::events::{
    clap_event_note, clap_event_note_expression, clap_event_header, clap_event_midi, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_END, CLAP_EVENT_NOTE_EXPRESSION,
    CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON,
};
use common::{at, bare_transport, fixtures, is, param_event, place, ClapEvent, Direct, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Connection, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::Event;

const RATE: f64 = 48000.0;

fn midi(status: u8, key: u8, value: u8, time: u32) -> ClapEvent {
    ClapEvent::midi(status, key, value, time, 0)
}
fn choke(key: i32, time: u32) -> ClapEvent {
    let mut e = ClapEvent::note(false, key, 0.0, time, 0, 0, -1);
    e.header_mut().type_ = CLAP_EVENT_NOTE_CHOKE;
    e
}
fn on(key: i32, velocity: f64, time: u32) -> ClapEvent {
    ClapEvent::note(true, key, velocity, time, 0, 0, -1)
}
fn off(key: i32, time: u32) -> ClapEvent {
    ClapEvent::note(false, key, 0.0, time, 0, 0, -1)
}

/// A plugin and what it put out, each event at its absolute sample.
struct Runner {
    d: Direct,
    now: u64,
    events: Vec<(u64, ClapEvent)>,
}
impl Runner {
    fn new(path: &str) -> Res<Runner> {
        Ok(Runner { d: Direct::load(path, "", RATE, 512)?, now: 0, events: Vec::new() })
    }
    fn run(&mut self, input: &[ClapEvent]) -> Res {
        self.run_block(input, 512, true)
    }
    fn run_block(&mut self, input: &[ClapEvent], frames: u32, playing: bool) -> Res {
        let out = self.d.process(frames, input, Some(&bare_transport(playing)))?;
        self.events.extend(out.iter().map(|e| (self.now + u64::from(e.header().time), *e)));
        self.now += u64::from(frames);
        Ok(())
    }
    fn of(&self, kind: u16) -> Vec<(u64, ClapEvent)> {
        self.events.iter().filter(|(_, e)| is(e, kind)).copied().collect()
    }
}
fn note(e: &(u64, ClapEvent)) -> clap_event_note {
    e.1.get::<clap_event_note>()
}

#[test]
fn transpose_maps_notes_and_keeps_their_ownership() -> Res {
    let Some([transpose]) = fixtures(["OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let mut r = Runner::new(&transpose)?;
    let pressure = {
        let header = clap_event_header { size: size_of::<clap_event_note_expression>() as u32, time: 10, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_NOTE_EXPRESSION, flags: 0 };
        ClapEvent::from(&clap_event_note_expression { header, expression_id: 6, note_id: 4, port_index: 0, channel: 0, key: 60, value: 0.7 }) // CLAP_NOTE_EXPRESSION_PRESSURE
    };
    r.run(&[
        param_event(1, 12.0, 0),
        ClapEvent::note(true, 60, 0.8, 7, 0, 0, 4),
        param_event(1, -12.0, 8),
        ClapEvent::note(true, 60, 0.8, 9, 0, 0, 5),
        pressure,
        ClapEvent::note(false, 60, 0.0, 11, 0, 0, 4),
        ClapEvent::note(false, 60, 0.0, 12, 0, 0, 5),
    ])?;
    let (on, off, press, end) = (r.of(CLAP_EVENT_NOTE_ON), r.of(CLAP_EVENT_NOTE_OFF), r.of(CLAP_EVENT_NOTE_EXPRESSION), r.of(CLAP_EVENT_NOTE_END));
    assert!(on.len() == 2 && off.len() == 2 && end.len() == 2 && press.len() == 1, "transpose event counts");
    assert!(note(&on[0]).key == 72 && note(&on[1]).key == 48 && on[0].0 == 7, "transpose notes and exact sample");
    assert!(
        note(&off[0]).key == 72 && note(&off[1]).key == 48 && note(&off[0]).note_id == note(&on[0]).note_id && note(&off[1]).note_id == note(&on[1]).note_id,
        "held releases keep their original transpose and ids"
    );
    let ex = press[0].1.get::<clap_event_note_expression>();
    assert!(ex.key == 72 && ex.note_id == note(&on[0]).note_id, "pressure follows the mapped voice");
    assert!(note(&end[0]).key == 60 && note(&end[0]).note_id == 4, "input ownership is released with the original address");
    r.events.clear();
    r.run(&[param_event(1, 48.0, 0), on_key(100)])?;
    assert!(r.of(CLAP_EVENT_NOTE_ON).is_empty() && r.of(CLAP_EVENT_NOTE_END).len() == 1, "an out of range note ends without clamping");
    let mut sustain = Runner::new(&transpose)?;
    sustain.run(&[param_event(1, 12.0, 0), midi(0x90, 60, 100, 0), midi(0xb0, 64, 127, 1), midi(0x80, 60, 0, 2), midi(0xa0, 60, 100, 3)])?;
    assert!(sustain.of(CLAP_EVENT_NOTE_END).is_empty() && sustain.of(CLAP_EVENT_NOTE_EXPRESSION).len() == 1, "a sustained voice retains its pressure ownership");
    sustain.run(&[midi(0xb0, 64, 0, 5)])?;
    assert_eq!(sustain.of(CLAP_EVENT_NOTE_END).len(), 1, "pedal up reclaims the voice");
    let mut repeated = Runner::new(&transpose)?;
    repeated.run(&[midi(0x90, 60, 100, 0), midi(0x90, 60, 100, 1), midi(0x80, 60, 0, 2), midi(0x80, 60, 0, 3)])?;
    let (on, off) = (repeated.of(CLAP_EVENT_NOTE_ON), repeated.of(CLAP_EVENT_NOTE_OFF));
    assert!(off.len() == 2 && note(&off[0]).note_id == note(&on[0]).note_id && note(&off[1]).note_id == note(&on[1]).note_id, "raw MIDI repeated notes release first in, first out");
    Ok(())
}
fn on_key(key: i32) -> ClapEvent {
    on(key, 0.8, 0)
}

fn delay_timeline(path: &str, block: u64) -> Res<Vec<(u64, u16)>> {
    let mut r = Runner::new(path)?;
    let source = [(0u64, param_event(1, 10.0, 0)), (23, on(60, 0.8, 0)), (500, param_event(1, 0.0, 0)), (1500, off(60, 0))];
    while r.now < 2400 {
        let frames = block.min(2400 - r.now);
        let input: Vec<ClapEvent> = source.iter().filter(|(t, _)| (r.now..r.now + frames).contains(t)).map(|(t, e)| at(*e, (t - r.now) as u32)).collect();
        r.run_block(&input, frames as u32, true)?;
    }
    Ok(r.events.iter().map(|(t, e)| (*t, e.header().type_)).collect())
}

#[test]
fn the_delay_puts_its_notes_on_the_same_samples_in_any_block_size_and_stays_safe() -> Res {
    let Some([delay]) = fixtures(["OSCAIRN_TEST_MIDI_DELAY"]) else { return Ok(()) };
    let (a, b) = (delay_timeline(&delay, 37)?, delay_timeline(&delay, 512)?);
    let expected = vec![(503, CLAP_EVENT_NOTE_ON), (1980, CLAP_EVENT_NOTE_OFF), (1980, CLAP_EVENT_NOTE_END)];
    assert!(a == expected && b == expected, "delay sample schedule and held delay edit: {a:?} and {b:?}");
    // A choke cancels a future note.
    let mut cancel = Runner::new(&delay)?;
    cancel.run(&[param_event(1, 20.0, 0), on_key(60), choke(60, 10)])?;
    cancel.run(&[])?;
    cancel.run(&[])?;
    assert!(cancel.of(CLAP_EVENT_NOTE_ON).is_empty() && cancel.of(CLAP_EVENT_NOTE_END).len() == 1, "a choke cancels a future note");
    // A stop cancels the delayed notes.
    let mut stop = Runner::new(&delay)?;
    stop.run(&[param_event(1, 20.0, 0), on_key(60)])?;
    stop.run_block(&[], 512, false)?;
    stop.run_block(&[], 512, false)?;
    assert!(stop.of(CLAP_EVENT_NOTE_ON).is_empty() && !stop.of(CLAP_EVENT_NOTE_CHOKE).is_empty(), "a stop cancels delayed notes");
    // A queue overflow chokes safely, clears the downstream sustain on every channel, and the processor recovers.
    let mut overflow = Runner::new(&delay)?;
    overflow.run(&[param_event(1, 2000.0, 0)])?;
    let controls = [midi(0xb0, 1, 64, 0); 128];
    for _ in 0..9 {
        overflow.run(&controls)?;
    }
    assert!(!overflow.of(CLAP_EVENT_NOTE_CHOKE).is_empty(), "a queue overflow chokes safely");
    let pedal_ups = overflow.events.iter().filter(|(_, e)| is(e, CLAP_EVENT_MIDI) && e.get::<clap_event_midi>().data[0] & 0xf0 == 0xb0 && e.get::<clap_event_midi>().data[1] == 64 && e.get::<clap_event_midi>().data[2] == 0).count();
    assert!(pedal_ups >= 16, "overflow recovery clears the downstream sustain on every channel: {pedal_ups}");
    overflow.d.0.panic();
    overflow.run(&[])?;
    overflow.events.clear();
    overflow.run(&[param_event(1, 0.0, 0), on(61, 0.8, 0), off(61, 1)])?;
    assert!(overflow.of(CLAP_EVENT_NOTE_ON).len() == 1 && overflow.of(CLAP_EVENT_NOTE_OFF).len() == 1, "the processor recovers after an overflow");
    Ok(())
}

#[test]
fn a_full_host_output_queue_drops_events_and_the_next_notes_still_pair() -> Res {
    let Some([transpose]) = fixtures(["OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let mut r = Runner::new(&transpose)?;
    let burst: Vec<ClapEvent> = (0..512).map(|i| if i % 2 == 0 { on(60, 0.8, 0) } else { off(60, 0) }).collect();
    r.run(&burst)?;
    assert!(r.d.0.statistics().dropped_events > 0, "the test must fill the host's output queue");
    r.run(&[])?;
    r.events.clear();
    r.run(&[on(64, 0.8, 0), off(64, 1)])?;
    assert!(r.of(CLAP_EVENT_NOTE_ON).len() == 1 && r.of(CLAP_EVENT_NOTE_OFF).len() == 1, "recovery after a rejected output releases new notes");
    Ok(())
}

#[test]
fn a_parameter_round_trips_through_the_saved_state() -> Res {
    let Some([transpose, delay]) = fixtures(["OSCAIRN_TEST_TRANSPOSE", "OSCAIRN_TEST_MIDI_DELAY"]) else { return Ok(()) };
    let home = Home::new("midi-state")?;
    for path in [transpose, delay].iter() {
        let mut a = Runner::new(path)?;
        a.run(&[param_event(1, 7.0, 0)])?;
        a.d.0.service();
        let dir = home.0.to_string_lossy().into_owned();
        let _ = std::fs::remove_dir_all(&dir);
        a.d.0.save_state(&dir).map_err(|f| f.message)?;
        let b = Runner::new(path)?;
        b.d.0.load_state(&dir).map_err(|f| f.message)?;
        assert_eq!(b.d.0.parameter_value(1), 7.0, "portable state round trip");
    }
    Ok(())
}

fn wire(g: &mut GraphRig, from: (u32, u32, u32), to: (u32, u32, u32)) -> Res {
    g.graph.connect_audio(&Connection { from, to, channels: 1, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())
}

#[test]
fn a_chain_of_midi_processors_equals_the_notes_scheduled_directly() -> Res {
    let Some([transpose, delay, synth]) = fixtures(["OSCAIRN_TEST_TRANSPOSE", "OSCAIRN_TEST_MIDI_DELAY", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-midi-effects-chain")?;
    place("", 0);
    let (mut g, mut reference) = (GraphRig::new(RATE, 512)?, GraphRig::new(RATE, 512)?);
    let (tr, dl, s) = (g.graph.add(&transpose, "")?, g.graph.add(&delay, "")?, g.graph.add(&synth, "")?);
    let refs = reference.plug(&synth, "", &[])?;
    let _ = refs;
    g.graph.connect_notes(GRAPH_INPUT, tr, &[]).and(g.graph.connect_notes(tr, dl, &[])).and(g.graph.connect_notes(dl, s, &[])).map_err(|r| r.0.to_owned())?;
    g.graph.connect_audio(&Connection { from: (s, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())?;
    g.host(tr).set_parameter(1, 12.0);
    g.host(dl).set_parameter(1, 10.0);
    g.graph.commit(true).map_err(|r| r.0.to_owned())?;
    let mut energy = 0.0;
    for block in 0..30 {
        let (first, send) = (block == 0, block == 0 || block == 10);
        let a = Event::note(first, 60, if first { 0.8 } else { 0.0 }, 7, 0, 0);
        let b = Event::note(first, 72, if first { 0.8 } else { 0.0 }, 487, 0, 0);
        let (a, b) = (if send { vec![a] } else { vec![] }, if send { vec![b] } else { vec![] });
        let (ok1, l, r) = g.block(512, &a);
        let (ok2, el, er) = reference.block(512, &b);
        assert!(ok1 && ok2, "graph rendering");
        assert!(l == el && r == er, "the MIDI processor chain differs from direct scheduled notes in block {block}");
        energy += l.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
    }
    assert!(energy > 0.0, "the MIDI chain produces sound");
    g.graph.connect_notes(dl, tr, &[]).map_err(|r| r.0.to_owned())?;
    assert!(g.graph.commit(true).is_err(), "an ordinary MIDI delay must not legalize feedback cycles");
    Ok(())
}

#[test]
fn audio_and_midi_outputs_are_preserved_through_mixed_dependencies() -> Res {
    let Some([analyzer, transpose, synth]) = fixtures(["OSCAIRN_TEST_AUDIO_MIDI", "OSCAIRN_TEST_TRANSPOSE", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-midi-effects-hybrid")?;
    place("", 0);
    let mut g = GraphRig::with_input(RATE, 512, 1)?;
    let mut reference = GraphRig::new(RATE, 512)?;
    let (an, tr, s) = (g.graph.add(&analyzer, "")?, g.graph.add(&transpose, "")?, g.graph.add(&synth, "")?);
    reference.plug(&synth, "", &[])?;
    wire(&mut g, (GRAPH_INPUT, 0, 0), (an, 0, 0))?;
    wire(&mut g, (an, 0, 0), (GRAPH_OUTPUT, 0, 1))?;
    g.graph.connect_notes(an, tr, &[]).and(g.graph.connect_notes(tr, s, &[])).map_err(|r| r.0.to_owned())?;
    g.graph.connect_audio(&Connection { from: (s, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())?;
    g.host(tr).set_parameter(1, 12.0);
    g.graph.commit(true).map_err(|r| r.0.to_owned())?;
    for block in 0..8usize {
        let input: Vec<f32> = (0..512).map(|i| if (23..1109).contains(&(block * 512 + i)) { 1.0 } else { 0.0 }).collect();
        let notes: Vec<Event> = match block {
            0 => vec![Event::note(true, 72, 0.8, 23, 0, 0)],
            2 => vec![Event::note(false, 72, 0.0, 85, 0, 0)],
            _ => vec![],
        };
        let (ok1, l, r) = g.block_in(std::slice::from_ref(&input));
        let (ok2, el, er) = reference.block(512, &notes);
        assert!(ok1 && ok2, "hybrid render");
        assert!(l == el, "the synth's audio is preserved through the mixed dependencies in block {block}");
        assert!((0..512).all(|i| (r[i] - (er[i] + input[i])).abs() < 1e-6), "the analyzer's audio is preserved in block {block}");
    }
    g.graph.connect_audio(&Connection { from: (s, 0, 0), to: (an, 0, 0), channels: 1, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())?;
    assert!(g.graph.commit(true).is_err(), "a mixed audio and MIDI cycle is rejected");
    Ok(())
}
