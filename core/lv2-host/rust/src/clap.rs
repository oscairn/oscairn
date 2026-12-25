// SPDX-License-Identifier: AGPL-3.0-or-later
//! The CLAP-shaped metadata and events the LV2 host shares with the graph
//! (`core/plugin-host/include/kick_clap/Host.h`): `Descriptor`, `Parameter`, `Port`, `Statistics`,
//! and the owning 64-byte `Event` with the layout of `clap/clap.h` (verified against the C
//! headers: `clap_event_note_t` is 40 bytes, `clap_event_param_value_t` 56, `clap_event_midi_t`
//! 24, `clap_event_param_gesture_t` 20, `clap_event_transport_t` 104).
#![allow(non_camel_case_types, non_snake_case)]

pub type clap_id = u32;
pub const CLAP_INVALID_ID: clap_id = u32::MAX;

pub const CLAP_CORE_EVENT_SPACE_ID: u16 = 0;
pub const CLAP_EVENT_NOTE_ON: u16 = 0;
pub const CLAP_EVENT_NOTE_OFF: u16 = 1;
pub const CLAP_EVENT_NOTE_CHOKE: u16 = 2;
pub const CLAP_EVENT_NOTE_EXPRESSION: u16 = 4;
pub const CLAP_EVENT_PARAM_VALUE: u16 = 5;
pub const CLAP_EVENT_PARAM_GESTURE_BEGIN: u16 = 7;
pub const CLAP_EVENT_PARAM_GESTURE_END: u16 = 8;
pub const CLAP_EVENT_MIDI: u16 = 10;

pub const CLAP_NOTE_EXPRESSION_PRESSURE: i32 = 6;

pub const CLAP_PARAM_IS_STEPPED: u32 = 1 << 0;
pub const CLAP_PARAM_IS_READONLY: u32 = 1 << 3;
pub const CLAP_PARAM_IS_AUTOMATABLE: u32 = 1 << 5;

pub const CLAP_TRANSPORT_HAS_TEMPO: u32 = 1 << 0;
pub const CLAP_TRANSPORT_HAS_BEATS_TIMELINE: u32 = 1 << 1;
pub const CLAP_TRANSPORT_HAS_SECONDS_TIMELINE: u32 = 1 << 2;
pub const CLAP_TRANSPORT_HAS_TIME_SIGNATURE: u32 = 1 << 3;
pub const CLAP_TRANSPORT_IS_PLAYING: u32 = 1 << 4;

pub const CLAP_BEATTIME_FACTOR: i64 = 1 << 31;
pub const CLAP_SECTIME_FACTOR: i64 = 1 << 31;

/// `kick::clap::Host::maxEvents` (`Host.h`).
pub const MAX_EVENTS: usize = 2048;
/// `kick::clap::Host::maxBlockEvents`.
pub const MAX_BLOCK_EVENTS: usize = 512;
/// `kick::clap::Host::maxProcessEvents`.
pub const MAX_PROCESS_EVENTS: usize = 2 * MAX_BLOCK_EVENTS + 1 + 32;
/// `kick::clap::Host::beatSpace` / `harmonySpace`.
pub const BEAT_SPACE: u16 = 1001;
pub const HARMONY_SPACE: u16 = 1002;
/// `kick::clap::Host::maxStateBytes`.
pub const MAX_STATE_BYTES: u64 = 64 * 1024 * 1024;

/// `clap_event_header_t`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct clap_event_header_t {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub type_: u16,
    pub flags: u32,
}

/// `clap_event_note_t`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct clap_event_note_t {
    pub header: clap_event_header_t,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub _pad: i16,
    pub velocity: f64,
}

/// `clap_event_note_expression_t`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct clap_event_note_expression_t {
    pub header: clap_event_header_t,
    pub expression_id: i32,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub _pad: i16,
    pub value: f64,
}

/// `clap_event_param_value_t`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct clap_event_param_value_t {
    pub header: clap_event_header_t,
    pub param_id: u32,
    pub _pad: u32,
    pub cookie: *mut std::os::raw::c_void,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub _pad2: [u8; 6],
    pub value: f64,
}

/// `clap_event_param_gesture_t`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct clap_event_param_gesture_t {
    pub header: clap_event_header_t,
    pub param_id: u32,
}

/// `clap_event_midi_t`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct clap_event_midi_t {
    pub header: clap_event_header_t,
    pub port_index: u16,
    pub data: [u8; 3],
    pub _pad: [u8; 3],
}

/// `clap_event_transport_t`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct clap_event_transport_t {
    pub header: clap_event_header_t,
    pub flags: u32,
    pub _pad: u32,
    pub song_pos_beats: i64,
    pub song_pos_seconds: i64,
    pub tempo: f64,
    pub tempo_inc: f64,
    pub loop_start_beats: i64,
    pub loop_end_beats: i64,
    pub loop_start_seconds: i64,
    pub loop_end_seconds: i64,
    pub bar_start: i64,
    pub bar_number: i32,
    pub tsig_num: u16,
    pub tsig_denom: u16,
}

const _: () = {
    use std::mem::{align_of, size_of};
    assert!(size_of::<clap_event_header_t>() == 16);
    assert!(size_of::<clap_event_note_t>() == 40 && align_of::<clap_event_note_t>() == 8);
    assert!(size_of::<clap_event_note_expression_t>() == 40);
    assert!(size_of::<clap_event_param_value_t>() == 56);
    assert!(size_of::<clap_event_param_gesture_t>() == 20);
    assert!(size_of::<clap_event_midi_t>() == 24);
    assert!(size_of::<clap_event_transport_t>() == 104 && align_of::<clap_event_transport_t>() == 8);
};

