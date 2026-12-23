// SPDX-License-Identifier: AGPL-3.0-or-later
//! The step sequencer and the Delay played by themselves against the engine's transport, as core/engine/tests drove them:
//! sequencer_params, sequencer_timing, sequencer_tracks, midi_clock and delay_glide.
mod common;
use clap_sys::events::{clap_event_header, clap_event_note, clap_event_param_value, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE};
use common::{fixtures, ClapEvent, Direct, Res};
use oscairn_engine_core::transport::{ClockSource, Transport};
use std::collections::BTreeMap;

const RATE: f64 = 48000.0;
const PARAM_TARGET_SPACE: u16 = 1000;
const HAS_TIME_SIGNATURE: u32 = 1 << 3;
const IS_PLAYING: u32 = 1 << 4;
const CLAP_BEATTIME_FACTOR: i64 = 1 << 31;

/// plugins/step-sequencer/Parameters.h.
mod ids {
    pub const TRACKS: u32 = 2;
    pub const PATTERNS: u32 = 2;
    pub const STEPS: u32 = 16;
    pub const REQUESTED_PATTERN: u32 = 1;
    pub const ACTIVE_PATTERN: u32 = 2;
    pub const NOTE: u32 = 2;
    pub const PARAMETERS_PER_TRACK: u32 = 1 + 3 * STEPS;
    pub const PARAMETER_COUNT: u32 = 2 + 4 * TRACKS + PATTERNS * TRACKS * PARAMETERS_PER_TRACK;
    pub fn channel(track: u32) -> u32 {
        10 + track * 10
    }
    pub fn mute(track: u32) -> u32 {
        11 + track * 10
    }
    pub fn playhead(track: u32) -> u32 {
        12 + track * 10
    }
    pub fn lock_scope(track: u32) -> u32 {
        13 + track * 10
    }
    pub fn length(pattern: u32, track: u32) -> u32 {
        pattern * 10000 + track * 1000 + 50
    }
    pub fn step(pattern: u32, track: u32, kind: u32, index: u32) -> u32 {
        pattern * 10000 + track * 1000 + kind * 100 + index
    }
    pub fn parameter_id(mut index: u32) -> u32 {
        if index < 2 {
            return index + 1;
        }
        index -= 2;
        if index < 4 * TRACKS {
            return channel(index / 4) + index % 4;
        }
        index -= 4 * TRACKS;
        let (bank, member) = (index / PARAMETERS_PER_TRACK, index % PARAMETERS_PER_TRACK);
        if member == 0 { length(bank / TRACKS, bank % TRACKS) } else { step(bank / TRACKS, bank % TRACKS, (member - 1) / STEPS + 1, (member - 1) % STEPS) }
    }
}

fn parameter(id: u32, value: f64, time: u32) -> ClapEvent {
    let header = clap_event_header { size: size_of::<clap_event_param_value>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_PARAM_VALUE, flags: 0 };
    ClapEvent::from(&clap_event_param_value { header, param_id: id, cookie: std::ptr::null_mut(), note_id: -1, port_index: -1, channel: -1, key: -1, value })
}
fn at(mut e: ClapEvent, time: u32) -> ClapEvent {
    e.header_mut().time = time;
    e
}
fn is(e: &ClapEvent, kind: u16) -> bool {
    e.header().space_id == CLAP_CORE_EVENT_SPACE_ID && e.header().type_ == kind
}
fn value(d: &Direct, id: u32) -> f64 {
    d.0.parameter_value(id)
}
fn set(d: &Direct, id: u32, v: f64) -> bool {
    d.0.set_parameter(id, v)
}

// sequencer_params.cpp: at 120 BPM a step is 6000 samples; blocks of 256.
const BLOCK: i64 = 256;
const STEP: i64 = 6000;
/// Note-on keys by sample for `samples` samples; `events` are sent at absolute times.
fn play(d: &Direct, samples: i64, events: &[(i64, ClapEvent)]) -> Res<BTreeMap<i64, i16>> {
    let mut transport = Transport::new(RATE, 120.0);
    let mut ons = BTreeMap::new();
    let mut now = 0;
    while now < samples {
        let input: Vec<ClapEvent> = events.iter().filter(|(t, _)| (now..now + BLOCK).contains(t)).map(|(t, e)| at(*e, (t - now) as u32)).collect();
        let out = d.process(BLOCK as u32, &input, Some(&transport.current()))?;
        for e in out.iter().filter(|e| is(e, CLAP_EVENT_NOTE_ON)) {
            ons.insert(now + i64::from(e.header().time), e.get::<clap_event_note>().key);
        }
        transport.advance(BLOCK as u32);
        now += BLOCK;
    }
    Ok(ons)
}

