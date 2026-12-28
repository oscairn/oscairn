// SPDX-License-Identifier: MIT
//! The SDK's example instrument: sixteen sine voices with an attack and release, notes in both dialects, a NOTE_END
//! for every note it ends, chokes faded over 3 ms, the volume expression honored, and the voice budget's draft 1
//! (it gives up its oldest voices past the host's limit and reports what it plays). Asleep with no voice sounding.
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
    Free,
    Attack,
    Held,
    Release,
    Choke,
}

#[derive(Clone, Copy)]
struct Voice {
    stage: Stage,
    note: Note,
    serial: u64, // note-on order: the lowest is the oldest
    phase: f32,
    increment: f32,
    envelope: f32,
    velocity: f32,
    volume: f32, // CLAP_NOTE_EXPRESSION_VOLUME, linear
}

const FREE: Voice = Voice { stage: Stage::Free, note: Note::ANY, serial: 0, phase: 0.0, increment: 0.0, envelope: 0.0, velocity: 0.0, volume: 1.0 };

pub struct Sine {
    voices: [Voice; VOICES],
    serial: u64,
    rate: f32,
    limit: u32, // the voice budget's instance limit; 0: none
}

impl Sine {
    fn sounding(&self) -> impl Iterator<Item = &Voice> {
        self.voices.iter().filter(|v| v.stage != Stage::Free)
    }
    fn matches(v: &Voice, n: &Note) -> bool {
        v.stage != Stage::Free
            && if n.id >= 0 { v.note.id == n.id } else { (n.key < 0 || v.note.key == n.key) && (n.channel < 0 || v.note.channel == n.channel) }
    }
    /// Gives up voices, faded, until at most `keep` sound unfaded: released ones first, then the oldest.
    fn give_up(&mut self, keep: usize) {
        loop {
            let live = self.voices.iter().filter(|v| matches!(v.stage, Stage::Attack | Stage::Held | Stage::Release)).count();
            if live <= keep {
                return;
            }
            let victim = self
                .voices
                .iter_mut()
                .filter(|v| matches!(v.stage, Stage::Attack | Stage::Held | Stage::Release))
                .min_by_key(|v| (v.stage != Stage::Release, v.serial));
            if let Some(v) = victim {
                v.stage = Stage::Choke;
            }
        }
    }
}

impl Plugin for Sine {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.example.sine",
        name: c"Example Sine",
        vendor: c"Oscairn",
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
        Sine { voices: [FREE; VOICES], serial: 0, rate: 48000.0, limit: 0 }
    }

    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.rate = rate as f32;
        self.reset();
    }

    fn reset(&mut self) {
        self.voices = [FREE; VOICES];
        self.serial = 0;
    }

    fn event(&mut self, event: &Event, block: &mut Block) {
        match *event {
            Event::NoteOn { note, velocity } => {
                let keep = if self.limit == 0 { VOICES } else { (self.limit as usize).min(VOICES) };
                self.give_up(keep - 1);
                // A free voice, else the quietest fading one, ended now (and said so).
                let slot = match self.voices.iter().position(|v| v.stage == Stage::Free) {
                    Some(i) => i,
                    None => {
                        let i = (0..VOICES).min_by(|&a, &b| self.voices[a].envelope.total_cmp(&self.voices[b].envelope)).unwrap_or(0);
                        block.note_end(self.voices[i].note, 0);
                        i
                    }
                };
                self.serial += 1;
                let frequency = 440.0 * 2f32.powf((f32::from(note.key) - 69.0) / 12.0);
                self.voices[slot] =
                    Voice { stage: Stage::Attack, note, serial: self.serial, increment: frequency / self.rate, velocity: velocity as f32, ..FREE };
            }
            Event::NoteOff { note, .. } => {
                for v in self.voices.iter_mut().filter(|v| Self::matches(v, &note) && matches!(v.stage, Stage::Attack | Stage::Held)) {
                    v.stage = Stage::Release;
                }
            }
            Event::Choke(note) => {
                for v in self.voices.iter_mut().filter(|v| Self::matches(v, &note)) {
                    v.stage = Stage::Choke;
                }
            }
            Event::Expression { note, kind: oscairn_plugin::clap_sys::events::CLAP_NOTE_EXPRESSION_VOLUME, value } => {
                for v in self.voices.iter_mut().filter(|v| Self::matches(v, &note)) {
                    v.volume = value as f32;
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, block: &mut Block) {
        let level = 10f32.powf(block.param(LEVEL) as f32 / 20.0);
        let attack = 1.0 / (block.param(ATTACK) as f32 * self.rate);
        let release = 1.0 / (block.param(RELEASE) as f32 * self.rate);
        let choke = 1.0 / (0.003 * self.rate);
        let frames = block.frames();
        let mut ended = [None; VOICES];
        {
            let Some([left, right]) = block.outputs::<2>(0) else { return };
            for (k, v) in self.voices.iter_mut().enumerate().filter(|(_, v)| v.stage != Stage::Free) {
                for i in 0..frames {
                    match v.stage {
                        Stage::Attack => {
                            v.envelope += attack;
                            if v.envelope >= 1.0 {
                                v.envelope = 1.0;
                                v.stage = Stage::Held;
                            }
                        }
                        Stage::Held | Stage::Free => {}
                        Stage::Release | Stage::Choke => {
                            v.envelope -= if v.stage == Stage::Choke { choke } else { release };
                            if v.envelope <= 0.0 {
                                *v = Voice { note: v.note, ..FREE };
                                ended[k] = Some(i as u32);
                                break;
                            }
                        }
                    }
                    let s = (v.phase * std::f32::consts::TAU).sin() * v.envelope * v.velocity * v.volume * level;
                    v.phase = (v.phase + v.increment).fract();
                    left[i] += s;
                    right[i] += s;
                }
            }
        }
        for (k, at) in ended.iter().enumerate() {
            if let Some(at) = *at {
                block.note_end(self.voices[k].note, at);
            }
        }
    }

    fn status(&self, _input_silent: bool) -> Status {
        if self.sounding().next().is_none() {
            Status::Sleep
        } else {
            Status::Continue
        }
    }

    fn set_voice_limits(&mut self, limit: u32, _contexts: &[VoiceContext]) {
        self.limit = limit;
        if limit > 0 {
            self.give_up(limit as usize);
        }
    }

    fn active_voices(&self) -> (u32, f64) {
        (self.sounding().count() as u32, 0.0)
    }

    fn voice_notes(&self, out: &mut [VoiceNote]) -> usize {
        let mut n = 0;
        for (slot, v) in out.iter_mut().zip(self.sounding()) {
            *slot = VoiceNote {
                note_id: v.note.id,
                port_index: v.note.port,
                channel: v.note.channel,
                key: v.note.key,
                voices: 1,
                loudness: v.envelope * v.velocity * v.volume,
            };
            n += 1;
        }
        n
    }
}

oscairn_plugin::entry!(Sine);
