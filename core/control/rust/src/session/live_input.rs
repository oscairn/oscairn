// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0048 step 7a, the oscairn.performance input a plugin's UI reads (`ui.performance`): what is played, read-only. The
//! audio thread writes each note entering the graph into a ring of single words and each wheel and pedal into one word a
//! channel, nothing allocated, nothing locked, nothing waited on; a reader takes what it has not seen. A reader that falls
//! behind loses the oldest notes, counted, and never holds the audio back.

use super::parts::{input_zones, NoteZone};
use super::{controls::part_nodes, Session, MAX_SOURCES};
use oscairn_engine_core::Event;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// The notes kept for readers: a UI reading less often than this many notes are played loses the oldest.
pub const NOTES: usize = 256;
const BEND: u8 = 0xff; // no controller: the pitch bend's place in CONTROLLERS
/// Wheels, then pedals: pitch bend, mod wheel (CC 1), sustain (64), sostenuto (66), soft (67), expression (11), foot (4).
const CONTROLLERS: [u8; 7] = [BEND, 1, 64, 66, 67, 11, 4];
pub const NAMES: [&str; 7] = ["pitchBend", "modWheel", "sustain", "sostenuto", "soft", "expression", "foot"];
const ANY_CHANNEL: u8 = 31; // a CLAP note on every channel (-1)
const NOTE_VELOCITY: usize = 32; // clap_event_note's velocity

pub(super) struct LiveInput {
    notes: Box<[AtomicU64]>,      // each: its sequence's low 32 bits, then the note's packed word
    head: AtomicU64,              // the next note's sequence
    values: [[AtomicU64; 16]; 7], // by CONTROLLERS and channel: its move's stamp, then its value; 0 never moved
    moves: AtomicU64,             // the last stamp
}

/// A note as the UI is given it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveNote {
    pub on: bool,
    pub key: u8,
    pub velocity: u8,        // 0 to 127
    pub channel: Option<u8>, // None: a note on every channel
    pub source: u8,
}

/// What `ui.performance` gives a node's UI.
#[derive(Debug, Default)]
pub struct LiveRead {
    pub cursor: u64,
    pub notes: Vec<LiveNote>,
    pub dropped: u64,
    pub held: Vec<u8>,
    pub values: [Option<u16>; 7], // by NAMES; None: not moved on a channel the part hears since the engine started
    pub controls: Vec<(u32, f64)>,
}

impl LiveInput {
    pub(super) fn new() -> Self {
        Self {
            notes: (0..NOTES).map(|_| AtomicU64::new(u64::MAX)).collect(),
            head: AtomicU64::new(0),
            values: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
            moves: AtomicU64::new(0),
        }
    }

    /// Audio thread, the one writer: an event entering the graph from `source`.
    pub(super) fn take(&self, event: &Event, source: u8) {
        use clap_sys::events::{CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON};
        const NOTE_SIZE: u32 = std::mem::size_of::<clap_sys::events::clap_event_note>() as u32;
        const MIDI_SIZE: u32 = std::mem::size_of::<clap_sys::events::clap_event_midi>() as u32;
        if event.space() != CLAP_CORE_EVENT_SPACE_ID {
            return;
        }
        let kind = event.kind();
        if (kind == CLAP_EVENT_NOTE_ON || kind == CLAP_EVENT_NOTE_OFF || kind == CLAP_EVENT_NOTE_CHOKE) && event.size() == NOTE_SIZE {
            let (_, _, channel, key) = event.address(16);
            let v = event.f64_at(NOTE_VELOCITY);
            let velocity = if v.is_finite() { (v.clamp(0.0, 1.0) * 127.0).round() as u8 } else { 0 };
            let channel = if (0..16).contains(&channel) { channel as u8 } else { ANY_CHANNEL };
            if (0..128).contains(&key) {
                self.note(kind == CLAP_EVENT_NOTE_ON, key as u8, velocity, channel, source);
            }
        } else if kind == CLAP_EVENT_MIDI && event.size() == MIDI_SIZE {
            let (_, [status, a, b]) = event.midi_bytes();
            let (channel, a, b) = (status & 15, a & 127, b & 127);
            match status & 0xf0 {
                0x90 => self.note(b > 0, a, b, channel, source),
                0x80 => self.note(false, a, b, channel, source),
                0xb0 => {
                    if let Some(i) = CONTROLLERS.iter().position(|&c| c == a) {
                        self.value(i, channel, u16::from(b));
                    }
                }
                0xe0 => self.value(0, channel, u16::from(a) | u16::from(b) << 7),
                _ => {}
            }
        }
    }

