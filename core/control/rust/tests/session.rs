// SPDX-License-Identifier: AGPL-3.0-or-later
//! session.cpp on the Rust Session: what it accepts and refuses, its note queue's overflow, its rendering against the
//! engine core's own graph and transport, MIDI clock in and out (RFC 0012), control beside the audio thread, parameter
//! revisions across engines, engine.timing's windows, and the last Performance reopened at the app's start (RFC 0028). Its
//! histogram, allowance and core-list checks are the engine core's unit tests.
//! Its own test binary: the environment is the process's.
mod common;
use common::*;
use oscairn_control::session::{EndpointKind, DeviceRule, LibraryQueryItem, MidiEndpoint, DEVICE_MATCHES, DEVICE_RULE_KINDS, GRAPH_INPUT, GRAPH_OUTPUT, MAX_INPUT_EVENTS, NOTE_QUEUE};
use oscairn_control::session::MidiClockEvent;
use oscairn_control::transport::{ClockSource, Transport};
use oscairn_control::Session;
use oscairn_engine_core::graph::{Connection, Graph};
use oscairn_engine_core::Event;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

const RATE: f64 = 48000.0;
const BLOCK: usize = 512;

fn instrument(s: &mut Rig, synth: &str) -> Res<u32> {
    let id = s.add("synth", synth, "")?;
    s.connect_notes(GRAPH_INPUT, id)?;
    s.connect_audio(id, GRAPH_OUTPUT)?;
    s.commit()?;
    Ok(id)
}
fn render(s: &mut Rig, frames: usize, events: &[Event], clocks: &[MidiClockEvent]) -> (bool, Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![1f32; frames], vec![1f32; frames]);
    let ok = forbid_allocation(|| s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32, events, clocks, &[]));
    (ok, l, r)
}
/// A block's largest sample.
fn level(s: &mut Rig) -> f32 {
    let (ok, l, _) = render(s, BLOCK, &[], &[]);
    assert!(ok, "the block renders");
    peak(&l)
}

#[test]
fn what_a_session_accepts() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("session-contract")?;
    place("", 0);
    assert!(Session::new(0.0, BLOCK as u32).is_err() && Session::new(RATE, 0).is_err(), "a rate and a block size of 0");
    let mut s = session(BLOCK)?;
    let id = instrument(&mut s, &synth)?;
    assert_eq!((s.node_id("synth"), s.node_id("missing")), (Some(id), None));
    assert_eq!(s.parameters(id)?.len(), 14, "all the synth's parameters");
    let pressure = s.find_parameter(id, 3)?;
    assert_eq!((&*pressure.name.to_string_lossy(), pressure.default_value, pressure.maximum), ("Pressure", 0.5, 1.0));
    assert_eq!(s.parameter_text(id, 3, 0.5)?, "50%", "the plugin's own text");
    assert!(s.add("synth", &synth, "").is_err(), "a duplicate name");
    assert!(s.set_parameter(id, 12345, 1.0).is_err() && s.set_parameter(id, 3, f64::NAN).is_err(), "an unknown parameter, and no number");
    assert!(s.set_tempo(0.0).is_err() && s.set_tempo(f64::INFINITY).is_err(), "no tempo");
    assert!(s.note(true, 128, 1.0, 0).is_err() && s.note(true, 60, 1.0, 16).is_err(), "a key and a channel out of range");
    assert!(!s.has_parameter(99999, 1));

    assert_eq!(level(&mut s), 0.0, "no notes of its own");
    assert!(s.note(true, 57, 0.8, 2)?);
    assert!(level(&mut s) > 0.01, "a note from the screen sounds with the transport stopped");
    // The queue full of other notes' ends, the held note's own is lost: it must not sound for ever.
    for _ in 0..NOTE_QUEUE {
        assert!(s.note(false, 40, 0.0, 2)?, "the queue takes {NOTE_QUEUE}");
    }
    assert!(!s.note(false, 57, 0.0, 2)?, "and no more");
    let mut last = 1.0;
    for _ in 0..2 * RATE as usize / BLOCK {
        last = level(&mut s); // two seconds, for the synth's release
    }
    assert!(last < 1e-6, "the overflow lets the held note go: {last}");
    assert!(s.note(true, 60, 1.0, 0)? && level(&mut s) > 0.01, "and new notes play");

    let many = vec![Event::note(true, 60, 1.0, 0, 0, 0); MAX_INPUT_EVENTS + 1];
    let (ok, l, r) = render(&mut s, BLOCK, &many, &[]);
    assert!(!ok && l.iter().chain(&r).all(|&v| v == 0.0), "too many events are refused, the block silent");
    Ok(())
}

