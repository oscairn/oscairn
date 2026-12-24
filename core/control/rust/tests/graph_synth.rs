// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Basic Synth on the engine's Graph alone, as core/engine/tests drove it: a choke's fade, pressure, the wheels, and
//! the notes the host lets through.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::graph::Listener;
use oscairn_engine_core::Event;

const RATE: f64 = 48000.0;
const NOTE_SIZE: u32 = 40;

fn rms(x: &[f32], from: usize, to: usize) -> f64 {
    (x[from..to].iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / (to - from) as f64).sqrt()
}
/// A CLAP note event of `kind` (2: choke) for `key` on any note id.
fn note_event(kind: u16, key: i16, time: u32) -> Event {
    let mut e = Event::header(NOTE_SIZE, time, 0, kind, 0);
    e.set_address(16, -1, 0, 0, key);
    e
}
/// Whether a NOTE_END (3) left any node.
#[derive(Default)]
struct Ended(bool);
impl Listener for Ended {
    fn events(&mut self, _: u32, events: &[Event], emitted: bool) {
        self.0 |= emitted && events.iter().any(|e| e.kind() == 3);
    }
}

// choke_fade.cpp: the held note, then `at` in the block after 40 more; 128-frame blocks; the left channel from the event's block.
fn held_note(synth: &str, at: &[Event], mut ended: Option<&mut Ended>) -> Res<Vec<f32>> {
    let mut g = GraphRig::new(RATE, 128)?;
    g.plug(synth, "", &[])?;
    assert!(g.block(128, &[Event::note(true, 60, 1.0, 0, 0, 0)]).0);
    for _ in 0..40 {
        assert!(g.block(128, &[]).0);
    }
    let mut out = Vec::new();
    for b in 0..=4 {
        let events = if b == 0 { at } else { &[] };
        let (ok, l, _) = match ended.as_deref_mut() {
            Some(listener) => g.block_listening(128, events, listener),
            None => g.block(128, events),
        };
        assert!(ok, "render");
        out.extend(l);
    }
    Ok(out)
}

#[test]
fn a_choke_fades_out_over_3_ms_and_a_note_volume_scales_a_note() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-choke-fade")?;
    place("", 0);
    let steady = held_note(&synth, &[], None)?;
    let level = rms(&steady, 32, 32 + 48);
    assert!(level > 0.01, "the held note sounds: {level}");
    let mut ended = Ended::default();
    let choked = held_note(&synth, &[note_event(2, 60, 32)], Some(&mut ended))?;
    // 3 ms is 144 frames: the first 48 after the choke keep most of the level; a cut is silent at once.
    let fading = rms(&choked, 32, 32 + 48) / rms(&steady, 32, 32 + 48);
    assert!(fading > 0.6, "a choke fades rather than cuts: {fading} of the level in its first millisecond");
    let after = rms(&choked, 32 + 150, choked.len());
    assert!(after == 0.0 && ended.0, "silent after 3 ms, and the note ended: {after}");
    let late = rms(&choked, 32 + 72, 32 + 120) / rms(&steady, 32 + 72, 32 + 120);
    assert!(late < 0.6, "and falls through the fade, not all at its end: {late} of the level in its second half");
    let step = |x: &[f32]| (33..32 + 160).map(|i| f64::from((x[i] - x[i - 1]).abs())).fold(0.0, f64::max);
    assert!(step(&choked) <= step(&steady) * 1.05, "no jump at the choke: {} against {}", step(&choked), step(&steady));
    // Per-note volume: one half of the level.
    let mut volume = Event::header(NOTE_SIZE, 32, 0, 4, 0);
    volume.set_i32(16, 0); // CLAP_NOTE_EXPRESSION_VOLUME
    volume.set_address(20, -1, 0, 0, 60);
    volume.set_f64(32, 0.5);
    let halved = held_note(&synth, &[volume], None)?;
    let ratio = rms(&halved, 32 + 128, 32 + 256) / rms(&steady, 32 + 128, 32 + 256);
    assert!((ratio - 0.5).abs() < 0.02, "per-note volume .5 halves the note: {ratio}");
    Ok(())
}

