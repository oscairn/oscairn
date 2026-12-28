// SPDX-License-Identifier: MIT
//! The ready-made note handling (`notes`), through an instrument whose every voice outputs its gain, 1 at full, and
//! whose release ends at once: the output is the number of voices sounding.
use oscairn_plugin::clap_sys::process::CLAP_PROCESS_SLEEP;
use oscairn_plugin::notes::{self, Notes};
use oscairn_plugin::testing::{Harness, Send};
use oscairn_plugin::*;

const VOICES: usize = 4;

#[derive(Clone, Copy)]
struct Voice {
    released: bool,
}

impl notes::Voice for Voice {
    fn start(&mut self, _note: Note, _velocity: f64) {}
    fn release(&mut self) {
        assert!(!self.released, "released twice");
        self.released = true;
    }
}

pub struct Dc {
    notes: Notes<Voice, VOICES>,
}

impl Plugin for Dc {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.notes", name: c"Notes", features: &[c"instrument"], ..Descriptor::DEFAULT };
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::MONO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];

    fn new(_host: Host) -> Self {
        Dc { notes: Notes::new(Voice { released: false }) }
    }
    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.notes.set_sample_rate(rate);
    }
    fn reset(&mut self) {
        self.notes.reset();
    }
    fn event(&mut self, event: &Event, block: &mut Block) {
        assert!(self.notes.event(event, block), "a note event the module left: {event:?}");
    }
    fn render(&mut self, block: &mut Block) {
        for i in 0..VOICES {
            if self.notes.slots()[i].voice.released {
                self.notes.finish(i, 0, block);
            }
        }
        let frames = block.frames();
        if let Some([out]) = block.outputs::<1>(0) {
            for (_, s) in self.notes.active() {
                for (i, x) in out.iter_mut().enumerate().take(frames) {
                    *x += s.gain(i as u32) as f32;
                }
            }
        }
        self.notes.advance(block);
    }
    fn status(&self, _input_silent: bool) -> Status {
        if self.notes.count() == 0 {
            Status::Sleep
        } else {
            Status::Continue
        }
    }
}

oscairn_plugin::entry!(Dc);

fn harness() -> Harness {
    Harness::new(&clap_entry, c"test.notes", 48000.0, 256).unwrap()
}

/// The voices sounding at the block's end, and the keys of the notes it ended.
fn run(h: &mut Harness, events: &[Send]) -> (f32, Vec<i16>) {
    let mut out = vec![vec![0.0; 256]];
    let (_, ended) = h.process(&mut [], &mut out, events);
    (out[0][255], ended.iter().map(|e| e.key).collect())
}

const fn cc(control: u8, value: u8) -> Send {
    Send::Midi { time: 0, data: [0xb0, control, value] }
}

#[test]
fn the_sustain_pedal_holds_a_released_key_until_it_is_lifted() {
    let mut h = harness();
    run(&mut h, &[Send::NoteOn { time: 0, id: 1, key: 60, velocity: 1.0 }, cc(64, 127)]);
    assert_eq!(run(&mut h, &[Send::NoteOff { time: 0, id: 1, key: 60 }]), (1.0, vec![]), "held by the pedal");
    assert_eq!(run(&mut h, &[cc(64, 0)]), (0.0, vec![60]), "lifted: released and ended");
    // With the pedal up, a note off releases at once.
    run(&mut h, &[Send::NoteOn { time: 0, id: 2, key: 62, velocity: 1.0 }]);
    assert_eq!(run(&mut h, &[Send::NoteOff { time: 0, id: 2, key: 62 }]), (0.0, vec![62]));
}

#[test]
fn a_midi_note_off_releases_the_oldest_of_its_key_and_a_clap_one_every_one() {
    let mut h = harness();
    let on = Send::Midi { time: 0, data: [0x90, 60, 100] };
    run(&mut h, &[on, on]);
    assert_eq!(run(&mut h, &[Send::Midi { time: 0, data: [0x80, 60, 0] }]), (1.0, vec![60]), "one of the two");
    run(&mut h, &[on]);
    assert_eq!(run(&mut h, &[Send::NoteOff { time: 0, id: -1, key: 60 }]), (0.0, vec![60, 60]), "both");
}