/// The Session against the engine core's graph and transport driven by hand, with uneven blocks, a lane on a parameter, a
/// tempo change, a stop and pressure. The load guard off, as the graph alone has none.
#[test]
fn it_renders_as_the_graph_alone() -> Res {
    let Some([sequencer, synth, delay]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("session-reference")?;
    place("", 0);
    let mut usual = session(BLOCK)?;
    usual.service()?;
    assert!(usual.load_guard(), "the load guard is on by default");
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    let mut s = session(BLOCK)?;
    std::env::remove_var("OSCAIRN_LOAD_GUARD");
    s.service()?;
    assert!(!s.load_guard(), "OSCAIRN_LOAD_GUARD=off");
    let (a, b, c) = (s.add("sequencer", &sequencer, "")?, s.add("synth", &synth, "")?, s.add("delay", &delay, "")?);
    s.connect_notes(a, b)?;
    s.connect_notes(GRAPH_INPUT, b)?;
    s.connect_audio(b, c)?;
    s.connect_audio(c, GRAPH_OUTPUT)?;
    s.map_parameter(a, 0, b, 1)?;
    s.commit()?;

    let why = |r: oscairn_engine_core::graph::Refused| r.0.to_owned();
    let (mut graph, mut audio) = Graph::new(RATE, BLOCK as u32).map_err(why)?;
    let mut transport = Transport::new(RATE, 120.0);
    let (ra, rb, rc) = (graph.add(&sequencer, "")?, graph.add(&synth, "")?, graph.add(&delay, "")?);
    graph.connect_notes(ra, rb, &[]).map_err(why)?;
    graph.connect_notes(GRAPH_INPUT, rb, &[]).map_err(why)?;
    for (from, to) in [(rb, rc), (rc, GRAPH_OUTPUT)] {
        graph.connect_audio(&Connection { from: (from, 0, 0), to: (to, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(why)?;
    }
    graph.map_param_target(ra, 0, rb, 1).map_err(why)?;
    graph.commit(true).map_err(why)?;
    s.set_playing(true);
    transport.set_playing(true);
    let mut energy = 0.0;
    for n in 0..600 {
        let frames = [512, 37, 128, 251].get(n % 4).copied().unwrap_or(BLOCK);
        let (mut events, mut by_hand) = (Vec::new(), Vec::new());
        match n {
            4 => {
                s.note(true, 57, 0.7, 2)?;
                by_hand.push(Event::note(true, 57, 0.7, 0, 2, 0));
            }
            5 => events.push(Event::pressure(17, 0, 2, 57, 100)),
            8 => events.push(Event::midi_at(0xd2, 30, 0, 17, 0)),
            30 => {
                s.note(false, 57, 0.0, 2)?;
                by_hand.push(Event::note(false, 57, 0.0, 0, 2, 0));
            }
            100 => {
                s.set_tempo(137.0)?;
                transport.set_tempo(137.0);
                assert!(s.set_parameter(b, 3, 0.8)? && graph.queue_parameter(rb, 3, 0.8), "the pressure's amount");
            }
            400 => {
                s.set_playing(false);
                transport.set_playing(false);
            }
            _ => {}
        }
        by_hand.extend(events.iter().copied());
        let now = transport.current();
        s.service()?;
        graph.service();
        let (ok, l, r) = render(&mut s, frames, &events, &[]);
        let (mut el, mut er) = (vec![0f32; frames], vec![0f32; frames]);
        audio.begin_block();
        assert!(ok && forbid_allocation(|| audio.process(&[el.as_mut_ptr(), er.as_mut_ptr()], frames as u32, Some(&now), &by_hand, None)), "both render");
        assert!(l == el && r == er, "block {n} is the graph's own, to the sample");
        energy += l.iter().map(|v| v * v).sum::<f32>();
        let state = s.transport_state();
        assert_eq!((state.playing, state.tempo, state.beat), (transport.playing(), now.tempo, now.song_pos_beats as f64 / (1i64 << 31) as f64), "the transport shown is block {n}'s");
        transport.advance(frames as u32);
    }
    assert!(energy > 1.0, "there is sound: {energy}");
    Ok(())
}

#[test]
fn it_follows_an_external_clock() -> Res {
    let _home = Home::new("session-clock-in")?;
    let mut s = session(BLOCK)?;
    let run = |s: &mut Rig, clocks: &[(u8, i64)]| {
        let clocks: Vec<_> = clocks.iter().map(|&(status, sample_time)| MidiClockEvent { status, sample_time, song_position: 0 }).collect();
        assert!(render(s, BLOCK, &[], &clocks).0, "the block renders");
        let t = s.transport_state();
        (t.playing, t.tempo)
    };
    s.set_clock_source(ClockSource::MidiClock);
    assert!(!run(&mut s, &[]).0, "it waits for a start and a clock");
    assert!(run(&mut s, &[(0xfa, 0), (0xf8, 1)]).0, "which start the transport, taken after the source's change");
    for _ in 0..3 {
        run(&mut s, &[]);
    }
    assert_eq!(run(&mut s, &[(0xf8, 1001), (0xf8, 2001)]).1, 120.0, "a pulse each 1,000 samples is 120 BPM, by their own times");
    assert!(!run(&mut s, &[(0xfc, 2500)]).0, "and a stop stops it");
    s.set_tempo(95.0)?;
    s.set_playing(true);
    s.set_clock_source(ClockSource::Internal);
    assert_eq!(run(&mut s, &[]), (true, 95.0), "its own clock again: as asked meanwhile");
    Ok(())
}

/// A device on the clock output: what it was sent, played as MIDI 1.0 says. Each pulse it lands on, with its sample.
#[derive(Default)]
struct Device {
    running: bool,
    next: i64,
    at: Vec<(i64, i64)>,
    heard: Vec<u8>, // all but clock
}
impl Device {
    fn hear(&mut self, s: &Rig, from: i64) {
        for m in s.audio.midi_output() {
            match m.bytes[0] {
                0xf8 if self.running => {
                    self.at.push((self.next, from + i64::from(m.time)));
                    self.next += 1;
                }
                0xfa => (self.running, self.next) = (true, 0),
                0xfb => self.running = true,
                0xfc => self.running = false,
                0xf2 => self.next = 6 * (i64::from(m.bytes[1]) | i64::from(m.bytes[2]) << 7),
                _ => {}
            }
            if m.bytes[0] != 0xf8 {
                self.heard.push(m.bytes[0]);
            }
        }
    }
}
/// A Session of the clock's source, 1,000 samples a pulse, with a device on its clock output.
fn clocked() -> Res<Rig> {
    let mut s = session(BLOCK)?;
    s.set_midi_outputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 3, name: "TR-8S".into(), port: 0 }]);
    s.set_clock_outputs(vec![named("tr-8", "contains")])?;
    s.set_tempo(120.0)?;
    Ok(s)
}

/// Song Position counts sixteenths and the first clock after Continue is that sixteenth: played on from between two, the
/// device joins at the next, never behind.
#[test]
fn a_device_continued_between_sixteenths_is_in_step() -> Res {
    let _home = Home::new("session-clock-step")?;
    // Stopped after so many samples: on a pulse, between two, just past a sixteenth, on one, just before one.
    for stop in [1000i64, 2500, 5900, 6000, 6300, 12_000, 14_999, 100_250] {
        let mut s = clocked()?;
        let (mut device, mut now, mut played) = (Device::default(), 0i64, 0i64);
        let mut run = |s: &mut Rig, device: &mut Device, frames: i64| {
            while now < frames {
                let n = (frames - now).min(BLOCK as i64);
                assert!(render(s, n as usize, &[], &[]).0);
                device.hear(s, now);
                now += n;
            }
        };
        s.set_playing(true);
        run(&mut s, &mut device, stop);
        played += stop;
        s.set_playing(false);
        run(&mut s, &mut device, stop + 700);
        assert!(!device.running && device.heard == [0xfa, 0xfc], "{stop}: {:x?}", device.heard);
        device.at.clear();
        s.set_playing(true);
        run(&mut s, &mut device, stop + 20_700);
        assert_eq!(device.heard, [0xfa, 0xfc, 0xf2, 0xfb], "{stop}");
        assert!(device.at.len() >= 14, "{stop}: it joins within a sixteenth: {}", device.at.len());
        for (i, &(pulse, at)) in device.at.iter().enumerate() {
            let late = played + (at - stop - 700) - pulse * 1000; // from where the Session was at that sample
            assert!(late.abs() <= 1 || (i == 0 && (0..1000).contains(&late)), "{stop}: pulse {pulse} is {late} samples off");
        }
    }
    Ok(())
}

/// The Session between a sequencer and a device: Start, Stop, Song Position and Continue go through, and the device's count
/// is the sequencer's.
#[test]
fn it_passes_a_followed_clock_on_in_step() -> Res {
    let _home = Home::new("session-clock-through")?;
    let mut s = clocked()?;
    s.set_tempo(77.0)?; // its own, which must not matter
    s.set_clock_source(ClockSource::MidiClock);
    let mut device = Device::default();
    // The sequencer: Start, 100 pulses, Stop; bar 9, Continue, 50; moved to bar 3 while it plays, 50; Stop.
    let mut events: Vec<MidiClockEvent> = Vec::new();
    let mut landed: Vec<(i64, i64)> = Vec::new();
    let mut at = 1300i64;
    let mut push = |status: u8, sample_time: i64, song_position: u16| events.push(MidiClockEvent { status, sample_time, song_position });
    let mut pulses = |push: &mut dyn FnMut(u8, i64, u16), at: &mut i64, first: i64, count: i64| {
        for n in 0..count {
            push(0xf8, *at, 0);
            landed.push((first + n, *at));
            *at += 1000;
        }
    };
    push(0xfa, at - 200, 0);
    pulses(&mut push, &mut at, 0, 100);
    push(0xfc, at - 900, 0);
    at += 30_000;
    push(0xf2, at - 5000, 128);
    push(0xfb, at - 700, 0);
    pulses(&mut push, &mut at, 768, 50);
    push(0xf2, at - 500, 32);
    pulses(&mut push, &mut at, 192, 50);
    push(0xfc, at - 900, 0);
    for block in 0..(at / BLOCK as i64 + 4) {
        let from = block * BLOCK as i64;
        // The messages of the block before, as the host gives them.
        let clocks: Vec<_> = events.iter().filter(|e| (from - BLOCK as i64..from).contains(&e.sample_time)).copied().collect();
        assert!(render(&mut s, BLOCK, &[], &clocks).0);
        device.hear(&s, from);
    }
    assert_eq!(device.heard, [0xfa, 0xfc, 0xf2, 0xfb, 0xfc, 0xf2, 0xfb, 0xfc]);
    assert!(!device.running);
    // Each pulse it landed on is one the sequencer did, at most a block and the pulse moved from after it.
    assert!(device.at.len() >= 195, "{}", device.at.len());
    for (pulse, at) in &device.at {
        let source = landed.iter().filter(|(p, _)| p == pulse).map(|(_, t)| at - t).min_by_key(|late| late.abs()).ok_or(format!("pulse {pulse} was never played"))?;
        assert!((-1..=2 * BLOCK as i64).contains(&source), "pulse {pulse} is {source} samples late");
    }
    assert_eq!(device.at.iter().filter(|(p, _)| *p < 100).count(), 100, "none missed after Start");
    assert_eq!(device.at.iter().filter(|(p, _)| *p >= 768).count(), 50, "nor after Continue");
    Ok(())
}

fn named(pattern: &str, matching: &str) -> DeviceRule {
    let at = |list: &[&str], name: &str| list.iter().position(|n| *n == name).unwrap_or(usize::MAX);
    let mut rule = DeviceRule::default();
    rule.kind = at(&DEVICE_RULE_KINDS, "usbNamed");
    rule.matching = at(&DEVICE_MATCHES, matching);
    rule.pattern = pattern.into();
    rule
}
/// RFC 0012 step 2, measured from the times given: at 133 BPM a pulse falls each 902.26 samples. Over uneven blocks each is
/// within half a sample of its ideal time, so nothing drifts, and only the outputs chosen get it.
#[test]
fn it_sends_clock_to_the_outputs_chosen() -> Res {
    let _home = Home::new("session-clock-out")?;
    let mut s = session(BLOCK)?;
    let usb = |source: u8, name: &str| MidiEndpoint { kind: EndpointKind::Usb, source, name: name.into(), port: 0 };
    s.set_midi_outputs(vec![usb(3, "TR-8S"), usb(4, "SMK-37 Elite -Master")]);
    let (tr, smk) = (1u64 << 3, 1u64 << 4);
    s.set_clock_outputs(vec![named("tr-8", "contains")])?;
    assert_eq!(s.transport_state().clock_outputs.len(), 1);
    s.set_tempo(133.0)?;
    s.set_playing(true);
    // Each message: its time from the start, its bytes in use, its ports.
    let mut now = 0i64;
    let mut run = |s: &mut Rig, frames: usize| -> Vec<(i64, Vec<u8>, u64)> {
        assert!(render(s, frames, &[], &[]).0, "the block renders");
        let sent = s.audio.midi_output().iter().map(|m| (now + i64::from(m.time), m.bytes.iter().take(m.size.into()).copied().collect(), m.ports)).collect();
        now += frames as i64;
        sent
    };
    let sent: Vec<_> = (0..400).flat_map(|i| run(&mut s, 37 + (i * 97) % 476)).collect();
    let played: usize = (0..400).map(|i| 37 + (i * 97) % 476).sum();
    let period = 60.0 * RATE / (133.0 * 24.0);
    let (start, pulses) = sent.split_first().ok_or("nothing sent")?;
    assert_eq!(*start, (0, vec![0xfa], tr), "Start first, at the top");
    assert!(pulses.iter().all(|m| m.1 == [0xf8] && m.2 == tr), "then only clock, to that device only");
    assert_eq!(pulses.len(), ((played - 1) as f64 / period) as usize + 1, "24 a beat, none missed or doubled");
    let worst = pulses.iter().enumerate().map(|(i, m)| (m.0 as f64 - i as f64 * period).abs()).fold(0.0, f64::max);
    assert!(worst <= 0.5 + 1e-6, "each within half a sample of its time: {worst}");

    // What went to `ports` but clock.
    let to = |sent: &[(i64, Vec<u8>, u64)], ports: u64| -> Vec<u8> { sent.iter().filter(|m| m.2 & ports != 0 && m.1 != [0xf8]).filter_map(|m| m.1.first().copied()).collect() };
    s.set_playing(false);
    let sent = [run(&mut s, 100), run(&mut s, 100)].concat();
    assert_eq!(sent.iter().map(|m| m.1.clone()).collect::<Vec<_>>(), [[0xfc]], "Stop once, then nothing");
    s.set_playing(true);
    // A sixteenth's blocks and more: a device joins at the next sixteenth.
    let mut sixteenth = |s: &mut Rig| -> Vec<_> { (0..12).flat_map(|_| run(s, BLOCK)).collect() };
    let next = ((played as f64 / period) as u16).div_ceil(6); // the one whose pulse plays now or is still to come
    let sent = sixteenth(&mut s);
    assert_eq!(sent.first().map(|m| m.1.clone()), Some(vec![0xf2, (next & 127) as u8, (next >> 7) as u8]), "played on from where it stopped: its sixteenth");
    assert_eq!(to(&sent, tr), [0xf2, 0xfb], "and Continue, then clock");

    s.set_clock_outputs(Vec::new())?;
    let sent = sixteenth(&mut s);
    assert!(to(&sent, tr) == [0xfc] && sent.len() == 1 && s.transport_state().clock_outputs.is_empty(), "no outputs: Stop to the one left: {sent:?}");
    assert!(sixteenth(&mut s).is_empty(), "and nothing after");
    s.set_clock_outputs(vec![named("tr-8", "contains")])?;
    let sent = sixteenth(&mut s);
    assert!(to(&sent, tr) == [0xf2, 0xfb] && sent.iter().all(|m| m.2 == tr), "an output chosen while it plays is started: {sent:?}");
    s.set_clock_outputs(vec![named("smk", "contains")])?;
    let sent = sixteenth(&mut s);
    assert_eq!((to(&sent, smk), to(&sent, tr)), (vec![0xf2, 0xfb], vec![0xfc]), "another in its place: started, and the one left stopped");
    s.set_clock_outputs(vec![named("smk", "contains"), named("tr-8", "contains")])?;
    let sent = sixteenth(&mut s);
    assert_eq!((to(&sent, tr), to(&sent, smk)), (vec![0xf2, 0xfb], vec![]), "a second: it alone is started");
    assert!(sent.iter().any(|m| m.1 == [0xf8] && m.2 == tr | smk), "then clock to both");
    s.set_clock_outputs(vec![named("smk", "contains")])?;
    let sent = sixteenth(&mut s);
    assert_eq!((to(&sent, tr), to(&sent, smk)), (vec![0xfc], vec![]), "one taken away: it alone is stopped");
    // Chosen between two sixteenths and dropped before the next: never started.
    let mut waited = false;
    for _ in 0..40 {
        s.set_clock_outputs(vec![named("smk", "contains"), named("tr-8", "contains")])?;
        let joined = to(&run(&mut s, 16), tr);
        s.set_clock_outputs(vec![named("smk", "contains")])?;
        let sent = to(&run(&mut s, 500), tr);
        waited |= joined == [0xf2];
        assert!(joined.starts_with(&[0xf2]) && sent == [0xfc], "its place, then Stop: {joined:x?} {sent:x?}");
    }
    assert!(waited, "it was dropped while it waited");
    assert!(s.set_clock_outputs(vec![named("(", "regex")]).is_err(), "a pattern that is none");
    Ok(())
}

#[test]
fn control_runs_beside_the_audio_thread() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("session-threads")?;
    place("", 0);
    let mut rig = session(BLOCK)?;
    let id = instrument(&mut rig, &synth)?;
    let Rig { mut audio, mut s } = rig;
    let (run, blocks) = (AtomicBool::new(true), AtomicU32::new(0));
    std::thread::scope(|scope| -> Res {
        let playing = scope.spawn(|| {
            let mut good = true;
            while run.load(SeqCst) {
                let (mut l, mut r) = ([0f32; 64], [0f32; 64]);
                good &= forbid_allocation(|| audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], 64)) && l.iter().chain(&r).all(|v| v.is_finite());
                blocks.fetch_add(1, SeqCst);
            }
            good
        });
        while blocks.load(SeqCst) == 0 {
            std::thread::yield_now();
        }
        let done = (0..1000).try_for_each(|i| -> Res {
            s.set_playing(i % 2 == 1);
            s.set_tempo(f64::from(80 + i % 80))?;
            s.set_parameter(id, 1, f64::from(i % 100) / 100.0)?;
            s.note(i % 2 == 0, 60, 0.8, 0)?;
            s.transport_state();
            if i % 50 == 0 {
                s.commit()?; // a new plan, handed to the audio thread as it plays
            }
            s.service()
        });
        run.store(false, SeqCst);
        assert!(playing.join().is_ok_and(|good| good), "every block renders, each sample a number");
        done
    })
}