// pressure.cpp and wheels.cpp: half a second of the held keys, with a message sent at a quarter second; 256-frame blocks.
const BLOCK: usize = 256;
const AT: usize = 12000;
/// Renders 0.5 s with `keys` held, `message` sent at 0.25 s (and `release`, key 57's, with it), `param` set first.
fn render(synth: &str, keys: &[i16], message: Option<Event>, param: Option<(u32, f64)>, release: bool) -> Res<Vec<f32>> {
    let mut g = GraphRig::new(RATE, BLOCK as u32)?;
    g.transport.set_playing(false);
    let node = g.plug(synth, "", &[])?;
    if let Some((id, value)) = param {
        g.host(node).set_parameter(id, value);
    }
    let mut out = Vec::new();
    for pos in (0..RATE as usize / 2).step_by(BLOCK) {
        let mut events: Vec<Event> = Vec::new();
        if pos == 0 {
            events.extend(keys.iter().map(|k| Event::note(true, *k, 100.0 / 127.0, 0, 0, 0)));
        }
        if (pos..pos + BLOCK).contains(&AT) {
            let time = (AT - pos) as u32;
            if release {
                events.push(Event::note(false, 57, 0.0, time, 0, 0));
            }
            events.extend(message.map(|mut m| {
                m.set_u32(4, time); // the header's time
                m
            }));
        }
        let (ok, l, _) = g.block(BLOCK, &events);
        assert!(ok, "render");
        out.extend(l);
    }
    Ok(out)
}
/// How bright the second half is: the energy of the sample-to-sample differences against the energy.
fn brightness(x: &[f32]) -> f64 {
    let (mut diff, mut energy) = (0.0, 0.0);
    for i in x.len() / 2 + 1..x.len() {
        diff += f64::from(x[i] - x[i - 1]).powi(2);
        energy += f64::from(x[i]).powi(2);
    }
    if energy > 0.0 { diff / energy } else { 0.0 }
}

#[test]
fn aftertouch_opens_the_voices_it_addresses() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-pressure")?;
    place("", 0);
    let keys = [45, 57];
    let go = |m: Option<Event>, amount: Option<f64>| render(&synth, &keys, m, amount.map(|a| (3, a)), false);
    let none = go(None, None)?;
    let poly = go(Some(Event::pressure(0, 0, 0, 57, 127)), None)?;
    let other = go(Some(Event::pressure(0, 0, 0, 60, 127)), None)?;
    let channel = go(Some(Event::pressure(0, 0, 0, -1, 127)), None)?;
    let off = go(Some(Event::pressure(0, 0, 0, -1, 127)), Some(0.0))?;
    let again = go(Some(Event::pressure(0, 0, 0, 57, 127)), None)?;
    assert!(brightness(&poly) > brightness(&none) * 1.5, "polyphonic aftertouch on a held key opens the filter");
    assert!(other == none, "polyphonic aftertouch on a key that is not held changes nothing");
    assert!(brightness(&channel) > brightness(&poly), "channel aftertouch opens both voices, more than one");
    assert!(off == none, "with the Pressure amount at 0, pressure changes nothing");
    assert!(again == poly, "the same input renders the same output");
    assert!(poly[..AT] == none[..AT], "nothing changes before the pressure arrives");
    assert!(poly[AT + 64] != none[AT + 64], "the change starts at the pressure's sample");
    Ok(())
}

/// The periods (in samples) between rising zero crossings from 0.3 s, interpolated.
fn periods(x: &[f32]) -> Vec<f64> {
    let crossings: Vec<f64> = (RATE as usize * 3 / 10..x.len()).filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0).map(|i| i as f64 - 1.0 + f64::from(x[i - 1]) / f64::from(x[i - 1] - x[i])).collect();
    crossings.windows(2).map(|w| w[1] - w[0]).collect()
}
fn frequency(x: &[f32]) -> f64 {
    let p = periods(x);
    if p.is_empty() { 0.0 } else { RATE * p.len() as f64 / p.iter().sum::<f64>() }
}
/// How far the period swings: the longest over the shortest.
fn swing(x: &[f32]) -> f64 {
    let p = periods(x);
    if p.is_empty() { 0.0 } else { p.iter().cloned().fold(f64::MIN, f64::max) / p.iter().cloned().fold(f64::MAX, f64::min) }
}