/// `kick::clap::Event` (`Host.h`): 64 zeroed bytes holding one event, with the padding fields
/// cleared as `Event::clearPadding` does.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct Event {
    pub bytes: [u8; 64],
}

impl Default for Event {
    fn default() -> Self {
        Event { bytes: [0; 64] }
    }
}

impl Event {
    pub fn header(&self) -> &clap_event_header_t {
        unsafe { &*self.bytes.as_ptr().cast() }
    }

    /// Reads an event as `T` (plain old data, at most 64 bytes).
    pub fn get<T: Copy>(&self) -> T {
        assert!(std::mem::size_of::<T>() <= 64);
        unsafe { self.bytes.as_ptr().cast::<T>().read_unaligned() }
    }

    /// `Event::from`: copies the struct and clears its padding, leaving the tail zero.
    pub fn from<T: Copy>(source: &T) -> Event {
        assert!(std::mem::size_of::<T>() <= 64);
        let mut e = Event::default();
        unsafe { e.bytes.as_mut_ptr().cast::<T>().write_unaligned(*source) };
        e.clear_padding();
        e
    }

    /// `Event::clearPadding` (`clap-host/rust/src/event.rs`): zeroes padding between fields.
    pub fn clear_padding(&mut self) {
        let h = *self.header();
        if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
            return;
        }
        let size = h.size as usize;
        let mut zero = |from: usize, to: usize| self.bytes[from..to].fill(0);
        match h.type_ {
            CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE
                if size == std::mem::size_of::<clap_event_note_t>() =>
            {
                zero(26, 32)
            }
            CLAP_EVENT_NOTE_EXPRESSION if size == std::mem::size_of::<clap_event_note_expression_t>() => zero(30, 32),
            CLAP_EVENT_PARAM_VALUE if size == std::mem::size_of::<clap_event_param_value_t>() => {
                zero(20, 24);
                zero(42, 48);
            }
            CLAP_EVENT_MIDI if size == std::mem::size_of::<clap_event_midi_t>() => zero(21, 24),
            _ => {}
        }
    }

    /// `Event::midi`.
    pub fn midi(status: u8, a: u8, b: u8, frame: u32, port: u16) -> Event {
        let mut e = clap_event_midi_t {
            header: clap_event_header_t {
                size: std::mem::size_of::<clap_event_midi_t>() as u32,
                time: frame,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_MIDI,
                flags: 0,
            },
            port_index: port,
            data: [status, a, b],
            _pad: [0; 3],
        };
        e.data = [status, a, b];
        Event::from(&e)
    }

    /// `Event::note`.
    pub fn note(on: bool, key: i32, velocity: f64, frame: u32, channel: i32, port: i32, note_id: i32) -> Event {
        let e = clap_event_note_t {
            header: clap_event_header_t {
                size: std::mem::size_of::<clap_event_note_t>() as u32,
                time: frame,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: if on { CLAP_EVENT_NOTE_ON } else { CLAP_EVENT_NOTE_OFF },
                flags: 0,
            },
            note_id,
            port_index: port as i16,
            channel: channel as i16,
            key: key as i16,
            _pad: 0,
            velocity,
        };
        Event::from(&e)
    }
}

/// `kick::clap::Descriptor` (`Host.h`).
#[derive(Clone, Debug, Default)]
pub struct Descriptor {
    pub path: String,
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub description: String,
    pub features: Vec<String>,
}

/// `kick::clap::Parameter`.
#[derive(Clone, Debug)]
pub struct Parameter {
    pub id: clap_id,
    pub name: String,
    pub module: String,
    pub minimum: f64,
    pub maximum: f64,
    pub default_value: f64,
    pub flags: u32,
}

/// `kick::clap::Port`.
#[derive(Clone, Debug)]
pub struct Port {
    pub id: clap_id,
    pub name: String,
    pub channels: u32,
    pub flags: u32,
}

/// `kick::clap::Statistics`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Statistics {
    pub blocks: u64,
    pub dropped_events: u64,
    pub process_errors: u64,
    pub last_microseconds: f64,
    pub maximum_microseconds: f64,
    pub deadline_misses: u64,
    pub control_silences: u64,
    pub idle_blocks: u64,
    pub restarts: u64,
    pub late_blocks: u64,
    pub silent_blocks: u64,
    pub busy_blocks: u64,
    pub miss_panics: u64,
    pub minor_faults: u64,
    pub major_faults: u64,
    pub involuntary_switches: u64,
    pub called_blocks: u64,
    pub rested_blocks: u64,
    pub cpu_microseconds: f64,
}

/// `oscairn::PresetInfo`.
#[derive(Clone, Debug)]
pub struct PresetInfo {
    pub uri: String,
    pub name: String,
}

/// `oscairn::Lv2BufferLimits` (`plugin_host.h:33`).
#[derive(Clone, Copy, Debug)]
pub struct Lv2BufferLimits {
    pub default_bytes: u32,
    pub max_port_bytes: u32,
    pub max_total_bytes: u32,
}

impl Default for Lv2BufferLimits {
    fn default() -> Self {
        Lv2BufferLimits { default_bytes: 16 * 1024, max_port_bytes: 1024 * 1024, max_total_bytes: 4 * 1024 * 1024 }
    }
}

/// `oscairn::ProcessingMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessingMode {
    Realtime,
    Offline,
}

pub use crate::patch::PropertyInfo as HostPropertyInfo;