/// Parameter-info revisions go on past those an earlier engine reserved, whatever the clock says.
#[test]
fn parameter_revisions_never_repeat() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("session-revisions")?;
    place("", 0);
    let ahead = 1u64 << 52; // the clock's microseconds reach it in 2112, as if it went back since
    std::fs::write(home.0.join("home/parameter-revision"), format!("{ahead}\n")).map_err(|e| e.to_string())?;
    let mut last = ahead;
    for _ in 0..2 {
        let mut s = session(BLOCK)?;
        let id = instrument(&mut s, &synth)?;
        let revision = s.parameter_revisions().get(&id).copied().ok_or("no revision")?;
        assert!(revision > last, "{revision} is past {last}, the last engine's");
        last = revision;
    }
    Ok(())
}

/// The device callback's durations and lateness, from the times a host gives: the blocks after a start and a Performance's
/// change are startup's, apart.
#[test]
fn callbacks_are_timed_from_the_hosts_times() -> Res {
    let home = Home::new("session-timing")?;
    let mut s = session(BLOCK)?;
    let period = 1_000_000_000 * BLOCK as i64 / 48000;
    let mut start = 7_000_000_000;
    let mut run = |s: &mut Rig, blocks: u32, took: i64, late: i64| {
        for _ in 0..blocks {
            start += period + late;
            render(s, BLOCK, &[], &[]);
            s.audio.block_times(start, start + took, period);
        }
    };
    let warm_up = oscairn_control::session::timing::WARMUP_BLOCKS;
    run(&mut s, warm_up, 5_000_000, 0);
    run(&mut s, 99, 100_000, 0);
    run(&mut s, 1, 100_000, 3_000_000);
    let t = s.engine_timing(true);
    assert_eq!((t.callback.startup.count(), t.callback.startup.max_ns), (u64::from(warm_up), 5_000_000), "the first blocks are startup's");
    assert_eq!((t.callback.steady.count(), t.callback.steady.counts.get(3).copied()), (100, Some(100)), "the rest steady");
    assert_eq!((t.lateness.startup.count(), t.lateness.startup.max_ns), (u64::from(warm_up), 0));
    assert_eq!((t.lateness.steady.count(), t.lateness.steady.max_ns, t.lateness.steady.counts.first().copied()), (99, 3_000_000, Some(98)), "late against the last start and a period; the first, against none");
    assert_eq!(s.engine_timing(false).callback.steady.count(), 0, "a reset reads empty");
    run(&mut s, 1, 100_000, -1_000_000);
    let t = s.engine_timing(false);
    assert_eq!((t.lateness.steady.count(), t.lateness.steady.max_ns), (1, 0), "early is on time");
    s.audio_started();
    run(&mut s, 1, 100_000, 60_000_000_000);
    let t = s.engine_timing(true);
    assert_eq!((t.callback.startup.count(), t.lateness.startup.count(), t.lateness.steady.count()), (1, 0, 1), "after a device's start: startup's again, late against nothing");
    run(&mut s, warm_up, 100_000, 0);
    s.save_performance(&home.path("Saved"))?;
    s.engine_timing(true);
    s.load_performance(&home.path("Saved"), false)?;
    run(&mut s, 2, 100_000, 0);
    let t = s.engine_timing(false);
    assert_eq!((t.callback.startup.count(), t.callback.steady.count()), (2, 0), "a Performance's load warms up again");
    Ok(())
}

