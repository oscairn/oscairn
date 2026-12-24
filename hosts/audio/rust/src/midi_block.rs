// SPDX-License-Identifier: AGPL-3.0-or-later
//! `hosts/audio/MidiBlock.h`: the graph's physical MIDI block, with `midiToClap`'s conversion of MIDI 1.0
//! channel messages into CLAP events (`core/engine/src/midi_input.cpp`).

/// `untaggedSource` (`core/engine/include/oscairn/note_zone.h`): an event not tagged with a MIDI input.
pub const UNTAGGED_SOURCE: u8 = 0xFF;

/// `CLAP_NOTE_EXPRESSION_PRESSURE` (`clap/events.h`): the expression a MIDI aftertouch becomes.
pub const CLAP_NOTE_EXPRESSION_PRESSURE: i32 = 6;

/// The CLAP events `MidiBlock` stores: a MIDI message or a pressure note expression, with the fields the C++
/// `kick::clap::Event` constructors set (`kick_clap/Host.h`). `Empty` is the zeroed event C++'s `events{}`
/// starts with.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Event {
    #[default]
    Empty,
    Note {
        on: bool,
        key: i32,
        velocity: f64,
        time: u32,
        channel: i16,
        port: i16,
        note_id: i32,
    },
    NoteExpression {
        time: u32,
        expression_id: i32,
        note_id: i32,
        port: i16,
        channel: i16,
        key: i16,
        value: f64,
    },
    Midi {
        status: u8,
        data1: u8,
        data2: u8,
        time: u32,
        port: u16,
    },
}

impl Event {
    fn midi(status: u8, data1: u8, data2: u8, time: u32, port: u16) -> Self {
        Event::Midi { status, data1, data2, time, port }
    }

    fn note(on: bool, key: i32, velocity: f64, time: u32, channel: i16, port: i16, note_id: i32) -> Self {
        Event::Note { on, key, velocity, time, channel, port, note_id }
    }

    fn pressure(time: u32, port: i16, channel: i16, key: i16, value: u8) -> Self {
        Event::NoteExpression { time, expression_id: CLAP_NOTE_EXPRESSION_PRESSURE, note_id: -1, port, channel, key, value: f64::from(value) / 127.0 }
    }
}

/// Converts a MIDI 1.0 channel message from a keyboard, pads or a controller into the CLAP event for the graph's
/// note input, at `time` and `port` (`midiToClap`, `core/engine/src/midi_input.cpp`). Returns `None` for
/// messages it does not convert (other controllers, program changes, system messages, and malformed ones).
pub fn midi_to_clap(bytes: &[u8], time: u32, port: i16) -> Option<Event> {
    if bytes.len() < 2 || bytes[0] < 0x80 || bytes[0] >= 0xF0 || bytes[1] > 127 {
        return None;
    }
    let kind = bytes[0] & 0xF0;
    let channel = i16::from(bytes[0] & 0x0F);
    if kind == 0xD0 {
        // Channel aftertouch: one data byte.
        return Some(Event::pressure(time, port, channel, -1, bytes[1]));
    }
    if bytes.len() < 3 || bytes[2] > 127 {
        return None;
    }
    match kind {
        0x90 | 0x80 => {
            let on = kind == 0x90 && bytes[2] > 0;
            Some(Event::note(on, i32::from(bytes[1]), f64::from(bytes[2]) / 127.0, time, channel, port, -1))
        }
        0xB0 => {
            // The performance controllers; the rest wait for controller mapping to route them.
            let controller = bytes[1];
            if controller != 1
                && controller != 2
                && controller != 4
                && controller != 11
                && !(64..=67).contains(&controller)
                && controller != 120
                && controller != 123
            {
                return None;
            }
            Some(Event::midi(bytes[0], bytes[1], bytes[2], time, port as u16))
        }
        0xE0 => Some(Event::midi(bytes[0], bytes[1], bytes[2], time, port as u16)),
        0xA0 => Some(Event::pressure(time, port, channel, i16::from(bytes[1]), bytes[2])),
        _ => None,
    }
}

/// The graph assigns note IDs to raw MIDI presses, preserving FIFO releases (`MidiBlock.h`'s `MidiBlock`).
pub struct MidiBlock {
    pub events: [Event; 128],
    pub sources: [u8; 128], // the MIDI input each came from (note_zone.h)
    pub count: u32,
    pub dropped: u32,
}

impl Default for MidiBlock {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiBlock {
    pub fn new() -> Self {
        MidiBlock { events: [Event::Empty; 128], sources: [0; 128], count: 0, dropped: 0 }
    }

    pub fn reset(&mut self) {
        self.count = 0;
        self.dropped = 0;
    }