#[test]
fn pitch_bend_and_the_mod_wheel_reach_the_synth() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-wheels")?;
    place("", 0);
    let (bend_range, wheel, attack, sustain) = (9, 10, 11, 13);
    let go = |m: Option<[u8; 3]>, param: Option<(u32, f64)>, release: bool| render(&synth, &[57], m.map(|m| Event::midi(m[0], m[1], m[2], 0)), param, release);
    let none = go(None, None, false)?;
    let up = go(Some([0xE0, 0x7F, 0x7F]), None, false)?;
    let down = go(Some([0xE0, 0, 0]), None, false)?;
    let octave = go(Some([0xE0, 0x7F, 0x7F]), Some((bend_range, 12.0)), false)?;
    let freed = go(Some([0xE0, 0x7F, 0x7F]), None, true)?;
    let on = go(Some([0xB0, 1, 127]), None, false)?;
    let zero = go(Some([0xB0, 1, 0]), None, false)?;
    let off = go(Some([0xB0, 1, 127]), Some((wheel, 1.0)), false)?;
    let near = |f: f64, semitones: f64, within: f64| (f / (220.0 * 2f64.powf(semitones / 12.0)) - 1.0).abs() < within;
    assert!(near(frequency(&none), 0.0, 0.002), "the unbent note is 220 Hz: {}", frequency(&none));
    assert!(near(frequency(&up), 2.0, 0.002), "full bend up is two semitones up: {}", frequency(&up));
    assert!(near(frequency(&down), -2.0, 0.002), "full bend down is two semitones down: {}", frequency(&down));
    assert!(near(frequency(&octave), 12.0, 0.002), "with the Pitch bend range at 12, an octave up: {}", frequency(&octave));
    // As a released voice fades its filter closes, which delays its crossings a little more each period.
    assert!(near(frequency(&freed), 2.0, 0.01), "bend moves a released voice too: {}", frequency(&freed));
    // 50 cents either side swings the period by about 6 %.
    assert!(swing(&on) > 1.04, "the mod wheel at full adds vibrato: {}", swing(&on));
    assert!(swing(&none) < 1.002 && swing(&zero) < 1.002, "no vibrato without the wheel");
    assert!(swing(&off) < 1.002, "no vibrato with the Mod wheel parameter Off");
    let peak = |x: &[f32], from: f64, to: f64| x[(RATE * from) as usize..((RATE * to) as usize).min(x.len())].iter().fold(0f32, |p, v| p.max(v.abs()));
    let slow = go(None, Some((attack, 1.0)), false)?;
    let held = go(None, Some((sustain, 1.0)), false)?;
    assert!(peak(&slow, 0.0, 0.05) < peak(&none, 0.0, 0.05) / 4.0, "a 1 s attack is quiet in its first 50 ms");
    assert!(peak(&held, 0.4, 0.5) > peak(&none, 0.4, 0.5) * 1.5, "full sustain stays louder than the default 35%");
    Ok(())
}

#[test]
fn the_bend_range_and_wheel_target_are_saved_and_old_states_are_refused() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("graph-wheels-state")?;
    place("", 0);
    let (bend_range, wheel, attack, sustain) = (9, 10, 11, 13);
    let (mut one, mut two) = (GraphRig::new(RATE, BLOCK as u32)?, GraphRig::new(RATE, BLOCK as u32)?);
    let (saved, restored) = (one.plug(&synth, "", &[])?, two.plug(&synth, "", &[])?);
    let (saved, restored) = (one.host(saved), two.host(restored));
    let dir = home.path("state");
    saved.set_parameter(bend_range, 7.0);
    saved.set_parameter(wheel, 1.0);
    saved.save_state(&dir).map_err(|f| f.message)?;
    restored.load_state(&dir).map_err(|f| f.message)?;
    assert!(restored.parameter_value(bend_range) == 7.0 && restored.parameter_value(wheel) == 1.0, "the bend range and wheel target are saved");
    // The format is replaced, not read in its old form: a version 1 state, or a sound missing values, is refused.
    let state = |version: &str, values: &str| -> bool {
        let text = format!("{version}\n1 \"Default\"{values}\n0\n0\n0\n0\n0\n0\n0\n0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n");
        std::fs::write(std::path::Path::new(&dir).join("state.clap"), text).expect("the state file is written");
        restored.load_state(&dir).is_ok()
    };
    assert!(state("oscairn-synth-2", " 0.5 1 0.5 0 7 0 0 0 4 1 0.5 1 0.5 0.3") && restored.parameter_value(bend_range) == 4.0 && restored.parameter_value(attack) == 0.5, "a version 2 state loads");
    assert!(
        state("oscairn-synth-2", " 0.5 1 0.5 0 7 0 0 0 4 1") && restored.parameter_value(bend_range) == 4.0 && restored.parameter_value(attack) == 0.002 && restored.parameter_value(sustain) == 0.35,
        "a sound saved before the envelope's parameters loads with the envelope it had"
    );
    assert!(!state("oscairn-synth-1", " 0.5 1 0.5 0 7 0 0 0"), "a version 1 state is refused");
    assert!(!state("oscairn-synth-2", " 0.5 1 0.5 0 7 0 0 0"), "a sound with eight values is refused");
    Ok(())
}