fn nodes(s: &Rig) -> Vec<u32> {
    s.graph().nodes().map(|(id, _)| id).collect()
}
fn text(file: &Path) -> Res<String> {
    std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))
}
fn copy(from: &Path, to: &Path) -> Res {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let done = std::process::Command::new("cp").arg("-R").args([from, to]).status().map_err(|e| e.to_string())?;
    assert!(done.success(), "{} is copied", from.display());
    Ok(())
}
/// The last Performance opened or saved comes back at the app's start, once per engine; one that cannot open leaves Untitled,
/// saying why. A build a document names outside the installed ones is never loaded.
#[test]
#[cfg(unix)] // as the C++ session test, which is off on Windows for this
fn the_last_performance_comes_back() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("session-reopen")?;
    let [synth] = bundle(&home, [synth])?;
    place("", 0);
    let data = home.0.join("home").canonicalize().map_err(|e| e.to_string())?;
    let last = data.join("library/last.json");
    let [saved, other, broken, missing] = ["Saved", "Other", "Broken", "Missing"].map(|n| data.join(n));
    let path = |p: &PathBuf| p.to_string_lossy().into_owned();
    let remembers = |folder: &Path| text(&last).is_ok_and(|t| t.contains(&*folder.to_string_lossy()));
    let remember = |folder: &Path| std::fs::write(&last, format!("{{\"performance\":\"{}\"}}\n", folder.display())).map_err(|e| e.to_string());
    // A saved document changed, which must hold what is changed.
    let edit = |folder: &Path, from: &str, to: &str| -> Res {
        let file = folder.join("performance.json");
        let whole = text(&file)?;
        assert!(whole.contains(from), "{} holds {from}", file.display());
        std::fs::write(&file, whole.replace(from, to)).map_err(|e| e.to_string())
    };
    // A new engine's reopening: what it says, and what is then open.
    let reopen = || -> Res<(Rig, String)> {
        let mut s = session(BLOCK)?;
        let said = s.reopen_performance()?;
        Ok((s, said))
    };

    let mut s = session(BLOCK)?;
    instrument(&mut s, &synth)?;
    s.save_performance(&path(&saved))?;
    assert!(!last.exists(), "an engine never asked to reopen remembers nothing");
    let (mut s, said) = reopen()?;
    assert!(said.is_empty() && nodes(&s).is_empty(), "nothing remembered: Untitled, and nothing said");
    s.load_performance(&path(&saved), false)?;
    assert!(remembers(&saved), "once asked, an open is remembered");
    s.save_performance(&path(&other))?;
    assert!(remembers(&other), "and a save");
    let (mut s, said) = reopen()?;
    let opened = nodes(&s);
    assert!(said.is_empty() && opened.len() == 1, "the next start opens the last one saved: {said}");
    assert!(s.reopen_performance()?.is_empty() && nodes(&s) == opened, "an engine still running keeps it, not loaded again");
    assert!(s.history().0.is_empty() && remembers(&other), "undo starts from it, and it stays remembered");
    let mut s = session(BLOCK)?;
    s.load_performance(&path(&saved), false)?;
    let opened = nodes(&s);
    assert!(s.reopen_performance()?.is_empty() && nodes(&s) == opened && remembers(&other), "nor is one opened before the app asked");

    std::fs::remove_dir_all(&other).map_err(|e| e.to_string())?;
    let (s, said) = reopen()?;
    assert!(said.contains("Other") && said.contains("no longer there") && nodes(&s).is_empty(), "a missing one: Untitled, saying why: {said}");
    assert!(s.session_status().notices.contains(&said), "and in the Session's notices");
    copy(&saved, &broken)?;
    edit(&broken, "\"version\":14", "\"version\":99")?;
    remember(&broken)?;
    let (s, said) = reopen()?;
    assert!(said.contains("unsupported format version") && nodes(&s).is_empty(), "one in a format not read here: {said}");
    copy(&saved, &missing)?;
    let gone = path(&data.join("gone.clap"));
    std::fs::rename(&synth, format!("{synth}.away")).map_err(|e| e.to_string())?; // else the build shipped beside the host stands in
    edit(&missing, &synth, &gone)?;
    remember(&missing)?;
    let (mut s, said) = reopen()?;
    assert!(said.contains("not installed") && nodes(&s).is_empty(), "one whose plugin is not here: Untitled, no stand-ins: {said}");
    s.load_performance(&path(&missing), false)?;
    assert_eq!(nodes(&s).len(), 1, "while opening it by hand gives its stand-in (RFC 0006)");

    // The very plugin, carried beside the item in a library or anywhere else, is not loaded.
    let file = Path::new(&synth).file_name().ok_or("no file name")?;
    let outside = home.0.canonicalize().map_err(|e| e.to_string())?.join("outside");
    for item in [data.join("Libraries/lib/Performances/Carried"), outside.join("Carried")] {
        copy(&saved, &item)?;
        let build = item.join("nodes").join(file);
        copy(Path::new(&format!("{synth}.away")), &build)?;
        edit(&item, &synth, &path(&build))?;
        remember(&item)?;
        let (s, said) = reopen()?;
        assert!(said.contains("not an installed plugin build") && nodes(&s).is_empty(), "{}: {said}", build.display());
    }
    std::fs::rename(format!("{synth}.away"), &synth).map_err(|e| e.to_string())?;

    let (mut s, _) = reopen()?;
    s.load_performance(&path(&saved), false)?;
    let id = s.performance_info().id;
    assert!(remembers(&saved) && text(&last)?.contains(&format!("\"id\":\"{id}\"")), "remembered with its ID");
    let modified = |f: &Path| std::fs::metadata(f).and_then(|m| m.modified()).map_err(|e| e.to_string());
    let before = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    std::fs::File::options().write(true).open(&last).and_then(|f| f.set_modified(before)).map_err(|e| e.to_string())?;
    s.load_performance(&path(&saved), false)?;
    assert_eq!(modified(&last)?, before, "the same one opened again is not written again");
    let id = s.save_performance_to_library("Moved", true)?;
    let found = s.library_query(&oscairn_control::files::library::LibraryQuery { id, ..Default::default() })?;
    let item = found.items.first().map(|i: &LibraryQueryItem| PathBuf::from(&i.item.path)).ok_or("it is not in the library")?;
    assert!(remembers(&item), "one saved to the library is remembered");
    std::fs::rename(&item, item.with_file_name(format!("Moved Away.{}", item.extension().unwrap_or_default().to_string_lossy()))).map_err(|e| e.to_string())?;
    let (s, said) = reopen()?;
    assert!(said.is_empty() && nodes(&s).len() == 1 && s.performance_info().name == "Moved", "one moved in the library is found by its ID: {said}");
    Ok(())
}