    fn note(&self, on: bool, key: u8, velocity: u8, channel: u8, source: u8) {
        let seq = self.head.load(Relaxed);
        let word = u64::from(key) | u64::from(velocity) << 7 | u64::from(on) << 14 | u64::from(channel) << 15 | u64::from(source) << 20;
        if let Some(slot) = self.notes.get(seq as usize % NOTES) {
            slot.store((seq & 0xffff_ffff) << 32 | word, Release);
        }
        self.head.store(seq + 1, Release);
    }

    fn value(&self, i: usize, channel: u8, value: u16) {
        let stamp = self.moves.load(Relaxed) + 1;
        self.moves.store(stamp, Relaxed);
        if let Some(slot) = self.values.get(i).and_then(|c| c.get(usize::from(channel))) {
            slot.store(stamp << 16 | u64::from(value), Release);
        }
    }

    /// Control thread: the notes since `cursor` (none: from now), at most NOTES, oldest first; the next cursor and how
    /// many were lost (overwritten before this read).
    fn notes_since(&self, cursor: Option<u64>, mut keep: impl FnMut(LiveNote)) -> (u64, u64) {
        let head = self.head.load(Acquire);
        // None, or a cursor past the head (from before a restart, or hostile): from now, as the range below is empty.
        let cursor = cursor.unwrap_or(head);
        let start = cursor.max(head.saturating_sub(NOTES as u64));
        let mut dropped = start - cursor;
        for seq in start..head {
            let w = self.notes.get(seq as usize % NOTES).map_or(u64::MAX, |s| s.load(Acquire));
            if w >> 32 != seq & 0xffff_ffff {
                dropped += 1; // written over while this read went
                continue;
            }
            let channel = (w >> 15 & 31) as u8;
            keep(LiveNote {
                on: w >> 14 & 1 != 0,
                key: (w & 127) as u8,
                velocity: (w >> 7 & 127) as u8,
                channel: (channel != ANY_CHANNEL).then_some(channel),
                source: (w >> 20) as u8,
            });
        }
        (head, dropped)
    }

    /// Control thread: each controller's last value on a channel `hears` takes.
    fn values(&self, hears: impl Fn(u8) -> bool) -> [Option<u16>; 7] {
        std::array::from_fn(|i| {
            let latest = self.values.get(i)?.iter().enumerate().filter(|&(c, _)| hears(c as u8)).map(|(_, v)| v.load(Acquire)).max()?;
            (latest != 0).then_some((latest & 0xffff) as u16)
        })
    }
}

fn hears_channel(z: &NoteZone, channel: Option<u8>) -> bool {
    channel.is_none_or(|c| c < 16 && z.channels >> c & 1 != 0)
}
fn hears_source(z: &NoteZone, source: u8) -> bool {
    usize::from(source) >= MAX_SOURCES || z.sources >> source & 1 != 0
}

