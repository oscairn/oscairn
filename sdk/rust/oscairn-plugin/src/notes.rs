// SPDX-License-Identifier: MIT
//! Ready-made note handling for an instrument's own pool of voices, the note side of the C++ Engine in
//! `sound-contexts-plugin.hpp` (its sound contexts are [`crate::contexts`]): which voice a note on takes, which a note
//! off, choke or expression reaches, the sustain pedal per channel, chokes faded over 3 ms, and a NOTE_END for every
//! voice that ends. It allocates nothing; all of it is for the audio thread.
//!
//! Keep a [`Notes`] beside the plugin's state, pass each [`crate::Event`] to [`Notes::event`] and call
//! [`Notes::advance`] after rendering each run. Render every [`Notes::active`] slot, multiplying its samples by
//! [`Slot::gain`], and call [`Notes::finish`] when a voice's release has died away. The voice itself (oscillators,
//! envelopes) is the plugin's [`Voice`]. With the voice budget, fade out [`crate::voices::victim`]'s choice with
//! [`Notes::fade_out`] before [`Notes::note_on`]; [`Slot`] has what a [`crate::voices::Candidate`] needs.
use crate::{Block, Event, Note};
use clap_sys::events::{CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_NOTE_EXPRESSION_VOLUME};

/// A plugin's voice: what it does when a note starts and when its key goes up.
pub trait Voice: Copy {
    /// A note starts this voice, from the template [`Notes::new`] was given; `velocity` is 0 to 1.
    fn start(&mut self, note: Note, velocity: f64);
    /// Its key is up and no pedal holds it: enter the release stage. Called once per note.
    fn release(&mut self);
}

/// A voice and the note it plays.
#[derive(Clone, Copy, Debug)]
pub struct Slot<V> {
    pub voice: V,
    /// The note that started it; its channel is 0 to 15 and its key 0 to 127.
    pub note: Note,
    pub velocity: f64,
    /// CLAP_NOTE_EXPRESSION_PRESSURE, or MIDI's key or channel pressure, 0 to 1.
    pub pressure: f64,
    /// CLAP_NOTE_EXPRESSION_VOLUME, linear, 0 to 4.
    pub volume: f64,
    active: bool,
    held: bool,
    pedaled: bool,
    choke_left: u32,
    choke_length: u32,
    started: u64,
}

impl<V> Slot<V> {
    /// It sounds (a voice not active is free).
    pub fn active(&self) -> bool {
        self.active
    }
    /// Its key is down.
    pub fn held(&self) -> bool {
        self.held
    }
    /// Its key is up and the sustain pedal holds it.
    pub fn pedaled(&self) -> bool {
        self.pedaled
    }
    /// Fading out after a choke or [`Notes::fade_out`]; it ends by itself.
    pub fn ending(&self) -> bool {
        self.choke_length != 0
    }
    /// Note-on order: larger is newer, unique to each note (a [`crate::voices::Candidate`]'s `age`).
    pub fn started(&self) -> u64 {
        self.started
    }
    /// The volume expression times the choke fade at `offset` samples into this run: multiply each sample by it.
    pub fn gain(&self, offset: u32) -> f64 {
        if self.choke_length == 0 {
            self.volume
        } else if self.choke_left > offset {
            self.volume * f64::from(self.choke_left - offset) / f64::from(self.choke_length)
        } else {
            0.0
        }
    }
}

/// `N` voices, the pedals and the controllers of 16 channels. Notes on port 0 only, as the C++ Engine's.
pub struct Notes<V, const N: usize> {
    slots: [Slot<V>; N],
    template: V,
    sustain: [bool; 16],
    bend: [f64; 16],
    mod_wheel: [f64; 16],
    started: u64,
    choke_frames: u32,
}

fn matches<V>(s: &Slot<V>, n: &Note) -> bool {
    s.active && (n.id < 0 || s.note.id == n.id) && (n.key < 0 || s.note.key == n.key) && (n.channel < 0 || s.note.channel == n.channel)
}

