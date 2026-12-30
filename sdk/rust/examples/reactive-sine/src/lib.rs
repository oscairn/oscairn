// SPDX-License-Identifier: MIT
//! The SDK's reference instrument with a custom reactive UI (RFC 0048 step 14): sixteen sine voices with an attack
//! and release, and a UI channel that sends the active voices' state to the custom UI for reactive display. The DSP
//! is the same as the `sine` example; the addition is `UI_CHANNELS`, `GUI` and a `MainThread` that opens the UI
//! module as the editor in another host.
use oscairn_plugin::gui;
use oscairn_plugin::notes::{self, Notes};
use oscairn_plugin::sys::oscairn_field::{OSCAIRN_FIELD_ATTACK, OSCAIRN_FIELD_RELEASE};
use oscairn_plugin::sys::oscairn_role::{OSCAIRN_ROLE_ATTACK, OSCAIRN_ROLE_LEVEL, OSCAIRN_ROLE_RELEASE};
use oscairn_plugin::{AudioPort, Block, Descriptor, Event, Host, MainThread, Note, NotePort, Param, Plugin, Status, UiChannel, VoiceContext, VoiceNote};
use std::sync::Arc;

const LEVEL: u32 = 1;
const ATTACK: u32 = 2;
const RELEASE: u32 = 3;
const VOICES: usize = 16;
const ENVELOPE: u32 = 1;
const LEVEL_CHANNEL: u32 = 1;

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

pub struct ReactiveSine {
    notes: Notes<Voice, VOICES>,
    rate: f32,
    limit: u32,
    host: Host,
}

impl ReactiveSine {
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

struct Main;

impl MainThread for Main {
    fn editor(&self, _floating: bool, controls: gui::Controls) -> Option<Box<dyn gui::Editor>> {
        let program = oscairn_plugin::plugin_path()?.parent()?.join(format!("oscairn-example-reactive-sine-ui{}", std::env::consts::EXE_SUFFIX));
        Some(Box::new(gui::Module::new(program, controls).with_size(480, 380)))
    }
}

impl Plugin for ReactiveSine {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.example.reactive-sine",
        name: c"Example Reactive Sine",
        vendor: c"Oscairn",
        version: c"0.1.0",
        description: c"The Rust SDK's example instrument with a custom reactive UI",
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
    const UI_CHANNELS: &'static [UiChannel] = &[UiChannel {
        id: LEVEL_CHANNEL,
        name: "level",
        to_plugin: false,
        queue: false,
        floats: true,
        max_size: 4,
        max_rate: 60,
    }];
    const GUI: gui::Gui = gui::Gui { embedded: false, floating: true };

    fn accepts_rate(rate: f64) -> bool {
        (1.0..=2_000_000.0).contains(&rate)
    }

    fn new(host: Host) -> Self {
        ReactiveSine { notes: Notes::new(FRESH), rate: 48000.0, limit: 0, host }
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
                    let gain = s.gain(i as u32) as f32;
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

        if self.host.ui_is_open(LEVEL_CHANNEL) {
            let mut peak = 0f32;
            let Some([left, _]) = block.outputs::<2>(0) else { return };
            for &x in left.iter() {
                let a = x.abs();
                if a > peak {
                    peak = a;
                }
            }
            self.host.ui_write_floats(LEVEL_CHANNEL, &[peak.min(1.0)]);
        }
    }

    fn status(&self, _input_silent: bool) -> Status {
        if self.notes.count() == 0 { Status::Sleep } else { Status::Continue }
    }

    fn main_thread(&self) -> Option<Arc<dyn MainThread>> {
        Some(Arc::new(Main))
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

oscairn_plugin::entry!(ReactiveSine);