impl Session {
    /// RFC 0048 step 7a: the performance input `node`'s part hears, for its UI: the notes since `cursor`, the keys held now,
    /// the wheels and pedals, and the part's controls. A node in no part hears all of it.
    // shortcut: the part's zones by key, velocity, channel and device, not transposed, and nothing for a part taking its
    // notes from another part's plugins; follow the routes' own filter if a UI needs more.
    pub fn ui_performance(&self, node: u32, cursor: Option<u64>) -> LiveRead {
        let part = self.parts.iter().find(|p| part_nodes(p).contains(&node));
        let zones = part.map(|p| input_zones(&self.input_for(p, &self.physical.assignments), &self.midi_inputs, p.id)).unwrap_or_default();
        let from_part = part.is_some_and(|p| p.input.part != 0);
        let passes = |n: &LiveNote| {
            !from_part
                && (zones.is_empty()
                    || zones.iter().any(|z| {
                        (z.low_key..=z.high_key).contains(&n.key)
                            && (!n.on || (z.low_velocity..=z.high_velocity).contains(&(f64::from(n.velocity) / 127.0)))
                            && hears_channel(z, n.channel)
                            && hears_source(z, n.source)
                    }))
        };
        let mut read = LiveRead::default();
        let live = &self.shared.live_input;
        (read.cursor, read.dropped) = live.notes_since(cursor, |n| {
            if passes(&n) {
                read.notes.push(n);
            }
        });
        for (source, keys) in self.held_notes() {
            read.held.extend(keys.into_iter().filter(|&key| passes(&LiveNote { on: false, key, velocity: 0, channel: None, source })));
        }
        read.held.sort_unstable();
        read.held.dedup();
        read.values = live.values(|c| !from_part && (zones.is_empty() || zones.iter().any(|z| hears_channel(z, Some(c)))));
        read.controls = self
            .macros()
            .iter()
            .filter(|m| part.is_some_and(|p| m.part == p.id) || m.targets.iter().any(|t| t.kind == super::TargetKind::Parameter && t.node == node))
            .map(|m| (m.id, m.value))
            .collect();
        read
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(live: &LiveInput, cursor: Option<u64>) -> (u64, u64, Vec<LiveNote>) {
        let mut notes = Vec::new();
        let (c, d) = live.notes_since(cursor, |n| notes.push(n));
        (c, d, notes)
    }

    #[test]
    fn notes_wheels_and_pedals_are_read_and_a_reader_behind_loses_the_oldest_counted() {
        let live = LiveInput::new();
        let (start, _, none) = read(&live, None);
        assert!(none.is_empty(), "a first read starts from now");
        live.take(&Event::note(true, 60, 0.5, 0, 2, 0), 3);
        live.take(&Event::midi(0x80, 60, 0, 0), 4);
        live.take(&Event::midi(0xe1, 0, 0x50, 0), 4);
        live.take(&Event::midi(0xb0, 64, 127, 0), 4);
        live.take(&Event::midi(0xb0, 7, 99, 0), 4); // volume: not performance input
        let (cursor, dropped, notes) = read(&live, Some(start));
        assert_eq!(dropped, 0);
        assert_eq!(
            notes,
            [
                LiveNote { on: true, key: 60, velocity: 64, channel: Some(2), source: 3 },
                LiveNote { on: false, key: 60, velocity: 0, channel: Some(0), source: 4 }
            ]
        );
        let v = live.values(|_| true);
        assert_eq!((v[0], v[2], v[1]), (Some(0x50 << 7), Some(127), None));
        assert_eq!(live.values(|c| c == 0)[0], None, "the bend was on channel 2, not heard here");

        for i in 0..1000u32 {
            live.take(&Event::midi(0x90, (i % 128) as u8, 100, 0), 1);
        }
        let (next, dropped, notes) = read(&live, Some(cursor));
        assert_eq!((next - cursor, dropped, notes.len()), (1000, 1000 - NOTES as u64, NOTES), "the newest kept, the rest counted");
        assert_eq!(notes.last().map(|n| n.key), Some((999 % 128) as u8));
        assert_eq!(read(&live, Some(u64::MAX)).2.len(), 0, "a cursor from the future reads from now");
    }
}