#[test]
fn the_steps_are_parameters_and_an_edit_applies_from_its_exact_sample() -> Res {
    let Some([sequencer]) = fixtures(["OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    {
        let d = Direct::load(&sequencer, "", RATE, BLOCK as u32)?;
        assert_eq!(d.0.parameters(|p| p.len()), ids::PARAMETER_COUNT as usize, "206 parameters");
        assert!(value(&d, 100) == 1.0 && value(&d, 200) == 45.0 && value(&d, 300) == 0.8, "default values");
        set(&d, 101, 0.0); // step 2 off
        set(&d, 202, 70.0); // step 3 note
        let ons = play(&d, 4 * STEP, &[])?;
        assert_eq!(ons.get(&0), Some(&45), "step 1 plays its default note");
        assert!(!ons.contains_key(&STEP), "step 2 is off but played");
        assert_eq!(ons.get(&(2 * STEP)), Some(&70), "step 3 plays the edited note 70");
        assert!(value(&d, 101) == 0.0 && value(&d, 202) == 70.0, "edited values reported");
    }
    {
        let d = Direct::load(&sequencer, "", RATE, BLOCK as u32)?;
        // Step 2 (at 6000): note 72 one sample late, so the first pass plays the default; step 3 (at 12000): note 74 exactly at its sample.
        let ons = play(&d, 17 * STEP + 1, &[(STEP + 1, parameter(201, 72.0, 0)), (2 * STEP, parameter(202, 74.0, 0))])?;
        assert_eq!(ons.get(&STEP), Some(&57), "a change one sample after step 2 started does not affect it");
        assert_eq!(ons.get(&(2 * STEP)), Some(&74), "a change at step 3's sample applies to it");
        assert_eq!(ons.get(&(17 * STEP)), Some(&72), "step 2's change applies on the next pass");
    }
    Ok(())
}

// sequencer_timing.cpp: uneven blocks; every note-on at step * 6000 and its note-off half a step later.
#[test]
fn every_note_lands_on_its_exact_sample_in_uneven_blocks() -> Res {
    let Some([sequencer]) = fixtures(["OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    let d = Direct::load(&sequencer, "", RATE, 512)?;
    let mut transport = Transport::new(RATE, 120.0);
    let mut notes: Vec<(i64, bool)> = Vec::new();
    let end = (4.0 * RATE) as i64;
    let mut position = 0i64;
    let mut b = 0;
    while position < end {
        let frames = [37u32, 512, 1, 300, 129][b % 5];
        let out = d.process(frames, &[], Some(&transport.current()))?;
        for e in out.iter().filter(|e| is(e, CLAP_EVENT_NOTE_ON) || is(e, CLAP_EVENT_NOTE_OFF)) {
            let time = position + i64::from(e.header().time);
            if time < end {
                notes.push((time, is(e, CLAP_EVENT_NOTE_ON)));
            }
        }
        transport.advance(frames);
        position += i64::from(frames);
        b += 1;
    }
    let step = RATE * 60.0 / 120.0 / 4.0;
    let steps = (4.0 * RATE / step) as usize;
    assert_eq!(notes.len(), steps * 2, "a note-on and a note-off for each step");
    for k in 0..steps {
        let on = (k as f64 * step).round() as i64;
        let off = on + (0.5 * step).round() as i64;
        assert_eq!([notes[2 * k], notes[2 * k + 1]], [(on, true), (off, false)], "step {k}");
    }
    Ok(())
}

// sequencer_tracks.cpp
#[derive(PartialEq, Debug)]
struct Note {
    time: i64,
    on: bool,
    channel: i16,
    key: i16,
    id: i32,
}
fn render(sequencer: &str, block: i64, beats: i64) -> Res<Vec<Note>> {
    let d = Direct::load(sequencer, "", RATE, 512)?;
    assert!(set(&d, ids::mute(1), 0.0), "unmute second track");
    assert!(set(&d, ids::lock_scope(0), 1.0), "channel-scoped first-track locks");
    assert!(set(&d, ids::lock_scope(1), 0.0), "explicit global second-track locks");
    for p in 0..2 {
        for t in 0..2 {
            assert!(set(&d, ids::length(p, t), if p == 1 { if t == 1 { 4.0 } else { 2.0 } } else if t == 1 { 5.0 } else { 3.0 }), "length");
            for i in 0..16 {
                assert!(set(&d, ids::step(p, t, ids::NOTE, i), f64::from(40 + p * 20 + t * 10 + i)), "note");
            }
        }
    }
    let changes = [
        (1000, parameter(ids::step(1, 0, ids::NOTE, 0), 99.0, 0)), // editing B must not change A
        (7000, parameter(ids::mute(1), 1.0, 0)),
        (13000, parameter(ids::channel(0), 2.0, 0)),
        (17000, parameter(ids::mute(1), 0.0, 0)),
        (20000, parameter(ids::REQUESTED_PATTERN, 1.0, 0)),
        (30000, parameter(ids::REQUESTED_PATTERN, 0.0, 0)),
        (35000, parameter(ids::REQUESTED_PATTERN, 1.0, 0)),
    ];
    let mut result: Vec<Note> = Vec::new();
    let mut held: BTreeMap<i32, (i16, i16)> = BTreeMap::new();
    let mut transport = Transport::new(RATE, 120.0);
    let boundary = beats * 24000;
    let mut now = 0;
    while now < 2 * boundary {
        let frames = block.min(2 * boundary - now);
        let input: Vec<ClapEvent> = changes.iter().filter(|(t, _)| (now..now + frames).contains(t)).map(|(t, e)| at(*e, (t - now) as u32)).collect();
        let mut t = transport.current();
        t.flags |= HAS_TIME_SIGNATURE;
        t.tsig_num = beats as u16;
        t.tsig_denom = 4;
        t.bar_start = (now / boundary) * beats * CLAP_BEATTIME_FACTOR;
        let out = d.process(frames as u32, &input, Some(&t))?;
        for e in &out {
            let h = e.header();
            let time = now + i64::from(h.time);
            if h.space_id == PARAM_TARGET_SPACE {
                // oscairn_event_param_target_t: the lane's number at 16, the target's channel at 30.
                let (lane, channel) = (u32::from_ne_bytes(e.bytes[16..20].try_into().unwrap_or_default()), i16::from_ne_bytes(e.bytes[30..32].try_into().unwrap_or_default()));
                let expected = if lane == 1 { -1 } else if time < 13000 { 0 } else { 2 };
                assert_eq!(i64::from(channel), expected, "explicit channel/global lock scope");
                continue;
            }
            if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
                continue;
            }
            if h.type_ == CLAP_EVENT_PARAM_VALUE {
                let v = e.get::<clap_event_param_value>();
                if v.param_id == ids::ACTIVE_PATTERN && v.value == 1.0 {
                    assert_eq!(time, boundary, "pattern launches on the exact bar boundary");
                }
                continue;
            }
            if h.type_ != CLAP_EVENT_NOTE_ON && h.type_ != CLAP_EVENT_NOTE_OFF {
                continue;
            }
            let n = e.get::<clap_event_note>();
            let on = h.type_ == CLAP_EVENT_NOTE_ON;
            result.push(Note { time, on, channel: n.channel, key: n.key, id: n.note_id });
            if on {
                assert!(n.note_id >= 0 && !held.contains_key(&n.note_id), "distinct live note ids");
                held.insert(n.note_id, (n.channel, n.key));
                assert_eq!(time % 6000, 0, "exact step timing");
                let track = i64::from(n.channel == 1);
                assert_eq!(i64::from(n.channel), if track == 1 { 1 } else if time < 13000 { 0 } else { 2 }, "track channel");
                assert!(!(track == 1 && time == 12000), "the muted track did not play");
                let b = i64::from(time >= boundary);
                let phase = (time - b * boundary) / 6000;
                let step = phase % if b == 1 { if track == 1 { 4 } else { 2 } } else if track == 1 { 5 } else { 3 };
                let expected = if b == 1 && track == 0 && step == 0 { 99 } else { 40 + 20 * b + 10 * track + step };
                assert_eq!(i64::from(n.key), expected, "independent lengths, inactive edits and pattern reset");
            } else {
                assert_eq!(held.remove(&n.note_id), Some((n.channel, n.key)), "release preserves note identity and channel");
            }
        }
        transport.advance(frames as u32);
        now += frames;
    }
    assert!(held.is_empty(), "all notes released");
    assert_eq!(value(&d, ids::ACTIVE_PATTERN), 1.0, "playing pattern readback");
    let count = |time, channel| result.iter().filter(|n| n.time == time && !n.on && n.channel == channel).count();
    assert_eq!(count(7000, 1), 1, "mute releases immediately");
    assert_eq!(count(13000, 0), 1, "channel edit releases on the old channel");
    transport.set_playing(false);
    set(&d, ids::REQUESTED_PATTERN, 0.0);
    d.process(block as u32, &[], Some(&transport.current()))?;
    assert!(value(&d, ids::ACTIVE_PATTERN) == 0.0 && value(&d, ids::playhead(0)) == -1.0, "a stopped selection is immediate");
    Ok(result)
}

#[test]
fn two_tracks_with_their_own_lengths_channels_mutes_and_pattern_launches() -> Res {
    let Some([sequencer]) = fixtures(["OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    let mut seen = std::collections::BTreeSet::new();
    for i in 0..ids::PARAMETER_COUNT {
        assert!(seen.insert(ids::parameter_id(i)), "parameter ids are unique");
    }
    for beats in [3, 4] {
        assert!(render(&sequencer, 37, beats)? == render(&sequencer, 512, beats)?, "the event stream does not depend on the block size");
    }
    Ok(())
}

#[test]
fn tracks_on_one_channel_and_key_own_their_voices_apart() -> Res {
    let Some([sequencer]) = fixtures(["OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    let d = Direct::load(&sequencer, "", RATE, 512)?;
    set(&d, ids::mute(1), 0.0);
    set(&d, ids::channel(1), 0.0);
    for track in 0..2 {
        set(&d, ids::step(0, track, ids::NOTE, 0), 60.0);
    }
    let mut transport = Transport::new(RATE, 120.0);
    let out = d.process(512, &[], Some(&transport.current()))?;
    let voices: Vec<i32> = out.iter().filter(|e| is(e, CLAP_EVENT_NOTE_ON)).map(|e| e.get::<clap_event_note>().note_id).collect();
    assert!(voices.len() == 2 && voices[0] != voices[1], "same channel and key tracks have distinct ownership");
    transport.advance(512);
    let out = d.process(512, &[parameter(ids::mute(1), 1.0, 88)], Some(&transport.current()))?;
    let offs: Vec<_> = out.iter().filter(|e| is(e, CLAP_EVENT_NOTE_OFF)).collect();
    assert_eq!(offs.len(), 1, "one track release");
    let n = offs[0].get::<clap_event_note>();
    assert!(n.note_id == voices[1] && n.channel == 0 && n.key == 60 && n.header.time == 88, "mute releases only its own same-key voice");
    transport.set_playing(false);
    let out = d.process(512, &[], Some(&transport.current()))?;
    let offs: Vec<_> = out.iter().filter(|e| is(e, CLAP_EVENT_NOTE_OFF)).collect();
    assert_eq!(offs.len(), 1, "stop releases the remaining note once");
    assert_eq!(offs[0].get::<clap_event_note>().note_id, voices[0], "stop releases the remaining track");
    Ok(())
}

// midi_clock.cpp: a simulated clock at 140 BPM while the transport's own tempo is 120; 256-frame blocks.
#[test]
fn the_sequencer_follows_a_midi_clock_and_stops_with_it() -> Res {
    let Some([sequencer]) = fixtures(["OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    const BLOCK: i64 = 256;
    let (clock_bpm, start_time, first_pulse, last_pulse) = (140.0, 4000i64, 4800i64, 24 * 8);
    let interval = RATE * 60.0 / (clock_bpm * 24.0);
    let pulse_time = |n: i64| first_pulse + (n as f64 * interval).round() as i64;
    let stop_time = pulse_time(last_pulse) + 1;
    let d = Direct::load(&sequencer, "", RATE, BLOCK as u32)?;
    let mut transport = Transport::new(RATE, 120.0);
    transport.set_clock_source(ClockSource::MidiClock);

    // Duplicate, repeated and backward clock timestamps keep the fallback tempo and position; the clock recovers after.
    let mut duplicates = Transport::new(RATE, 120.0);
    duplicates.set_clock_source(ClockSource::MidiClock);
    duplicates.midi_clock(0xfa, 0, 0);
    duplicates.midi_clock(0xf8, 1000, 0);
    for _ in 0..40 {
        duplicates.midi_clock(0xf8, 1000, 0);
        duplicates.midi_clock(0xf8, 999, 0);
    }
    assert_eq!(duplicates.tempo(), 120.0, "duplicate initial clocks preserve the finite fallback tempo");
    duplicates.midi_clock(0xf8, 2000, 0);
    let before = duplicates.current().song_pos_beats;
    duplicates.midi_clock(0xf8, 2000, 0);
    duplicates.midi_clock(0xf8, 1500, 0);
    assert!(duplicates.tempo() == 120.0 && duplicates.current().song_pos_beats == before, "duplicate and backwards clocks preserve tempo and position");
    duplicates.midi_clock(0xf8, 3000, 0);
    assert_eq!(duplicates.tempo(), 120.0, "the clock recovers after rejected timestamps");

    let mut note_ons: Vec<i64> = Vec::new();
    let (mut settled, mut next_pulse, mut started, mut stopped, mut playing_after_stop) = (0.0, 0i64, false, false, false);
    let mut now = 0;
    while now < pulse_time(last_pulse) + 4 * BLOCK {
        let t = transport.current();
        playing_after_stop |= stopped && t.flags & IS_PLAYING != 0;
        if next_pulse > 48 {
            settled = t.tempo; // after two beats
        }
        let out = d.process(BLOCK as u32, &[], Some(&t))?;
        note_ons.extend(out.iter().filter(|e| is(e, CLAP_EVENT_NOTE_ON)).map(|e| now + i64::from(e.header().time)));
        // The clock messages that fell in this block, in order.
        let end = now + BLOCK;
        loop {
            let pulse = if next_pulse <= last_pulse { pulse_time(next_pulse) } else { i64::MAX };
            let start = if started { i64::MAX } else { start_time };
            let stop = if stopped { i64::MAX } else { stop_time };
            let time = pulse.min(start).min(stop);
            if time >= end {
                break;
            }
            if time == start {
                transport.midi_clock(0xFA, time, 0);
                started = true;
            } else if time == pulse {
                transport.midi_clock(0xF8, time, 0);
                next_pulse += 1;
            } else {
                transport.midi_clock(0xFC, time, 0);
                stopped = true;
            }
        }
        transport.advance(BLOCK as u32);
        now += BLOCK;
    }
    assert!((settled - clock_bpm).abs() <= 0.1, "tempo estimate {settled}, expected {clock_bpm}");
    let steps = (last_pulse / 6) as usize; // steps that start before the stop
    assert!(note_ons.len() >= steps, "{} note-ons, expected at least {steps}", note_ons.len());
    assert!(note_ons[0] >= pulse_time(0) && note_ons[0] <= pulse_time(0) + BLOCK, "the first step starts in the block after the first pulse");
    for k in 1..steps {
        let error = note_ons[k] - pulse_time(k as i64 * 6);
        assert!(error.abs() <= 2, "step {k} at {}, its pulse is at {}", note_ons[k], pulse_time(k as i64 * 6));
    }
    assert!(note_ons.iter().all(|on| *on <= stop_time + BLOCK), "a note started after stop");
    assert!(!playing_after_stop, "the transport kept playing after stop");
    Ok(())
}

// delay_glide.cpp: a 5 Hz sine through the Delay for two seconds at 120 BPM, then the tempo jumps to 150.
#[test]
fn the_delay_does_not_click_when_the_tempo_changes() -> Res {
    let Some([delay]) = fixtures(["OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    const BLOCK: usize = 256;
    let d = Direct::load(&delay, "", RATE, BLOCK as u32)?;
    let mut transport = Transport::new(RATE, 120.0);
    let (change, end) = (2 * RATE as i64, 4 * RATE as i64);
    let (mut last, mut before, mut after) = (0f32, 0f32, 0f32);
    let mut n = 0i64;
    while n < end {
        if n == change - change % BLOCK as i64 {
            transport.set_tempo(150.0);
        }
        let sine: Vec<f32> = (0..BLOCK).map(|i| 0.5 * (2.0 * std::f64::consts::PI * 5.0 * (n + i as i64) as f64 / RATE).sin() as f32).collect();
        let mut outputs = vec![vec![0f32; BLOCK]; 2];
        d.process_audio(BLOCK as u32, &[sine.clone(), sine], &mut outputs, &[], Some(&transport.current()))?;
        for (i, v) in outputs[0].iter().enumerate() {
            let step = (v - last).abs();
            last = *v;
            if n + i as i64 >= 1 {
                let side = if n + (i as i64) < change { &mut before } else { &mut after };
                *side = side.max(step);
            }
        }
        transport.advance(BLOCK as u32);
        n += BLOCK as i64;
    }
    assert!(before > 0.0 && after <= 4.0 * before, "largest step {after} after the tempo change, {before} before");
    Ok(())
}
