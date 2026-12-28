// SPDX-License-Identifier: MIT
//! The SDK's example instrument: sixteen sine voices with an attack and release on the SDK's ready-made note handling
//! (`notes`: notes in both dialects, the sustain pedal, a NOTE_END for every note it ends, chokes faded over 3 ms, the
//! volume expression honored), and the voice budget's draft 1 (it gives up its oldest voices past the host's limit
//! and reports what it plays). Asleep with no voice sounding.
use oscairn_plugin::notes::{self, Notes};
use oscairn_plugin::sys::oscairn_field::{OSCAIRN_FIELD_ATTACK, OSCAIRN_FIELD_RELEASE};
use oscairn_plugin::sys::oscairn_role::{OSCAIRN_ROLE_ATTACK, OSCAIRN_ROLE_LEVEL, OSCAIRN_ROLE_RELEASE};
use oscairn_plugin::{AudioPort, Block, Descriptor, Event, Host, Note, NotePort, Param, Plugin, Status, VoiceContext, VoiceNote};

const LEVEL: u32 = 1;
const ATTACK: u32 = 2;
const RELEASE: u32 = 3;
const VOICES: usize = 16;
const ENVELOPE: u32 = 1; // the rich view the attack and release make

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Attack,
    Held,
    Release,
}

#[derive(Clone, Copy)]
struct Voice {
    stage: Stage,
    phase: f32,
    frequency: f32,
    envelope: f32,
}

impl notes::Voice for Voice {
    fn start(&mut self, note: Note, _velocity: f64) {
        self.frequency = 440.0 * 2f32.powf((f32::from(note.key) - 69.0) / 12.0);
    }
    fn release(&mut self) {
        self.stage = Stage::Release;
    }
}

const FRESH: Voice = Voice { stage: Stage::Attack, phase: 0.0, frequency: 0.0, envelope: 0.0 };

pub struct Sine {
    notes: Notes<Voice, VOICES>,
    rate: f32,
    limit: u32, // the voice budget's instance limit; 0: none
}

impl Sine {
    /// Gives up voices, faded, until at most `keep` sound unfaded: released ones first, then the oldest.
    fn give_up(&mut self, keep: u32) {
        while self.notes.sounding() > keep {
            let slots = self.notes.slots();
            let victim =
                (0..VOICES).filter(|&i| slots[i].active() && !slots[i].ending()).min_by_key(|&i| (slots[i].voice.stage != Stage::Release, slots[i].started()));
            let Some(i) = victim else { return };
            self.notes.fade_out(i);
        }
    }
}

impl Plugin for Sine {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.example.sine",
        name: c"Example Sine",
        vendor: c"Oscairn",
        version: c"0.2.0",
        description: c"The Rust SDK's example instrument",
        features: &[c"instrument", c"synthesizer", c"stereo"],
        ..Descriptor::DEFAULT
    };
    const PARAMS: &'static [Param] = &[
        Param::new(LEVEL, "Level", -60.0, 0.0, -12.0).module("Output").unit("dB").role(OSCAIRN_ROLE_LEVEL).priority(1),
        Param::new(ATTACK, "Attack", 0.001, 2.0, 0.005).module("Envelope").unit("s").role(OSCAIRN_ROLE_ATTACK).priority(2).view(
            ENVELOPE,
            OSCAIRN_FIELD_ATTACK,
            0,
        ),
        Param::new(RELEASE, "Release", 0.005, 5.0, 0.3).module("Envelope").unit("s").role(OSCAIRN_ROLE_RELEASE).priority(3).view(
            ENVELOPE,
            OSCAIRN_FIELD_RELEASE,
            0,
        ),
    ];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const VOICE_BUDGET: bool = true;
    const HONORS_VOLUME: bool = true;

    // Past the SDK's default 768 kHz: Steinberg's VST3 validator activates at 1,234,567.8 Hz, and nothing here is sized
    // by the rate.
    fn accepts_rate(rate: f64) -> bool {
        (1.0..=2_000_000.0).contains(&rate)
    }

    fn new(_host: Host) -> Self {
        Sine { notes: Notes::new(FRESH), rate: 48000.0, limit: 0 }
    }

    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.rate = rate as f32;
        self.notes.set_sample_rate(rate);
        self.reset();
    }

    fn reset(&mut self) {
        self.notes.reset();
    }

    fn event(&mut self, event: &Event, block: &mut Block) {
        if let Event::NoteOn { .. } = event {
            let keep = if self.limit == 0 { VOICES as u32 } else { self.limit.min(VOICES as u32) };
            self.give_up(keep - 1);
        }
        self.notes.event(event, block);
    }

    fn render(&mut self, block: &mut Block) {
        let level = 10f32.powf(block.param(LEVEL) as f32 / 20.0);
        let attack = 1.0 / (block.param(ATTACK) as f32 * self.rate);
        let release = 1.0 / (block.param(RELEASE) as f32 * self.rate);
        let frames = block.frames();
        let mut ended = [None; VOICES];
        {
            let Some([left, right]) = block.outputs::<2>(0) else { return };
            for (k, s) in self.notes.active() {
                let (increment, velocity) = (s.voice.frequency / self.rate, s.velocity as f32);
                for i in 0..frames {
                    let gain = s.gain(i as u32) as f32; // the volume expression and a choke's fade
                    let v = &mut s.voice;
                    match v.stage {
                        Stage::Attack => {
                            v.envelope += attack;
                            if v.envelope >= 1.0 {
                                v.envelope = 1.0;
                                v.stage = Stage::Held;
                            }
                        }
                        Stage::Held => {}
                        Stage::Release => {
                            v.envelope -= release;
                            if v.envelope <= 0.0 {
                                ended[k] = Some(i as u32);
                                break;
                            }
                        }
                    }
                    let x = (v.phase * std::f32::consts::TAU).sin() * v.envelope * velocity * gain * level;
                    v.phase = (v.phase + increment).fract();
                    left[i] += x;
                    right[i] += x;
                }
            }
        }
        for (k, at) in ended.iter().enumerate() {
            if let Some(at) = *at {
                self.notes.finish(k, at, block);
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

    fn set_voice_limits(&mut self, limit: u32, _contexts: &[VoiceContext]) {
        self.limit = limit;
        if limit > 0 {
            self.give_up(limit);
        }
    }

    fn active_voices(&self) -> (u32, f64) {
        (self.notes.count(), 0.0)
    }

    fn voice_notes(&self, out: &mut [VoiceNote]) -> usize {
        let mut n = 0;
        for (slot, s) in out.iter_mut().zip(self.notes.slots().iter().filter(|s| s.active())) {
            *slot = VoiceNote {
                note_id: s.note.id,
                port_index: s.note.port,
                channel: s.note.channel,
                key: s.note.key,
                voices: 1,
                loudness: (f64::from(s.voice.envelope) * s.velocity * s.gain(0)) as f32,
            };
            n += 1;
        }
        n
    }
}

oscairn_plugin::entry!(Sine);