#[test]
fn all_notes_off_releases_pedaled_voices_and_all_sound_off_chokes() {
    let mut h = harness();
    run(&mut h, &[Send::NoteOn { time: 0, id: 1, key: 60, velocity: 1.0 }, cc(64, 127), Send::NoteOff { time: 0, id: 1, key: 60 }]);
    run(&mut h, &[Send::NoteOn { time: 0, id: 2, key: 64, velocity: 1.0 }]);
    assert_eq!(run(&mut h, &[cc(123, 0)]), (0.0, vec![60, 64]), "the pedaled voice and the held one");
    run(&mut h, &[Send::NoteOn { time: 0, id: 3, key: 67, velocity: 1.0 }]);
    let mut out = vec![vec![0.0; 256]];
    let (status, ended) = h.process(&mut [], &mut out, &[cc(120, 0)]);
    assert_eq!((ended.len(), ended[0].time), (1, 143), "3 ms at 48 kHz, ended where it reached silence");
    assert_eq!(status, CLAP_PROCESS_SLEEP);
    assert!(out[0][0] > 0.99 && out[0][72] > 0.4 && out[0][72] < 0.6 && out[0][144] == 0.0, "a fade, not a cut");
}

#[test]
fn a_full_pool_cuts_the_oldest_voice_and_says_so() {
    let mut h = harness();
    let notes: Vec<Send> = (0..5).map(|i| Send::NoteOn { time: i * 10, id: i as i32, key: 60 + i as i16, velocity: 1.0 }).collect();
    let mut out = vec![vec![0.0; 256]];
    let (_, ended) = h.process(&mut [], &mut out, &notes);
    assert_eq!(ended.iter().map(|e| (e.time, e.key)).collect::<Vec<_>>(), [(40, 60)]);
    assert_eq!(out[0][255], 4.0);
}

#[test]
fn a_fading_voice_is_cut_before_the_oldest() {
    let mut h = harness();
    let notes: Vec<Send> = (0..4).map(|i| Send::NoteOn { time: 0, id: i, key: 60 + i as i16, velocity: 1.0 }).collect();
    run(&mut h, &notes);
    let (_, ended) = run(&mut h, &[Send::Choke { time: 0, id: 2, key: 62 }, Send::NoteOn { time: 10, id: 9, key: 72, velocity: 1.0 }]);
    assert_eq!(ended, [62]);
}

#[test]
fn the_volume_expression_scales_the_gain_held_to_0_to_4() {
    let mut h = harness();
    run(&mut h, &[Send::NoteOn { time: 0, id: 1, key: 60, velocity: 1.0 }]);
    assert_eq!(run(&mut h, &[Send::Volume { time: 0, id: 1, key: 60, value: 0.25 }]).0, 0.25);
    assert_eq!(run(&mut h, &[Send::Volume { time: 0, id: 1, key: 60, value: 9.0 }]).0, 4.0);
}

#[test]
fn a_reset_frees_every_voice_and_lifts_the_pedal() {
    let mut h = harness();
    run(&mut h, &[Send::NoteOn { time: 0, id: 1, key: 60, velocity: 1.0 }, cc(64, 127)]);
    let p = h.plugin();
    // SAFETY: CLAP's reset, between blocks.
    unsafe { p.reset.unwrap()(p) };
    assert_eq!(run(&mut h, &[]), (0.0, vec![]), "no NOTE_END after a reset");
    run(&mut h, &[Send::NoteOn { time: 0, id: 2, key: 62, velocity: 1.0 }]);
    assert_eq!(run(&mut h, &[Send::NoteOff { time: 0, id: 2, key: 62 }]), (0.0, vec![62]), "the pedal is up");
}