    /// Appends the message `bytes` came from, tagged `source` (`MidiBlock.h`'s `append`, default source
    /// `UNTAGGED_SOURCE`). Invalid messages and ones `midiToClap` does not convert are ignored; a valid message
    /// into a full block increments `dropped` instead of being stored.
    pub fn append(&mut self, bytes: &[u8], source: u8) {
        let Some(mut event) = midi_to_clap(bytes, 0, 0) else { return };
        let kind = bytes[0] & 0xF0;
        if kind == 0x80 || kind == 0x90 {
            event = Event::midi(bytes[0], bytes[1], bytes[2], 0, 0);
        }
        if self.count == self.events.len() as u32 {
            self.dropped = self.dropped.wrapping_add(1);
            return;
        }
        self.sources[self.count as usize] = source;
        self.events[self.count as usize] = event;
        self.count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::{midi_to_clap, Event, MidiBlock, CLAP_NOTE_EXPRESSION_PRESSURE, UNTAGGED_SOURCE};

    #[test]
    fn notes_become_raw_midi_and_other_messages_convert() {
        let mut block = MidiBlock::new();
        // MidiBlock.h keeps note on/off as the raw MIDI event (a note on with velocity 0 stays a note on).
        block.append(&[0x90, 60, 100], 1);
        block.append(&[0x90, 64, 0], 2);
        block.append(&[0x80, 60, 0], 3);
        // Channel pressure: one data byte, wildcard key.
        block.append(&[0xD4, 64], 4);
        // Poly pressure: pressure on that key.
        block.append(&[0xA2, 61, 127], 5);
        // Performance controllers and pitch bend pass as MIDI; other controllers are dropped.
        block.append(&[0xB0, 1, 64], 6);
        block.append(&[0xB0, 7, 64], 6);
        block.append(&[0xE5, 0, 96], 7);
        block.append(&[0xC0, 5], 8);
        assert_eq!(block.count, 7);
        assert_eq!(block.dropped, 0);
        assert_eq!(block.sources[..7], [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(block.events[0], Event::Midi { status: 0x90, data1: 60, data2: 100, time: 0, port: 0 });
        assert_eq!(block.events[1], Event::Midi { status: 0x90, data1: 64, data2: 0, time: 0, port: 0 });
        assert_eq!(block.events[2], Event::Midi { status: 0x80, data1: 60, data2: 0, time: 0, port: 0 });
        assert_eq!(
            block.events[3],
            Event::NoteExpression { time: 0, expression_id: CLAP_NOTE_EXPRESSION_PRESSURE, note_id: -1, port: 0, channel: 4, key: -1, value: 64.0 / 127.0 }
        );
        assert_eq!(
            block.events[4],
            Event::NoteExpression { time: 0, expression_id: CLAP_NOTE_EXPRESSION_PRESSURE, note_id: -1, port: 0, channel: 2, key: 61, value: 1.0 }
        );
        assert_eq!(block.events[5], Event::Midi { status: 0xB0, data1: 1, data2: 64, time: 0, port: 0 });
        assert_eq!(block.events[6], Event::Midi { status: 0xE5, data1: 0, data2: 96, time: 0, port: 0 });
    }

    #[test]
    fn full_block_drops_and_reset_recovers() {
        let mut block = MidiBlock::new();
        let pressure = [0xD0, 64];
        for i in 0..128 {
            block.append(&pressure, i as u8);
        }
        assert_eq!(block.count, 128);
        assert_eq!(block.dropped, 0);
        let release = [0x80, 60, 0];
        block.append(&release, 200);
        assert_eq!(block.dropped, 1, "physical block reports dropped release");
        assert_eq!(block.count, 128);
        block.reset();
        assert_eq!((block.count, block.dropped), (0, 0));
        block.append(&release, UNTAGGED_SOURCE);
        assert_eq!(block.count, 1);
        assert_eq!(block.dropped, 0);
        assert_eq!(block.sources[0], UNTAGGED_SOURCE);
        assert_eq!(block.events[0], Event::Midi { status: 0x80, data1: 60, data2: 0, time: 0, port: 0 });
    }

    #[test]
    fn hostile_and_truncated_messages_are_ignored() {
        let mut block = MidiBlock::new();
        for bytes in [
            &[][..],
            &[0x90][..],
            &[0x90, 60][..],
            &[0x90, 200, 64][..],
            &[0x90, 60, 200][..],
            &[0xD0][..],
            &[0xD0, 200][..],
            &[0x40, 1, 2][..],
            &[0xF0, 0x7E][..],
            &[0xF8][..],
            &[0xFF, 0, 0][..],
            &[0xC0, 5, 0][..],
            &[0xB0, 7, 64][..],
        ] {
            block.append(bytes, 1);
        }
        assert_eq!((block.count, block.dropped), (0, 0));
        // Every valid controller the conversion allows, at both data extremes.
        for controller in [1u8, 2, 4, 11, 64, 65, 66, 67, 120, 123] {
            block.append(&[0xB3, controller, 127], 1);
        }
        assert_eq!(block.count, 10);
        // Conversion direct checks: time and port travel; a note on with velocity 0 is a note off there.
        assert_eq!(midi_to_clap(&[0x93, 60, 127], 17, 0), Some(Event::Note { on: true, key: 60, velocity: 1.0, time: 17, channel: 3, port: 0, note_id: -1 }));
        assert_eq!(midi_to_clap(&[0x90, 64, 0], 0, 0), Some(Event::Note { on: false, key: 64, velocity: 0.0, time: 0, channel: 0, port: 0, note_id: -1 }));
        assert_eq!(midi_to_clap(&[0xB0, 1, 64], 0, 0), Some(Event::Midi { status: 0xB0, data1: 1, data2: 64, time: 0, port: 0 }));
        assert_eq!(midi_to_clap(&[0xD0, 64], 0, 0), Some(Event::pressure(0, 0, 0, -1, 64)));
    }
}