impl<V: Voice, const N: usize> Notes<V, N> {
    /// Every slot free; a starting voice is `template` before [`Voice::start`].
    pub fn new(template: V) -> Self {
        let slot = Slot {
            voice: template,
            note: Note::ANY,
            velocity: 0.0,
            pressure: 0.0,
            volume: 1.0,
            active: false,
            held: false,
            pedaled: false,
            choke_left: 0,
            choke_length: 0,
            started: 0,
        };
        Notes { slots: [slot; N], template, sustain: [false; 16], bend: [0.0; 16], mod_wheel: [0.0; 16], started: 0, choke_frames: 144 }
    }
    /// From `activate`: a choke fades over 3 ms at this rate.
    pub fn set_sample_rate(&mut self, rate: f64) {
        self.choke_frames = if rate > 0.0 && rate.is_finite() { ((rate * 0.003 + 0.5) as u32).max(1) } else { 144 };
    }
    /// Frees every voice without a NOTE_END (from `reset` or `activate`: the host forgets its notes too), and lifts
    /// the pedals and centers the controllers.
    pub fn reset(&mut self) {
        *self = Notes { choke_frames: self.choke_frames, ..Notes::new(self.template) };
    }
    pub fn slots(&self) -> &[Slot<V>; N] {
        &self.slots
    }
    pub fn slots_mut(&mut self) -> &mut [Slot<V>; N] {
        &mut self.slots
    }
    /// The sounding voices and their slot index.
    pub fn active(&mut self) -> impl Iterator<Item = (usize, &mut Slot<V>)> {
        self.slots.iter_mut().enumerate().filter(|(_, s)| s.active)
    }
    /// Voices sounding, fading ones included.
    pub fn count(&self) -> u32 {
        self.slots.iter().filter(|s| s.active).count() as u32
    }
    /// Voices sounding and not fading out: what a voice limit counts.
    pub fn sounding(&self) -> u32 {
        self.slots.iter().filter(|s| s.active && s.choke_length == 0).count() as u32
    }
    /// A channel's sustain pedal (CC 64) is down.
    pub fn sustain(&self, channel: usize) -> bool {
        self.sustain.get(channel).copied().unwrap_or(false)
    }
    /// A channel's pitch bend, -1 to 1 of the plugin's range.
    pub fn bend(&self, channel: usize) -> f64 {
        self.bend.get(channel).copied().unwrap_or(0.0)
    }
    /// A channel's mod wheel (CC 1), 0 to 1.
    pub fn mod_wheel(&self, channel: usize) -> f64 {
        self.mod_wheel.get(channel).copied().unwrap_or(0.0)
    }

    /// Handles a note on, note off, choke, the pressure and volume expressions, and the MIDI messages listed below;
    /// false for any other event, which is the plugin's. MIDI: key and channel pressure, pitch bend, CC 1, CC 64,
    /// CC 120 (all sound off: a choke) and CC 123 (all notes off), on port 0.
    pub fn event(&mut self, event: &Event, block: &mut Block) -> bool {
        match *event {
            Event::NoteOn { note, velocity } => {
                self.note_on(note, velocity, block);
                true
            }
            Event::NoteOff { note, midi, .. } => {
                self.note_off(note, midi);
                true
            }
            Event::Choke(note) => {
                self.choke(note);
                true
            }
            Event::Expression { note, kind, value } => self.expression(note, kind, value),
            Event::Midi { port, data } => self.midi(port, data),
            _ => false,
        }
    }

    /// Starts a voice: a free slot, else the one fading out furthest gone, else the oldest, ended now with a NOTE_END.
    /// None, and nothing done, for a note not on port 0 or without a channel and key.
    pub fn note_on(&mut self, note: Note, velocity: f64, block: &mut Block) -> Option<usize> {
        if note.port != 0 || !(0..16).contains(&note.channel) || !(0..128).contains(&note.key) {
            return None;
        }
        let free = self.slots.iter().position(|s| !s.active);
        let fading = || (0..N).filter(|&i| self.slots[i].choke_length != 0).min_by_key(|&i| self.slots[i].choke_left);
        let i = free.or_else(fading).or_else(|| (0..N).min_by_key(|&i| self.slots[i].started))?;
        self.finish(i, 0, block);
        self.started += 1;
        let s = &mut self.slots[i];
        *s = Slot {
            voice: self.template,
            note,
            velocity,
            pressure: 0.0,
            volume: 1.0,
            active: true,
            held: true,
            pedaled: false,
            choke_left: 0,
            choke_length: 0,
            started: self.started,
        };
        s.voice.start(note, velocity);
        Some(i)
    }

    /// Releases the held voices `note` names, or holds them for the pedal. A MIDI note off releases only the oldest
    /// held voice of its key and channel; one naming no key releases pedaled voices too.
    pub fn note_off(&mut self, note: Note, midi: bool) {
        if note.port > 0 {
            return;
        }
        if midi && note.id < 0 && note.key >= 0 && note.channel >= 0 {
            let oldest = (0..N).filter(|&i| matches(&self.slots[i], &note) && self.slots[i].held).min_by_key(|&i| self.slots[i].started);
            if let Some(i) = oldest {
                self.lift(i);
            }
            return;
        }
        for i in 0..N {
            let s = &self.slots[i];
            if matches(s, &note) && (s.held || note.key < 0 && s.pedaled) {
                if note.key < 0 {
                    self.slots[i].held = false;
                    self.release(i);
                } else {
                    self.lift(i);
                }
            }
        }
    }