/// A snapshot (a DAW's project state) is written as a save writes it, but kept nowhere: the open Performance, whether it is
/// unsaved, last.json and the asset roots stay, and Reload fresh still opens what was saved, the snapshot deleted.
#[test]
#[cfg(unix)] // as the test above
fn a_snapshot_changes_nothing_of_what_is_open() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("session-snapshot")?;
    let [synth] = bundle(&home, [synth])?;
    place("", 0);
    let data = home.0.join("home").canonicalize().map_err(|e| e.to_string())?;
    let (saved, snapshot) = (data.join("Saved"), data.join("Snapshot"));
    let mut s = session(BLOCK)?;
    s.reopen_performance()?; // so that what opens and saves is remembered
    instrument(&mut s, &synth)?;
    s.save_performance(&saved.to_string_lossy())?;
    let mut info = s.performance_info();
    info.name = "Edited".into();
    s.set_performance_info(&info)?;
    let read = |f: &str| std::fs::read_to_string(data.join(f)).unwrap_or_default();
    let (last, roots) = (read("library/last.json"), read("assets/roots.tsv"));
    assert!(last.contains("Saved") && roots.contains("Saved") && s.performance_info().unsaved, "{last} {roots}");
    s.snapshot_performance(&snapshot.to_string_lossy())?;
    assert!(text(&snapshot.join("performance.json"))?.contains("Edited"), "the snapshot holds what is open");
    assert!(s.performance_info().unsaved, "what is open is still unsaved");
    assert_eq!((read("library/last.json"), read("assets/roots.tsv")), (last, roots), "nothing is remembered of the snapshot");
    std::fs::remove_dir_all(&snapshot).map_err(|e| e.to_string())?;
    s.reload_performance()?;
    let info = s.performance_info();
    assert!(info.name == "Saved" && !info.unsaved, "Reload fresh opens what was saved: {}", info.name);
    Ok(())
}