// host_policy.cpp: what the host lets through to the Basic Synth, 256-frame blocks.
#[test]
fn a_late_event_is_dropped_alone_and_events_beyond_a_block_wait_for_the_next() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-host-policy")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 256)?;
    let node = g.plug(&synth, "", &[])?;
    let host = g.host(node);
    // A valid note-on, then an event whose time is past the end of the block.
    assert!(g.block(256, &[Event::note(true, 57, 1.0, 0, 0, 0), Event::note(true, 60, 1.0, 300, 0, 0)]).0);
    assert_eq!(host.statistics().dropped_events, 1, "the late event is dropped and counted");
    // The first note is still sounding in the next block: no reset happened.
    let (_, l, _) = g.block(256, &[]);
    assert!(l.iter().fold(0f32, |p, v| p.max(v.abs())) >= 0.01, "the valid note was cut: the plugin was reset");
    // More queued events than one block takes wait for the next block instead of being dropped.
    let before = host.statistics().dropped_events;
    for i in 0..600 {
        assert!(host.send_event(&Event::note(false, 40 + i % 40, 0.0, 0, 0, 0)), "enqueue");
    }
    assert!(g.block(256, &[]).0 && g.block(256, &[]).0);
    assert_eq!(host.statistics().dropped_events, before, "queued events beyond one block were dropped");
    Ok(())
}

#[test]
fn clap_note_ids_and_raw_midi_release_as_the_host_pairs_them() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-host-policy-ids")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 256)?;
    let node = g.plug(&synth, "", &[])?;
    let host = g.host(node);
    let with_id = |on: bool, key: i16, velocity: f64, id: i32| {
        let mut e = Event::note(on, key, velocity, 0, 0, 0);
        e.set_i32(16, id);
        e
    };
    let voices = || host.sound_contexts()[0].active_voices;
    // Two CLAP voices on one key (note ids 101 and 102); a wildcard release ends both.
    assert!(g.block(256, &[with_id(true, 60, 1.0, 101), with_id(true, 60, 1.0, 102)]).0);
    assert_eq!(voices(), 2, "two CLAP voices on the same key");
    assert!(g.block(256, &[Event::note(false, 60, 0.0, 0, 0, 0)]).0);
    (0..240).for_each(|_| assert!(g.block(256, &[]).0));
    assert_eq!(voices(), 0, "a wildcard id releases both CLAP voices");
    // A CLAP note-on of zero velocity remains a note-on.
    assert!(g.block(256, &[Event::note(true, 60, 0.0, 0, 0, 0)]).0);
    assert_eq!(voices(), 1, "a zero velocity CLAP note-on remains a note-on");
    // Raw MIDI releases only the oldest press.
    host.reset();
    g.block(256, &[Event::midi(0x90, 60, 127, 0), Event::midi(0x90, 60, 127, 0)]);
    g.block(256, &[Event::midi(0x80, 60, 0, 0)]);
    (0..240).for_each(|_| assert!(g.block(256, &[]).0));
    assert_eq!(voices(), 1, "raw MIDI releases just the oldest press");
    Ok(())
}