    /// Fades out the voices `note` names over 3 ms; they end by themselves.
    pub fn choke(&mut self, note: Note) {
        if note.port > 0 {
            return;
        }
        for i in 0..N {
            if matches(&self.slots[i], &note) {
                self.fade_out(i);
            }
        }
    }

    /// Fades one voice out over 3 ms (a choke, or a voice the budget gives up).
    pub fn fade_out(&mut self, index: usize) {
        if let Some(s) = self.slots.get_mut(index).filter(|s| s.active) {
            s.held = false;
            s.pedaled = false;
            if s.choke_length == 0 {
                s.choke_length = self.choke_frames;
                s.choke_left = self.choke_frames;
            }
        }
    }

    /// Ends a voice at `at` samples into this run (its release died away), with a NOTE_END; nothing for a free slot.
    pub fn finish(&mut self, index: usize, at: u32, block: &mut Block) {
        if let Some(s) = self.slots.get_mut(index).filter(|s| s.active) {
            s.active = false;
            s.held = false;
            s.pedaled = false;
            s.choke_length = 0;
            s.choke_left = 0;
            block.note_end(s.note, at);
        }
    }

    /// After a run is rendered: the fades it finished end their voices, at the sample each reached silence.
    pub fn advance(&mut self, block: &mut Block) {
        let frames = block.frames() as u32;
        for i in 0..N {
            let s = &mut self.slots[i];
            if s.active && s.choke_length != 0 {
                if s.choke_left > frames {
                    s.choke_left -= frames;
                } else {
                    let at = s.choke_left.saturating_sub(1);
                    self.finish(i, at, block);
                }
            }
        }
    }

    fn expression(&mut self, note: Note, kind: i32, value: f64) -> bool {
        if kind != CLAP_NOTE_EXPRESSION_PRESSURE && kind != CLAP_NOTE_EXPRESSION_VOLUME {
            return false;
        }
        if note.port > 0 || !value.is_finite() {
            return true;
        }
        for s in self.slots.iter_mut().filter(|s| matches(s, &note)) {
            if kind == CLAP_NOTE_EXPRESSION_PRESSURE {
                s.pressure = value.clamp(0.0, 1.0);
            } else {
                s.volume = value.clamp(0.0, 4.0);
            }
        }
        true
    }

    fn midi(&mut self, port: u16, [status, a, b]: [u8; 3]) -> bool {
        if port != 0 {
            return false;
        }
        let channel = i16::from(status & 15);
        let (a, b) = (a & 127, b & 127);
        let c = channel as usize;
        match status & 0xf0 {
            0xa0 => return self.expression(Note { id: -1, port: 0, channel, key: i16::from(a) }, CLAP_NOTE_EXPRESSION_PRESSURE, f64::from(b) / 127.0),
            0xd0 => return self.expression(Note { id: -1, port: 0, channel, key: -1 }, CLAP_NOTE_EXPRESSION_PRESSURE, f64::from(a) / 127.0),
            0xe0 => {
                let value = (i32::from(b) << 7 | i32::from(a)) - 8192; // 14 bits, center 8192; full up is exactly +1
                self.bend[c] = f64::from(value) / if value > 0 { 8191.0 } else { 8192.0 };
            }
            0xb0 => match a {
                1 => self.mod_wheel[c] = f64::from(b) / 127.0,
                64 => {
                    self.sustain[c] = b >= 64;
                    if !self.sustain[c] {
                        for i in 0..N {
                            if self.slots[i].active && self.slots[i].pedaled && self.slots[i].note.channel == channel {
                                self.release(i);
                            }
                        }
                    }
                }
                120 => self.choke(Note { id: -1, port: 0, channel, key: -1 }),
                123 => self.note_off(Note { id: -1, port: 0, channel, key: -1 }, false),
                _ => return false,
            },
            _ => return false,
        }
        true
    }

    /// The key of a held voice goes up: released, or held by its channel's pedal.
    fn lift(&mut self, i: usize) {
        let s = &mut self.slots[i];
        s.held = false;
        if self.sustain[s.note.channel as usize] {
            s.pedaled = true;
        } else {
            self.release(i);
        }
    }

    fn release(&mut self, i: usize) {
        let s = &mut self.slots[i];
        s.pedaled = false;
        if s.choke_length == 0 {
            s.voice.release();
        }
    }
}