/// Where a saved path points tells nothing of what is there: one outside the installed builds reads the same whether or not
/// anything is, and so does the store's own folder, which holds builds but is none.
#[test]
fn a_saved_path_tells_nothing_of_what_is_there() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("session-paths")?;
    let [synth] = bundle(&home, [synth])?;
    place("", 0);
    let folder = home.0.join("home/Saved");
    let mut s = session(BLOCK)?;
    instrument(&mut s, &synth)?;
    s.save_performance(&folder.to_string_lossy())?;
    let saved = text(&folder.join("performance.json"))?;
    drop(s); // Windows deletes no DLL that is loaded
    std::fs::remove_dir_all(home.0.join("plugins")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(home.0.join("home/Plugins")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(home.0.join("home/library")).map_err(|e| e.to_string())?;
    std::fs::write(home.0.join("home/library/last.json"), format!("{{\"performance\":\"{}\"}}\n", in_json(&folder.to_string_lossy()))).map_err(|e| e.to_string())?;
    let mut said = Vec::new();
    for at in [home.path("home/Plugins"), home.path("home"), home.path("plugins/none.clap")] {
        std::fs::write(folder.join("performance.json"), saved.replace(&in_json(&synth), &in_json(&at))).map_err(|e| e.to_string())?;
        let mut s = session(BLOCK)?;
        s.set_bundled_plugins(Vec::new()); // no build here
        said.push(s.reopen_performance()?);
        assert!(nodes(&s).is_empty(), "{at} is passed over");
    }
    // Opened by hand it has a stand-in, which saved again keeps its build's name, not where the document said it was.
    let mut s = session(BLOCK)?;
    s.set_bundled_plugins(Vec::new());
    s.load_performance(&folder.to_string_lossy(), false)?;
    s.save_performance(&home.path("Resaved"))?;
    let resaved = text(Path::new(&home.path("Resaved/performance.json")))?;
    assert!(resaved.contains(r#""pathHint":"none.clap""#) && !resaved.contains(&in_json(&home.0.to_string_lossy())), "{resaved}");
    assert!(said.iter().all(|s| s.contains("not an installed plugin build")), "{said:#?}");
    Ok(())
}
