// SPDX-License-Identifier: MIT
//! Write a CLAP instrument or effect for Oscairn in safe Rust (RFC 0048, "The SDK", layer 3).
//!
//! A plugin is a type implementing [`Plugin`]: its descriptor, its parameter table, its ports and a `render` for
//! each run of samples between two events. [`entry!`] exports one or more of them as a CLAP binary. The crate does
//! the CLAP side: the entry and factory, parameters as atomics, the event loop that splits each block at every
//! event (sample-accurate), state with a version, and the Oscairn extensions (`oscairn.ui` hints, `oscairn.memory`,
//! `oscairn.voice-budget`, `oscairn.asset-dependencies` and the host's `oscairn.assets`). Nothing on the audio
//! thread allocates or locks: the events are read where the host keeps them, the parameters are atomics, and the
//! audio is the host's buffers. See README.md and docs/plugin-porting.md's "The Rust SDK" for what a plugin must
//! still do itself.

pub use clap_sys;
pub use oscairn_clap_sys as sys;

pub mod contexts;
mod ffi;
pub mod gui;
pub mod notes;
mod presets;
mod state;
pub mod testing;
pub mod voices;

/// The README's example, compiled.
#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
pub struct ReadmeExample;

#[doc(hidden)]
pub use ffi::{Class, Factory};
#[doc(hidden)]
pub use presets::PresetFactory;
pub use presets::{Declarations, Listing, PresetLocation, Presets};
pub use state::{read as read_state, write as write_state, SavedState};

use clap_sys::events::*;
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

/// The CLAP version the entry announces: the vendored headers' (1.2.10), as the Rust host's.
pub const CLAP_VERSION: clap_sys::version::clap_version = clap_sys::version::clap_version { major: 1, minor: 2, revision: 10 };

/// Who the plugin is: its CLAP descriptor. `id` and `version` must stay the same on every platform; Oscairn keys
/// saved sounds, measured costs and the RFC 0043 claim by them.
#[derive(Clone, Copy, Debug)]
pub struct Descriptor {
    pub id: &'static CStr,
    pub name: &'static CStr,
    pub vendor: &'static CStr,
    pub version: &'static CStr,
    pub description: &'static CStr,
    pub url: &'static CStr,
    /// CLAP features (`clap_sys::plugin_features`): "instrument" or "audio-effect", "note-effect", "stereo", ...
    pub features: &'static [&'static CStr],
}

impl Descriptor {
    /// The fields a plugin usually leaves alone: `Descriptor { id: c"...", name: c"...", ..Descriptor::DEFAULT }`.
    pub const DEFAULT: Descriptor = Descriptor { id: c"", name: c"", vendor: c"", version: c"0.1.0", description: c"", url: c"", features: &[] };
}

/// How a parameter is best shown and played (`oscairn.ui`'s hint): the widget, its priority for small screens and
/// the physical knobs, a role (`sys::oscairn_role`), and its place in a rich view. A layout file
/// (docs/layout-file.md) binds a parameter by its module path, `field` and `index`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hint {
    pub widget: u32,
    pub priority: u32,
    pub range_high: u32,
    pub group: u32,
    pub role: u32,
    pub view: u32,
    pub field: u32,
    pub index: u32,
}

impl Hint {
    pub const NONE: Hint = Hint { widget: 0, priority: 0, range_high: u32::MAX, group: 0, role: 0, view: 0, field: 0, index: 0 };
}

/// One parameter: declared once, in [`Plugin::PARAMS`], from which the crate makes the CLAP parameter, its value
/// texts, its `oscairn.ui` hint and its place in the saved state. Ids are the plugin's forever: a state keeps values
/// by id, and RFC 0043's claim says every id keeps its value and meaning.
#[derive(Clone, Copy, Debug)]
pub struct Param {
    pub id: u32,
    pub name: &'static str,
    /// The CLAP module path ("Filter/Envelope"): the generated editor's page and tab, and what a layout file names.
    pub module: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// CLAP_PARAM_* flags; automatable by default.
    pub flags: u32,
    /// Shown after the value ("dB", "s", "Hz").
    pub unit: &'static str,
    /// A stepped parameter's value names, from `min` up.
    pub labels: &'static [&'static str],
    pub hint: Hint,
    /// The page or tab it is on, an id of [`Plugin::TABS`]; 0: where its module path puts it.
    pub tab: u32,
    /// A stepped parameter's value icons (`sys::oscairn_icon`), from `min` up; 0 for a value without one.
    pub icons: &'static [u32],
}

use clap_sys::ext::params::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_ENUM, CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_STEPPED};

impl Param {
    pub const fn new(id: u32, name: &'static str, min: f64, max: f64, default: f64) -> Param {
        Param { id, name, module: "", min, max, default, flags: CLAP_PARAM_IS_AUTOMATABLE, unit: "", labels: &[], hint: Hint::NONE, tab: 0, icons: &[] }
    }
    pub const fn module(mut self, module: &'static str) -> Param {
        self.module = module;
        self
    }
    pub const fn unit(mut self, unit: &'static str) -> Param {
        self.unit = unit;
        self
    }
    pub const fn stepped(mut self) -> Param {
        self.flags |= CLAP_PARAM_IS_STEPPED;
        self
    }
    /// A stepped list of named values, `min` to `min + labels.len() - 1`.
    pub const fn labels(mut self, labels: &'static [&'static str]) -> Param {
        self.labels = labels;
        self.flags |= CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM;
        self
    }
    pub const fn hidden(mut self) -> Param {
        self.flags |= CLAP_PARAM_IS_HIDDEN;
        self
    }
    pub const fn flags(mut self, flags: u32) -> Param {
        self.flags = flags;
        self
    }
    pub const fn widget(mut self, widget: u32) -> Param {
        self.hint.widget = widget;
        self
    }
    pub const fn priority(mut self, priority: u32) -> Param {
        self.hint.priority = priority;
        self
    }
    pub const fn group(mut self, group: u32) -> Param {
        self.hint.group = group;
        self
    }
    pub const fn role(mut self, role: u32) -> Param {
        self.hint.role = role;
        self
    }
    /// Its place in rich view `view` (nonzero): `field` (`sys::oscairn_field`) of `index`.
    pub const fn view(mut self, view: u32, field: u32, index: u32) -> Param {
        self.hint.view = view;
        self.hint.field = field;
        self.hint.index = index;
        self
    }
    /// On the page or tab `id` of [`Plugin::TABS`].
    pub const fn tab(mut self, id: u32) -> Param {
        self.tab = id;
        self
    }
    /// A stepped parameter's icons (`sys::oscairn_icon`), from `min` up.
    pub const fn icons(mut self, icons: &'static [u32]) -> Param {
        self.icons = icons;
        self
    }
    pub fn is_stepped(&self) -> bool {
        self.flags & CLAP_PARAM_IS_STEPPED != 0
    }
    /// A value brought into the range (stepped: to a whole step); NaN becomes the default.
    pub fn clamp(&self, value: f64) -> f64 {
        if value.is_nan() {
            return self.default;
        }
        let v = value.clamp(self.min, self.max);
        if self.is_stepped() {
            v.round()
        } else {
            v
        }
    }
    /// The value's text: its label, else the number (whole when stepped) and the unit.
    pub fn text(&self, value: f64) -> String {
        let value = self.clamp(value);
        if let Some(label) = self.labels.get((value - self.min).round().max(0.0) as usize) {
            return (*label).to_owned();
        }
        let number = if self.is_stepped() { format!("{value:.0}") } else { format!("{value:.2}") };
        if self.unit.is_empty() {
            number
        } else {
            format!("{number} {}", self.unit)
        }
    }
    /// A text as [`Param::text`] writes it (or a label, or a leading number) back to a value.
    pub fn parse(&self, text: &str) -> Option<f64> {
        let text = text.trim();
        if let Some(i) = self.labels.iter().position(|l| l.eq_ignore_ascii_case(text)) {
            return Some(self.clamp(self.min + i as f64));
        }
        let number = text.strip_suffix(self.unit).unwrap_or(text).trim();
        number.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| self.clamp(v))
    }
}

/// Refuses a parameter table that cannot be right, at compile time when it is called in a `const`: `#[derive(Params)]`
/// (the `oscairn-plugin-derive` crate) does, and a hand-written table can (`const _: () = check_params(PARAMS);`).
/// Refused: two equal ids, an empty name, a bound or default that is not finite, a default out of the range (so `min`
/// above `max`), a stepped parameter with a bound or default that is not whole, and labels that do not name every step.
///
/// ```compile_fail,E0080
/// #[derive(oscairn_plugin_derive::Params)]
/// #[repr(u32)]
/// enum P {
///     #[param(min = 0.0, max = 1.0, default = 2.0)] // the default is out of the range
///     Level = 1,
/// }
/// ```
/// ```compile_fail,E0080
/// #[derive(oscairn_plugin_derive::Params)]
/// #[repr(u32)]
/// enum P {
///     #[param(min = 0.0, max = 2.0, default = 0.0, labels = &["Sine", "Saw"])] // three steps, two labels
///     Wave = 1,
/// }
/// ```
/// ```compile_fail
/// #[derive(oscairn_plugin_derive::Params)]
/// enum P { // no #[repr(u32)]
///     #[param(min = 0.0, max = 1.0, default = 0.0)]
///     Level = 1,
/// }
/// ```
/// ```compile_fail
/// #[derive(oscairn_plugin_derive::Params)]
/// #[repr(u32)]
/// enum P {
///     #[param(min = 0.0, max = 1.0, default = 0.0)]
///     Level, // no id
/// }
/// ```
/// ```compile_fail
/// #[derive(oscairn_plugin_derive::Params)]
/// #[repr(u32)]
/// enum P {
///     #[param(min = 0.0, default = 0.0)] // no max
///     Level = 1,
/// }
/// ```
/// ```compile_fail,E0599
/// #[derive(oscairn_plugin_derive::Params)]
/// #[repr(u32)]
/// enum P {
///     #[param(min = 0.0, max = 1.0, default = 0.0, color = 3)] // no such builder method
///     Level = 1,
/// }
/// ```
/// ```compile_fail,E0080
/// const _: () = oscairn_plugin::check_params(&[oscairn_plugin::Param::new(1, "A", 0.0, 1.0, 0.0), oscairn_plugin::Param::new(1, "B", 0.0, 1.0, 0.0)]);
/// ```
pub const fn check_params(params: &[Param]) {
    let mut i = 0;
    while i < params.len() {
        let p = &params[i];
        let mut j = 0;
        while j < i {
            if params[j].id == p.id {
                panic!("two parameters have the same id");
            }
            j += 1;
        }
        if p.name.is_empty() {
            panic!("a parameter has no name");
        }
        if !p.min.is_finite() || !p.max.is_finite() || !p.default.is_finite() {
            panic!("a parameter's min, max or default is not finite");
        }
        if p.default < p.min || p.default > p.max {
            panic!("a parameter's default is outside its range"); // or min is above max: no default is then inside
        }
        if p.flags & CLAP_PARAM_IS_STEPPED != 0 && (!whole(p.min) || !whole(p.max) || !whole(p.default)) {
            panic!("a stepped parameter's min, max and default must be whole numbers");
        }
        if !p.labels.is_empty() && p.labels.len() as f64 != p.max - p.min + 1.0 {
            panic!("a parameter's labels must name every step from min to max");
        }
        i += 1;
    }
}

const fn whole(v: f64) -> bool {
    v as i64 as f64 == v
}

/// The parameters' current values, one atomic each in the table's order: written by the host's events on the audio
/// thread (or by a flush or a state load on the main thread), read anywhere without a lock.
pub struct Params {
    table: &'static [Param],
    values: Box<[AtomicU64]>,
}

impl Params {
    pub fn new(table: &'static [Param]) -> Params {
        Params { table, values: table.iter().map(|p| AtomicU64::new(p.default.to_bits())).collect() }
    }
    pub fn table(&self) -> &'static [Param] {
        self.table
    }
    /// Where `id` is in the table. A linear search: tables are small, but a plugin reading many values per sample
    /// keeps the index (or reads once per block).
    pub fn index(&self, id: u32) -> Option<usize> {
        self.table.iter().position(|p| p.id == id)
    }
    /// The value of parameter `id`; 0 for an id the table does not have.
    pub fn get(&self, id: u32) -> f64 {
        self.index(id).map_or(0.0, |i| self.at(i))
    }
    /// The value of the table's `index`th parameter.
    pub fn at(&self, index: usize) -> f64 {
        f64::from_bits(self.values[index].load(Relaxed))
    }
    /// Sets parameter `id`, rounded first when stepped then clamped to its range (the order
    /// splitters.cpp's parameter events use); false for an unknown id.
    pub fn set(&self, id: u32, value: f64) -> bool {
        let Some(i) = self.index(id) else { return false };
        let p = &self.table[i];
        let value = if p.is_stepped() { value.round() } else { value };
        let value = if value.is_nan() { p.default } else { value.clamp(p.min, p.max) };
        self.values[i].store(value.to_bits(), Relaxed);
        true
    }
    /// Sets parameter `id` clamped to its range first, then rounded when stepped ([`Param::clamp`]; the order the
    /// C++ Basic Synth's parameter events use, which differs from `set` only in the sign of a zero).
    pub fn set_clamped(&self, id: u32, value: f64) -> bool {
        let Some(i) = self.index(id) else { return false };
        self.values[i].store(self.table[i].clamp(value).to_bits(), Relaxed);
        true
    }
    /// Sets parameter `id` to `value` exactly, without clamping or step rounding (a state that
    /// already checked its range); false for an unknown id.
    pub fn set_exact(&self, id: u32, value: f64) -> bool {
        let Some(i) = self.index(id) else { return false };
        self.values[i].store(value.to_bits(), Relaxed);
        true
    }
    /// Every parameter back at its default.
    pub fn reset(&self) {
        for (v, p) in self.values.iter().zip(self.table) {
            v.store(p.default.to_bits(), Relaxed);
        }
    }
}

/// An audio port: its name and channel count. The first port of each direction is the main one.
#[derive(Clone, Copy, Debug)]
pub struct AudioPort {
    pub name: &'static str,
    pub channels: u32,
}

impl AudioPort {
    pub const STEREO: AudioPort = AudioPort { name: "Main", channels: 2 };
    pub const MONO: AudioPort = AudioPort { name: "Main", channels: 1 };
}

/// A note port: its name and the dialects it takes (`clap_sys::ext::note_ports::CLAP_NOTE_DIALECT_*`). MIDI note
/// on and off reach [`Plugin::event`] as [`Event::NoteOn`] and [`Event::NoteOff`] (note id -1), so a plugin taking
/// both dialects handles notes once.
#[derive(Clone, Copy, Debug)]
pub struct NotePort {
    pub name: &'static str,
    pub dialects: u32,
}

impl NotePort {
    pub const CLAP_AND_MIDI: NotePort =
        NotePort { name: "Notes", dialects: clap_sys::ext::note_ports::CLAP_NOTE_DIALECT_CLAP | clap_sys::ext::note_ports::CLAP_NOTE_DIALECT_MIDI };
}

/// A note's address as the host gave it. A host matches a NOTE_END (and the voice budget's report) by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub id: i32,
    pub port: i16,
    pub channel: i16,
    pub key: i16,
}

impl Note {
    /// The address that names every note (a parameter event that is not per-note).
    pub const ANY: Note = Note { id: -1, port: -1, channel: -1, key: -1 };
}

/// What reaches a plugin between runs of samples, at its sample.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    NoteOn {
        note: Note,
        velocity: f64,
    },
    NoteOff {
        note: Note,
        velocity: f64,
        /// A MIDI note off, which has no note id: an instrument releases the oldest held voice of its key and channel
        /// alone ([`notes::Notes`] does), where a CLAP note off releases every one it names.
        midi: bool,
    },
    /// End the note now: a 2 to 5 ms fade, never a cut (docs/plugin-porting.md, "Behaving well").
    Choke(Note),
    /// A per-note expression (`clap_sys::events::CLAP_NOTE_EXPRESSION_*`); volume is linear, 0 to 4.
    Expression {
        note: Note,
        kind: i32,
        value: f64,
    },
    /// A parameter's new value. When `note` is [`Note::ANY`] the crate has already stored it in [`Params`].
    Param {
        id: u32,
        value: f64,
        note: Note,
    },
    /// A modulation offset for a parameter (CLAP_EVENT_PARAM_MOD).
    Modulation {
        id: u32,
        amount: f64,
        note: Note,
    },
    /// Any other short MIDI message (controllers, pitch bend, pressure).
    Midi {
        port: u16,
        data: [u8; 3],
    },
    /// The free-running beat position (`oscairn.beat`, with [`Plugin::BEAT_EVENTS`]) in CLAP_BEATTIME_FACTOR units,
    /// and the beats per minute it moves at.
    Beat {
        beats: i64,
        tempo: f64,
    },
    /// The part's key, scale and held chord changed (`oscairn.harmony`, with [`Plugin::HARMONY_EVENTS`]).
    Harmony(Harmony),
}

/// A part's harmony (`oscairn.harmony`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Harmony {
    /// The key's root, 0 (C) to 11.
    pub key_root: u8,
    /// The chord's root, 0 to 11; 0 with no chord.
    pub chord_root: u8,
    /// `sys::oscairn_chord_type`.
    pub chord_type: u8,
    /// The lowest held key's pitch class; 0 with no keys.
    pub chord_bass: u8,
    /// Bit n: the pitch class n semitones above `key_root` is in the scale.
    pub scale: u16,
    /// The keys held at the part's input: bit k of `held[k / 64]` for MIDI key k.
    pub held: [u64; 2],
}

impl From<sys::oscairn_harmony> for Harmony {
    fn from(h: sys::oscairn_harmony) -> Harmony {
        Harmony { key_root: h.key_root, chord_root: h.chord_root, chord_type: h.chord_type, chord_bass: h.chord_bass, scale: h.scale, held: h.held }
    }
}

/// An output lane of `oscairn.param-target`: what [`Block::param_target`] sends on, mapped by the user to another
/// plugin's parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lane {
    pub lane: u32,
    pub name: &'static str,
}

/// A feed of `oscairn.widget-data` (RFC 0051): numbers the plugin derives from its parameters or state (an envelope's
/// curve, a filter's response) that a layout widget names in its `data`. [`MainThread::feed_read`] answers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Feed {
    /// Its id, for [`MainThread::feed_read`] and [`Host::feed_changed`]; unique among the plugin's feeds.
    pub id: u32,
    /// The name a layout's `data` gives: at most 63 bytes, unique among the plugin's feeds.
    pub name: &'static str,
    /// The most numbers it has, 1 to 4,096; the plugin's feeds hold at most 16,384 together.
    pub max_length: u32,
    /// The numbers change with the plugin's own state, not only its parameters: the host reads them again only after
    /// [`Host::feed_changed`].
    pub follows_state: bool,
}

/// A channel of `oscairn.ui-channel` (RFC 0048): rich data between the plugin and its UI (meters, scopes, a list for a
/// browser), never state. The host leaves out a channel past ui-channel.h's limits; ids and names are unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiChannel {
    pub id: u32,
    pub name: &'static str,
    /// From the UI, received by [`MainThread::ui_receive`]; else to it, written by [`Host::ui_write`].
    pub to_plugin: bool,
    /// A queue of messages in order, the newest dropped when full; else the latest message alone, a newer one
    /// replacing it unread. A channel to the plugin is always a queue.
    pub queue: bool,
    /// Messages are native floats, each finite; else bytes the host does not read.
    pub floats: bool,
    /// The longest message in bytes, at most `sys::OSCAIRN_UI_CHANNEL_MAX_SIZE`.
    pub max_size: u32,
    /// Messages a second, at most `sys::OSCAIRN_UI_CHANNEL_MAX_RATE`.
    pub max_rate: u32,
}

/// What a [`Block::param_target`] does to its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetMode {
    /// The value, 0 to 1 over the target's range.
    Set,
    /// A modulation, -1 to 1 of the target's range.
    Modulate,
}

/// A page (`parent` 0) or a tab under one of the plugin's own editor layout (`oscairn.ui`). Ids are nonzero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tab {
    pub id: u32,
    pub parent: u32,
    /// At most 63 bytes.
    pub name: &'static str,
}

/// What `process` returns: whether the host may stop calling it (docs/plugin-porting.md, "Say when you are
/// silent"). Oscairn stops calling a plugin only on [`Status::Sleep`], until audio, an event or a transport change
/// comes for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Continue,
    ContinueIfNotQuiet,
    Tail,
    Sleep,
}

/// A run of samples, or an event's instant: the host's buffers between two events, the parameter values and the
/// output event queue. Everything here is the host's memory or atomics; nothing allocates.
pub struct Block<'a> {
    inputs: &'a [clap_sys::audio_buffer::clap_audio_buffer],
    outputs: &'a [clap_sys::audio_buffer::clap_audio_buffer],
    out: Option<&'a clap_output_events>,
    transport: Option<clap_event_transport>,
    params: &'a Params,
    start: u32,
    end: u32,
    rate: f64,
    steady_time: i64,
    frames: u32,                      // the host's whole block
    target_space: Option<u16>,        // oscairn.param-target's, when the host has it
    ring_out: Option<&'a [*mut f32]>, // four channels of the whole block
    context_outputs: &'a [clap_sys::audio_buffer::clap_audio_buffer], // stereo context buses (draft 5), 1-based
    active: [u64; 2],                 // the input and output ports the host activated, a bit each
    routed: u64,                      // the output ports the host has named active
}

impl<'a> Block<'a> {
    /// Samples in this run (0 while an event is delivered).
    pub fn frames(&self) -> usize {
        (self.end - self.start) as usize
    }
    /// Where this run starts in the host's block.
    pub fn offset(&self) -> u32 {
        self.start
    }
    pub fn rate(&self) -> f64 {
        self.rate
    }
    /// The host's sample clock at this run's start (CLAP steady_time, -1 when it has none).
    pub fn steady_time(&self) -> i64 {
        if self.steady_time < 0 {
            -1
        } else {
            self.steady_time + i64::from(self.start)
        }
    }
    pub fn params(&self) -> &Params {
        self.params
    }
    /// Parameter `id`'s value now.
    pub fn param(&self, id: u32) -> f64 {
        self.params.get(id)
    }
    pub fn transport(&self) -> Option<&clap_event_transport> {
        self.transport.as_ref()
    }
    pub fn output_ports(&self) -> usize {
        self.outputs.len()
    }
    pub fn input_ports(&self) -> usize {
        self.inputs.len()
    }
    /// Whether the host uses input `port`; always true without [`Plugin::PORT_ACTIVATION`].
    pub fn input_active(&self, port: usize) -> bool {
        port >= 64 || self.active[0] >> port & 1 != 0
    }
    /// As [`Block::input_active`], for output `port`: nothing need be rendered to one that is not active.
    pub fn output_active(&self, port: usize) -> bool {
        port >= 64 || self.active[1] >> port & 1 != 0
    }
    /// Whether the host has set output `port` active and not inactive since: unlike [`Block::output_active`], a port
    /// it never named is not, so a plugin routing sound to a port the host may not take plays it into main instead
    /// (docs/plugin-porting.md). Always false without [`Plugin::PORT_ACTIVATION`].
    pub fn output_routed(&self, port: usize) -> bool {
        port < 64 && self.routed >> port & 1 != 0
    }
    /// This run of the stereo pair the retiring sounds' main output is added into instead of the main port, when the
    /// host gave one ([`Plugin::RING_OUT`]): the sounds no channel plays, or, `fading`, those that
    /// [`contexts::Change::ChokeRetiring`] is fading out.
    pub fn ring_out(&mut self, fading: bool) -> Option<[&mut [f32]; 2]> {
        let pair = self.ring_out?.get(if fading { 2..4 } else { 0..2 })?;
        let (left, right, frames) = (pair[0], pair[1], self.frames());
        if left == right {
            return None;
        }
        // SAFETY: two distinct channels of the host's buffer for this block (ffi.rs checked them non-null), this run's
        // frames, borrowed through &mut self.
        Some([left, right].map(|p| unsafe { std::slice::from_raw_parts_mut(p.add(self.start as usize), frames) }))
    }
    /// This run of stereo shared context output bus `bus` (1-based, `1..=Plugin::CONTEXT_BUSES`) when the host
    /// provided context output buffers (`oscairn.sound-snapshots/draft-5`). Returns `None` for `bus == 0`, out-of-range
    /// buses, or when the host did not pass context outputs.
    pub fn context_output(&mut self, bus: u32) -> Option<[&mut [f32]; 2]> {
        let index = bus.checked_sub(1)? as usize;
        let buffer = self.context_outputs.get(index)?;
        if buffer.data32.is_null() || buffer.channel_count < 2 {
            return None;
        }
        // SAFETY: `buffer` is a valid host clap_audio_buffer with at least 2 channels (draft-5 contract).
        let (left, right) = unsafe { (*buffer.data32, *buffer.data32.add(1)) };
        if left.is_null() || right.is_null() || left == right {
            return None;
        }
        let frames = self.frames();
        // SAFETY: two distinct non-null channels of the host's buffer for this block, this run's frames, borrowed through &mut self.
        Some([left, right].map(|p| unsafe { std::slice::from_raw_parts_mut(p.add(self.start as usize), frames) }))
    }
    /// Output `port`'s channel count (0 for no such port).
    pub fn channels(&self, port: usize) -> usize {
        self.outputs.get(port).map_or(0, |b| b.channel_count as usize)
    }
    /// Input `port`'s channel count (0 for no such port).
    pub fn input_channels(&self, port: usize) -> usize {
        self.inputs.get(port).map_or(0, |b| b.channel_count as usize)
    }
    fn has_channel(buffer: &clap_sys::audio_buffer::clap_audio_buffer, channel: usize) -> bool {
        // SAFETY: data32 holds channel_count channel pointers (CLAP).
        !buffer.data32.is_null() && channel < buffer.channel_count as usize && !unsafe { *buffer.data32.add(channel) }.is_null()
    }
    /// Whether input `port` has a non-null `channel` pointer.
    pub fn input_has_channel(&self, port: usize, channel: usize) -> bool {
        self.inputs.get(port).is_some_and(|b| Self::has_channel(b, channel))
    }
    /// Whether output `port` has a non-null `channel` pointer.
    pub fn output_has_channel(&self, port: usize, channel: usize) -> bool {
        self.outputs.get(port).is_some_and(|b| Self::has_channel(b, channel))
    }
    fn channel(&self, buffer: &clap_sys::audio_buffer::clap_audio_buffer, channel: usize) -> Option<*mut f32> {
        if buffer.data32.is_null() || channel >= buffer.channel_count as usize {
            return None;
        }
        // SAFETY: data32 holds channel_count channel pointers (CLAP).
        let p = unsafe { *buffer.data32.add(channel) };
        (!p.is_null()).then(|| {
            // SAFETY: each channel holds the block's frames; start is within them.
            unsafe { p.add(self.start as usize) }
        })
    }
    /// One channel of an output port, for this run. Before the first run the crate copies each input port into the
    /// output port of the same index (and zeroes the outputs with no input), so an effect works in place here.
    pub fn output(&mut self, port: usize, channel: usize) -> Option<&mut [f32]> {
        let p = self.channel(self.outputs.get(port)?, channel)?;
        // SAFETY: the host's channel, this run's frames; borrowed through &mut self, so no other slice of it lives.
        Some(unsafe { std::slice::from_raw_parts_mut(p, self.frames()) })
    }
    /// The first N channels of an output port at once (`outputs::<2>(0)` for a stereo main port); None when the port
    /// has fewer or the host gave two of them the same memory.
    pub fn outputs<const N: usize>(&mut self, port: usize) -> Option<[&mut [f32]; N]> {
        let buffer = self.outputs.get(port)?;
        let mut pointers = [std::ptr::null_mut(); N];
        for c in 0..N {
            let p = self.channel(buffer, c)?;
            if pointers[..c].contains(&p) {
                return None;
            }
            pointers[c] = p;
        }
        let frames = self.frames();
        // SAFETY: N distinct host channels, this run's frames, borrowed through &mut self.
        Some(pointers.map(|p| unsafe { std::slice::from_raw_parts_mut(p, frames) }))
    }
    /// One channel of an input port, for a side chain; None when the host shares its memory with an output channel
    /// (in-place processing: the input is then already in that output).
    pub fn input(&self, port: usize, channel: usize) -> Option<&[f32]> {
        let p = self.channel(self.inputs.get(port)?, channel)?;
        let shared = self.outputs.iter().any(|b| (0..b.channel_count as usize).any(|c| self.channel(b, c) == Some(p)));
        // SAFETY: the host's channel, this run's frames, written by no output slice (checked above).
        (!shared).then(|| unsafe { std::slice::from_raw_parts(p.cast_const(), self.frames()) })
    }
    /// Tells the host a note and its tail have finished (CLAP_EVENT_NOTE_END) at `start + at`, capped at the block's
    /// frames (it may be the block's end). An instrument sends one for every note it ends, so the host stops
    /// charging it for the voice. False when the host's queue is full.
    pub fn note_end(&mut self, note: Note, at: u32) -> bool {
        self.push(&self.note(CLAP_EVENT_NOTE_END, note, 0.0, at))
    }
    /// Sends an event to the host at `start + at` (capped at the block's frames): a note, choke, expression or MIDI
    /// message on a note output port, or a parameter the plugin changed itself, which is stored in [`Params`] too when
    /// it is for every note. False when the host refuses it, for a parameter the table does not have or a value that
    /// is not finite, and for [`Event::Beat`] and [`Event::Harmony`], which only a host sends.
    pub fn send(&mut self, event: &Event, at: u32) -> bool {
        match *event {
            Event::NoteOn { note, velocity } => self.push(&self.note(CLAP_EVENT_NOTE_ON, note, velocity, at)),
            Event::NoteOff { note, velocity, .. } => self.push(&self.note(CLAP_EVENT_NOTE_OFF, note, velocity, at)),
            Event::Choke(note) => self.push(&self.note(CLAP_EVENT_NOTE_CHOKE, note, 0.0, at)),
            Event::Expression { note, kind, value } => self.push(&clap_event_note_expression {
                header: self.header::<clap_event_note_expression>(CLAP_EVENT_NOTE_EXPRESSION, at),
                expression_id: kind,
                note_id: note.id,
                port_index: note.port,
                channel: note.channel,
                key: note.key,
                value,
            }),
            Event::Param { id, value, note } => {
                if !value.is_finite() || self.params.index(id).is_none() {
                    return false;
                }
                let value = if note == Note::ANY && self.params.set_clamped(id, value) { self.params.get(id) } else { value };
                self.push(&clap_event_param_value {
                    header: self.header::<clap_event_param_value>(CLAP_EVENT_PARAM_VALUE, at),
                    param_id: id,
                    cookie: std::ptr::null_mut(),
                    note_id: note.id,
                    port_index: note.port,
                    channel: note.channel,
                    key: note.key,
                    value,
                })
            }
            Event::Modulation { id, amount, note } => {
                amount.is_finite()
                    && self.params.index(id).is_some()
                    && self.push(&clap_event_param_mod {
                        header: self.header::<clap_event_param_mod>(CLAP_EVENT_PARAM_MOD, at),
                        param_id: id,
                        cookie: std::ptr::null_mut(),
                        note_id: note.id,
                        port_index: note.port,
                        channel: note.channel,
                        key: note.key,
                        amount,
                    })
            }
            Event::Midi { port, data } => self.push(&clap_event_midi { header: self.header::<clap_event_midi>(CLAP_EVENT_MIDI, at), port_index: port, data }),
            Event::Beat { .. } | Event::Harmony(_) => false,
        }
    }
    /// Sends a whole System Exclusive message (0xF0 to 0xF7) on a note output port.
    pub fn send_sysex(&mut self, port: u16, data: &[u8], at: u32) -> bool {
        let header = self.header::<clap_event_midi_sysex>(CLAP_EVENT_MIDI_SYSEX, at);
        u32::try_from(data.len()).is_ok_and(|size| self.push(&clap_event_midi_sysex { header, port_index: port, buffer: data.as_ptr(), size }))
    }
    /// Says the user began (or ended) turning parameter `id` in the plugin; its values between go by [`Block::send`].
    pub fn gesture(&mut self, id: u32, begin: bool, at: u32) -> bool {
        let type_ = if begin { CLAP_EVENT_PARAM_GESTURE_BEGIN } else { CLAP_EVENT_PARAM_GESTURE_END };
        self.params.index(id).is_some() && self.push(&clap_event_param_gesture { header: self.header::<clap_event_param_gesture>(type_, at), param_id: id })
    }
    /// Sends a value on output lane `lane` of [`Plugin::LANES`] (`oscairn.param-target`), for one note or
    /// [`Note::ANY`]. False when the host does not know the extension or refuses it, or `value` is not finite.
    pub fn param_target(&mut self, lane: u32, mode: TargetMode, value: f64, note: Note, at: u32) -> bool {
        let Some(space_id) = self.target_space.filter(|_| value.is_finite()) else { return false };
        let header = self.header::<sys::oscairn_event_param_target>(sys::OSCAIRN_EVENT_PARAM_TARGET as u16, at);
        self.push(&sys::oscairn_event_param_target {
            header: clap_event_header { space_id, ..header },
            lane,
            mode: match mode {
                TargetMode::Set => sys::oscairn_param_target_mode::OSCAIRN_PARAM_TARGET_SET,
                TargetMode::Modulate => sys::oscairn_param_target_mode::OSCAIRN_PARAM_TARGET_MODULATE,
            },
            note_id: note.id,
            port_index: note.port,
            channel: note.channel,
            key: note.key,
            value,
        })
    }
    /// The header of a core event T at `start + at`, capped at the block's frames.
    fn header<T>(&self, type_: u16, at: u32) -> clap_event_header {
        clap_event_header {
            size: std::mem::size_of::<T>() as u32,
            time: self.start.saturating_add(at).min(self.frames),
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_,
            flags: 0,
        }
    }
    fn note(&self, type_: u16, note: Note, velocity: f64, at: u32) -> clap_event_note {
        let header = self.header::<clap_event_note>(type_, at);
        clap_event_note { header, note_id: note.id, port_index: note.port, channel: note.channel, key: note.key, velocity }
    }
    /// Gives the host an event, T being a CLAP event that starts with its header.
    fn push<T>(&self, event: &T) -> bool {
        let Some(out) = self.out else { return false };
        // SAFETY: the host's queue, during its process or flush call; the event is copied before try_push returns.
        out.try_push.is_some_and(|push| unsafe { push(out, std::ptr::from_ref(event).cast()) })
    }
}

/// The plugin binary's path, as the host gave it to `clap_entry.init` (a bundle's folder on macOS), to find files
/// shipped beside it.
pub fn plugin_path() -> Option<&'static Path> {
    ffi::PLUGIN_PATH.get().map(PathBuf::as_path)
}

/// The host, as a plugin may call it. `request_process` and `request_callback` are for any thread; `resolve` is
/// main-thread only.
#[derive(Clone, Copy, Debug)]
pub struct Host(*const clap_sys::host::clap_host);
// SAFETY: a clap_host is the host's for the plugin's life; which of its calls a thread may make is CLAP's rule,
// documented on each method.
unsafe impl Send for Host {}
// SAFETY: as Send.
unsafe impl Sync for Host {}

impl Host {
    /// Asks for a process call even while the plugin sleeps (a NOTE_END owed after a state load).
    pub fn request_process(&self) {
        // SAFETY: the host's table; request_process is thread-safe (CLAP).
        unsafe {
            if let Some(f) = (*self.0).request_process {
                f(self.0)
            }
        }
    }
    /// Asks for a full restart (deactivate and activate again), for example after latency changed while active.
    pub fn request_restart(&self) {
        // SAFETY: the host's table; request_restart is thread-safe (CLAP).
        unsafe {
            if let Some(f) = (*self.0).request_restart {
                f(self.0)
            }
        }
    }
    /// Asks for [`Plugin::on_main_thread`] on the main thread.
    pub fn request_callback(&self) {
        // SAFETY: as request_process.
        unsafe {
            if let Some(f) = (*self.0).request_callback {
                f(self.0)
            }
        }
    }
    /// [main-thread, being-activated] Tells the host that [`Plugin::latency`] changed. While already active, call
    /// [`Host::request_restart`] instead.
    pub fn latency_changed(&self) {
        let changed =
            self.extension::<clap_sys::ext::latency::clap_host_latency>(clap_sys::ext::latency::CLAP_EXT_LATENCY.to_bytes_with_nul()).and_then(|e| e.changed);
        if let Some(f) = changed {
            // SAFETY: the host's table, during activation on the main thread (CLAP's rule).
            unsafe { f(self.0) }
        }
    }
    /// [audio-thread] Tells the host that [`Plugin::tail`] changed.
    pub fn tail_changed(&self) {
        let changed = self.extension::<clap_sys::ext::tail::clap_host_tail>(clap_sys::ext::tail::CLAP_EXT_TAIL.to_bytes_with_nul()).and_then(|e| e.changed);
        if let Some(f) = changed {
            // SAFETY: the host's table, on the audio thread (CLAP's rule).
            unsafe { f(self.0) }
        }
    }
    /// [main-thread] Tells the host to read the parameters again (`clap_sys::ext::params::CLAP_PARAM_RESCAN_*`):
    /// RESCAN_INFO after [`Plugin::param_default`] changed, RESCAN_VALUES after the plugin set values itself.
    pub fn rescan_params(&self, flags: u32) {
        let rescan =
            self.extension::<clap_sys::ext::params::clap_host_params>(clap_sys::ext::params::CLAP_EXT_PARAMS.to_bytes_with_nul()).and_then(|e| e.rescan);
        if let Some(f) = rescan {
            // SAFETY: the host's table, on the main thread (the caller's, CLAP's rule for rescan).
            unsafe { f(self.0, flags) }
        }
    }
    /// [thread-safe] Asks for a parameter flush or a block, so a parameter the plugin changed reaches the host.
    pub fn request_flush(&self) {
        let flush =
            self.extension::<clap_sys::ext::params::clap_host_params>(clap_sys::ext::params::CLAP_EXT_PARAMS.to_bytes_with_nul()).and_then(|e| e.request_flush);
        if let Some(f) = flush {
            // SAFETY: the host's table; request_flush is for any thread but the audio thread's process (CLAP).
            unsafe { f(self.0) }
        }
    }
    /// [audio-thread] A message on one of [`Plugin::UI_CHANNELS`] to the UI, from `render` (or `event`); the host copies
    /// it before this returns, without waiting or allocating. False when it was not taken: no UI reads the channel, the
    /// message is too long or not finite, a queue is full, or the host has no `oscairn.ui-channel`.
    pub fn ui_write(&self, id: u32, data: &[u8]) -> bool {
        let write = self.extension::<sys::oscairn_host_ui_channel>(sys::OSCAIRN_EXT_UI_CHANNEL).and_then(|e| e.write);
        let Some(write) = write.filter(|_| data.len() <= sys::OSCAIRN_UI_CHANNEL_MAX_SIZE as usize) else { return false };
        // SAFETY: the host's table, from process() (this method's contract), with our message for the call.
        unsafe { write(self.0, id, data.as_ptr().cast(), data.len() as u32) }
    }
    /// [audio-thread] [`Host::ui_write`] for a channel of floats.
    pub fn ui_write_floats(&self, id: u32, data: &[f32]) -> bool {
        // SAFETY: f32 has no padding, and u8 no alignment.
        self.ui_write(id, unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) })
    }
    /// [thread-safe] Whether a UI reads the channel now: false, and nothing written would be taken, so a plugin need not
    /// compute it.
    pub fn ui_is_open(&self, id: u32) -> bool {
        let open = self.extension::<sys::oscairn_host_ui_channel>(sys::OSCAIRN_EXT_UI_CHANNEL).and_then(|e| e.is_open);
        // SAFETY: the host's table, thread-safe.
        open.is_some_and(|f| unsafe { f(self.0, id) })
    }
    /// [main-thread] Tells the host the plugin's state changed by something other than a parameter, so it is saved.
    pub fn mark_dirty(&self) {
        let dirty =
            self.extension::<clap_sys::ext::state::clap_host_state>(clap_sys::ext::state::CLAP_EXT_STATE.to_bytes_with_nul()).and_then(|e| e.mark_dirty);
        if let Some(f) = dirty {
            // SAFETY: the host's table, on the main thread (this method's contract).
            unsafe { f(self.0) }
        }
    }
    /// [thread-safe] Writes to the host's log at `severity` (`clap_sys::ext::log::CLAP_LOG_*`). It allocates, so not
    /// from the audio thread.
    pub fn log(&self, severity: i32, message: &str) {
        let log = self.extension::<clap_sys::ext::log::clap_host_log>(clap_sys::ext::log::CLAP_EXT_LOG.to_bytes_with_nul()).and_then(|e| e.log);
        if let (Some(f), Ok(message)) = (log, CString::new(message.replace('\0', " "))) {
            // SAFETY: the host's table and our NUL-terminated text, live through the call.
            unsafe { f(self.0, severity, message.as_ptr()) }
        }
    }
    /// [main-thread] The harmony of the last [`Event::Harmony`] the host sent; None before the first, and without
    /// [`Plugin::HARMONY_EVENTS`].
    pub fn harmony(&self) -> Option<Harmony> {
        let get = self.extension::<sys::oscairn_host_harmony>(sys::OSCAIRN_EXT_HARMONY).and_then(|e| e.get)?;
        let mut h = sys::oscairn_harmony::default();
        // SAFETY: the host's table and our structure, on the main thread (this method's contract).
        unsafe { get(self.0, &mut h) }.then(|| h.into())
    }
    /// [main-thread] The installed library items of `type_` whose document version is at most `max_version` (0: any),
    /// by name (`oscairn.assets` draft 5); empty from a host without it.
    pub fn items(&self, type_: &str, max_version: u32) -> Vec<Item> {
        // Draft 5's id only: an older host's table ends before these two.
        let ext = self.extension::<sys::oscairn_host_assets>(sys::OSCAIRN_EXT_ASSETS);
        let Some((count, get)) = ext.and_then(|e| Some((e.item_count?, e.item_get?))) else { return Vec::new() };
        let Ok(type_) = CString::new(type_) else { return Vec::new() };
        // SAFETY: the host's calls with our NUL-terminated text and structure, on the main thread (this method's contract).
        unsafe {
            (0..count(self.0, type_.as_ptr(), max_version).min(sys::OSCAIRN_ITEMS_MAX))
                .filter_map(|i| {
                    let mut item = sys::oscairn_item::default();
                    get(self.0, i, &mut item).then(|| Item::from_raw(&item))
                })
                .collect()
        }
    }
    /// [thread-safe] Tells the host that feed `id`'s numbers changed ([`Feed::follows_state`]), so a widget showing it
    /// reads it again. A flag in the host: allocates nothing and waits for nothing, so the audio thread may call it.
    pub fn feed_changed(&self, id: u32) {
        let changed = self.extension::<sys::oscairn_host_widget_data>(sys::OSCAIRN_EXT_WIDGET_DATA).and_then(|e| e.feed_changed);
        if let Some(f) = changed {
            // SAFETY: the host's table; feed_changed is for any thread (widget-data.h).
            unsafe { f(self.0, id) }
        }
    }
    /// [main-thread] Asks the host to resize the editor's window (`clap.host-gui`); false if it will not.
    pub fn gui_request_resize(&self, width: u32, height: u32) -> bool {
        use clap_sys::ext::gui::{clap_host_gui, CLAP_EXT_GUI};
        let f = self.extension::<clap_host_gui>(CLAP_EXT_GUI.to_bytes_with_nul()).and_then(|e| e.request_resize);
        // SAFETY: the host's table, on its main thread (the caller's).
        f.is_some_and(|f| unsafe { f(self.0, width, height) })
    }
    /// [main-thread] Tells the host a floating editor's window was closed by the user; `destroyed`: the editor is gone
    /// too, and the host should destroy its GUI.
    pub fn gui_closed(&self, destroyed: bool) {
        use clap_sys::ext::gui::{clap_host_gui, CLAP_EXT_GUI};
        if let Some(f) = self.extension::<clap_host_gui>(CLAP_EXT_GUI.to_bytes_with_nul()).and_then(|e| e.closed) {
            // SAFETY: as gui_request_resize.
            unsafe { f(self.0, destroyed) }
        }
    }
    /// The host's own table, for an extension this has no method for (`sys` and `clap_sys` have their types).
    pub fn as_ptr(&self) -> *const clap_sys::host::clap_host {
        self.0
    }
    /// The id the host gives the event space `name`, or None when it does not know it. [main-thread]
    fn event_space(&self, name: &CStr) -> Option<u16> {
        use clap_sys::ext::event_registry::{clap_host_event_registry, CLAP_EXT_EVENT_REGISTRY};
        let query = self.extension::<clap_host_event_registry>(CLAP_EXT_EVENT_REGISTRY.to_bytes_with_nul()).and_then(|e| e.query)?;
        let mut id = CLAP_CORE_EVENT_SPACE_ID;
        // SAFETY: the host's table, our NUL-terminated name and out value.
        (unsafe { query(self.0, name.as_ptr(), &mut id) } && id != CLAP_CORE_EVENT_SPACE_ID).then_some(id)
    }
    fn extension<T>(&self, id: &[u8]) -> Option<&T> {
        // SAFETY: the host's table; get_extension takes a NUL-terminated id (the sys constants are).
        unsafe { (*self.0).get_extension.map(|f| f(self.0, id.as_ptr().cast()).cast::<T>()).and_then(|p| p.as_ref()) }
    }
    /// [main-thread] A local, verified path for an asset (`oscairn.assets`, RFC 0009), and the asset with its
    /// SHA-256 filled in when it had none. Err with the host's reason, or when the host has no `oscairn.assets`.
    pub fn resolve(&self, asset: &Asset) -> Result<(std::path::PathBuf, Asset), String> {
        let ext = [sys::OSCAIRN_EXT_ASSETS.as_slice(), sys::OSCAIRN_EXT_ASSETS_DRAFT_3, sys::OSCAIRN_EXT_ASSETS_DRAFT_2, sys::OSCAIRN_EXT_ASSETS_DRAFT_1]
            .into_iter()
            .find_map(|id| self.extension::<sys::oscairn_host_assets>(id));
        let resolve = ext.and_then(|e| e.resolve).ok_or("the host resolves no assets (oscairn.assets)")?;
        let mut reference = asset.to_ref()?;
        let mut path = vec![0 as std::ffi::c_char; 4096];
        let mut message = [0 as std::ffi::c_char; 512];
        // SAFETY: the host's call with its buffers' true capacities, on the main thread (this method's contract).
        let ok = unsafe { resolve(self.0, &mut reference, path.as_mut_ptr(), path.len() as u32, message.as_mut_ptr(), message.len() as u32) };
        if !ok {
            return Err(text(&message));
        }
        let mut resolved = asset.clone();
        resolved.sha256 = text(&reference.sha256);
        Ok((std::path::PathBuf::from(text(&path)), resolved))
    }
}

/// A C string in a fixed array, up to its NUL.
fn text(chars: &[std::ffi::c_char]) -> String {
    let bytes: Vec<u8> = chars.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Copies `s` into a fixed C array with its NUL; false when it does not fit.
fn copy(s: &str, to: &mut [std::ffi::c_char]) -> bool {
    let fits = s.len() < to.len();
    let n = s.floor_char_boundary(to.len().saturating_sub(1));
    for (d, b) in to.iter_mut().zip(&s.as_bytes()[..n]) {
        *d = *b as std::ffi::c_char;
    }
    if let Some(end) = to.get_mut(n) {
        *end = 0;
    }
    fits
}

/// A sound asset the plugin's state uses (RFC 0009): a library, a path in it and its SHA-256 (64 lowercase hex digits,
/// or empty when not known yet), or a sample or waveform by id (`path` "sample:<id>" or "waveform:<id>", `library`
/// empty). State keeps these, never local paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asset {
    pub library: String,
    pub path: String,
    pub sha256: String,
    /// The plugin plays without it (it keeps a fallback): the host loads it with this asset missing.
    pub optional: bool,
}

impl Asset {
    fn to_ref(&self) -> Result<sys::oscairn_asset_ref, String> {
        let mut r = sys::oscairn_asset_ref { library: [0; 64], path: [0; 1024], sha256: [0; 65] };
        if copy(&self.library, &mut r.library) && copy(&self.path, &mut r.path) && copy(&self.sha256, &mut r.sha256) {
            Ok(r)
        } else {
            Err(format!("asset reference too long: {}/{}", self.library, self.path))
        }
    }
}

/// An installed library item (`oscairn.assets` draft 5, RFC 0052).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub type_: String,
    pub id: String,
    pub name: String,
    /// Its contents' SHA-256 as the host computed it.
    pub sha256: String,
    /// The library holding it; empty for the user's own storage.
    pub library: String,
    /// Its document, read-only.
    pub path: PathBuf,
    pub version: u32,
}

impl Item {
    fn from_raw(i: &sys::oscairn_item) -> Item {
        Item {
            type_: text(&i.type_),
            id: text(&i.id),
            name: text(&i.name),
            sha256: text(&i.sha256),
            library: text(&i.library),
            path: text(&i.path).into(),
            version: i.version,
        }
    }
}

/// What the host may ask on the main thread while a block is being processed: the item choice, and value texts that
/// depend on the instance. A [`Plugin`] method could not answer then without silencing the block (`&mut self` is held
/// by it), so the plugin gives out this object, sharing what it needs with the audio side by atomics or a queue the
/// audio thread never waits on. Return it from [`Plugin::main_thread`].
pub trait MainThread: Send + Sync {
    /// A value's text when it is not [`Plugin::value_to_text`]'s: a loaded model's name.
    fn value_to_text(&self, _id: u32, _value: f64) -> Option<String> {
        None
    }
    /// The other way; None leaves the text to [`Plugin::text_to_value`].
    fn text_to_value(&self, _id: u32, _text: &str) -> Option<f64> {
        None
    }
    /// The user chose `item` in the layout's item picker `picker`, of type `type_`; None is the plugin's built-in
    /// model, which is never refused (`oscairn.item-choice`, with [`Plugin::ITEM_CHOICE`]). Read and check it here,
    /// play it from one of the next blocks, and keep picker, type, id and SHA-256 in the state; `params` may be set to
    /// go with it (then call [`Host::rescan_params`]). On Ok the crate tells the host the state changed; on Err change
    /// nothing: the reason is shown to the user.
    fn set_item(&self, _picker: &str, _type_: &str, _item: Option<&Item>, _params: &Params) -> Result<(), String> {
        Err("no such picker".into())
    }
    /// The id and SHA-256 of `picker`'s item; None for the built-in model or a picker there is not.
    fn item(&self, _picker: &str) -> Option<(String, String)> {
        None
    }
    /// Writes feed `id`'s current numbers ([`Plugin::FEEDS`]) to the start of `out` and returns how many; `out` is
    /// never longer than the feed's `max_length`, and what is past the returned count is ignored. Quick and
    /// allocation-free: it may run beside a block, so numbers the audio thread makes come by atomics or a buffer it
    /// never waits on. 0 for an id that is not a feed.
    fn feed_read(&self, _id: u32, _out: &mut [f32]) -> usize {
        0
    }
    /// A message from the UI on one of [`Plugin::UI_CHANNELS`] to the plugin, checked by the host against the channel
    /// (no longer than its max_size, floats finite, within its rate). Hand what `render` needs of it over without a
    /// lock the audio thread waits on.
    fn ui_receive(&self, _id: u32, _data: &[u8]) {}
    /// [main-thread] A new editor for the host's `clap.gui` create ([`Plugin::GUI`]): in the host's window, or in a
    /// window of its own when `floating`; it edits the parameters through `controls` ([`gui::Module`] runs a UI
    /// module built from the Oscairn elements). None refuses it.
    fn editor(&self, _floating: bool, _controls: gui::Controls) -> Option<Box<dyn gui::Editor>> {
        None
    }
}

/// A sound context's parameter value, as the host prepares one and reads it back.
pub type SoundParameter = sys::oscairn_sound_parameter;
/// An FM algorithm's routing, for [`Plugin::algorithm`].
pub type Algorithm = sys::oscairn_fm_algorithm;
/// What activating allocates (`oscairn.memory`, RFC 0025): bytes once per instance, per context, and of assets.
pub type Memory = sys::oscairn_memory;
/// An effect context's shared and per-context resource report (`oscairn.effect-contexts`).
pub type EffectResources = sys::oscairn_effect_resources;
/// A sound context's voice settings from the host (`oscairn.voice-budget`'s set_limits).
pub type VoiceContext = sys::oscairn_voice_budget_context;
/// A sounding note, for the voice budget's `notes` report.
pub type VoiceNote = sys::oscairn_voice_budget_note;
/// A context's least important voices, for the voice budget's draft-2 `importance` report (RFC 0046).
pub type VoiceImportance = sys::oscairn_voice_budget_importance;

/// Whether the host is rendering in real time or offline (`clap.render`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderMode {
    Realtime,
    Offline,
}

/// A CLAP plugin. Every method has a default but [`Plugin::new`] and [`Plugin::render`].
///
/// Threads: `new`, `activate`, `deactivate`, `save`, `load`, `memory` and `assets` run on the main thread;
/// `event`, `render`, `status`, `reset` and the voice budget calls on the audio thread. The crate never runs two of
/// them at once on one instance, so `&mut self` is safe: a main-thread call that comes while a block is being
/// processed (CLAP allows a state save then) waits for the block to end, and a block that would start while one runs
/// is output as silence instead of waiting (Oscairn never does either: it keeps control calls and blocks apart).
pub trait Plugin: Sized + Send + 'static {
    const DESCRIPTOR: Descriptor;
    const PARAMS: &'static [Param] = &[];
    const AUDIO_INPUTS: &'static [AudioPort] = &[];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[];
    const NOTE_INPUTS: &'static [NotePort] = &[];
    const NOTE_OUTPUTS: &'static [NotePort] = &[];
    /// The version of what [`Plugin::save`] writes. Raise it when that changes, and keep [`Plugin::load`] reading
    /// every older one: RFC 0043's claim (`oscairn-sign plugin-package --opens-state-from`) promises it.
    const STATE_VERSION: u32 = 1;

    /// Offer `oscairn.memory` ([`Plugin::memory`]).
    const DECLARES_MEMORY: bool = false;
    /// Offer `oscairn.effect-contexts` ([`Plugin::create_effect_context`] and [`Plugin::effect_resources`]).
    const EFFECT_CONTEXTS: bool = false;
    /// Offer `clap.render` ([`Plugin::has_hard_realtime_requirement`] and [`Plugin::set_render_mode`]).
    const RENDER_MODE: bool = false;
    /// Offer `oscairn.asset-dependencies` ([`Plugin::assets`]).
    const LISTS_ASSETS: bool = false;
    /// Offer `oscairn.voice-budget` draft 1: [`Plugin::set_voice_limits`], [`Plugin::active_voices`] and
    /// [`Plugin::voice_notes`].
    const VOICE_BUDGET: bool = false;
    /// With [`Plugin::VOICE_BUDGET`], offer draft 2 too: [`Plugin::voice_importance`].
    const VOICE_IMPORTANCE: bool = false;
    /// Every voice follows CLAP_NOTE_EXPRESSION_VOLUME, so the host's own fade before a choke works.
    const HONORS_VOLUME: bool = false;
    /// Offer `oscairn.item-choice`, answered by [`Plugin::main_thread`]'s object.
    const ITEM_CHOICE: bool = false;
    /// Offer `clap.preset-load` ([`Plugin::load_preset`]).
    const PRESET_LOAD: bool = false;
    /// Offer `clap.audio-ports-activation`: [`Block::input_active`] and [`Block::output_active`] say which ports the
    /// host uses.
    const PORT_ACTIVATION: bool = false;
    /// Offer `oscairn.sound-contexts`, answered by [`Plugin::sound_contexts`]'s object. Its snapshot is the plugin's
    /// state, so [`Plugin::save_state`] and [`Plugin::load_foreign`] must hold every sound, not the parameters alone.
    const SOUND_CONTEXTS: bool = false;
    /// Offer sound contexts prepared from the plugin's presets ([`contexts::Sounds::preset`]).
    const PRESET_CONTEXTS: bool = false;
    /// With [`Plugin::SOUND_CONTEXTS`], offer `oscairn.sound-snapshots` ([`contexts::Sounds::read_snapshot`]).
    const SOUND_SNAPSHOTS: bool = false;
    /// With [`Plugin::SOUND_SNAPSHOTS`], the plugin renders retiring sounds into [`Block::ring_out`] and fades them on
    /// [`contexts::Change::ChokeRetiring`].
    const RING_OUT: bool = false;
    /// With [`Plugin::SOUND_SNAPSHOTS`], one sound can be saved and read alone ([`Plugin::save_sound`] and
    /// [`contexts::Sounds::values`]), so a host may share the instance between parts.
    const SAVES_SOUNDS: bool = false;
    /// With [`Plugin::SOUND_SNAPSHOTS`], how many stereo shared context output buses (`1..=CONTEXT_BUSES`, capped at
    /// 64) the plugin supports outside its CLAP audio output ports (`oscairn.sound-snapshots/draft-5`), accessed via
    /// [`Block::context_output`]. Zero when unused.
    const CONTEXT_BUSES: u32 = 0;
    /// Ask the host for [`Event::Beat`] at the start of every block.
    const BEAT_EVENTS: bool = false;
    /// Ask the host for [`Event::Harmony`], and so [`Host::harmony`].
    const HARMONY_EVENTS: bool = false;
    /// The output lanes of `oscairn.param-target`, sent on with [`Block::param_target`].
    const LANES: &'static [Lane] = &[];
    /// The feeds of `oscairn.widget-data` (RFC 0051), at most 16, answered by [`Plugin::main_thread`]'s
    /// [`MainThread::feed_read`]. Empty: the extension is not offered.
    const FEEDS: &'static [Feed] = &[];
    /// The channels of `oscairn.ui-channel` (RFC 0048): written with [`Host::ui_write`], received by
    /// [`MainThread::ui_receive`]. Empty: the extension is not offered.
    const UI_CHANNELS: &'static [UiChannel] = &[];
    /// How the plugin's editor shows in a host (`clap.gui`), made by [`MainThread::editor`]; [`gui::Gui::NONE`]: not
    /// offered.
    const GUI: gui::Gui = gui::Gui::NONE;
    /// The editor's pages and tabs in order (`oscairn.ui`): at most 16 pages of 16 tabs. [`Param::tab`] puts a
    /// parameter on one. Empty: they come from the module paths.
    const TABS: &'static [Tab] = &[];
    /// Apply every event before rendering the block, ignoring CLAP event times (the C++ Split and
    /// Join do: a parameter change inside the block applies to the whole block). `render` is called
    /// once for the whole block; `event` receives every event first with an empty run.
    const EVENTS_BEFORE_RENDER: bool = false;
    /// Apply a parameter event's value with [`Params::set_clamped`] (clamp, then round a stepped value) rather than
    /// [`Params::set`] (round, then clamp).
    const CLAMP_BEFORE_ROUND: bool = false;
    /// Whether [`Plugin::param_default`] or [`Plugin::param_hidden`] can differ from the table. False: the host's
    /// parameter info and hints are answered from the table alone, without waiting for a block in progress.
    const DYNAMIC_PARAM_INFO: bool = true;

    /// [main-thread] A new instance with every parameter at its default. Allocate here or in `activate`, never in
    /// `render`.
    fn new(host: Host) -> Self;
    /// [main-thread] Whether this plugin accepts activation at `rate` (by default 1 Hz to 768 kHz).
    fn accepts_rate(rate: f64) -> bool {
        (1.0..=768_000.0).contains(&rate)
    }
    /// [main-thread] Size rate-dependent buffers and clear voices and tails: a host activates again at a new rate,
    /// and an instance that has played must sound as a fresh one.
    fn activate(&mut self, _rate: f64, _max_frames: u32) {}
    fn deactivate(&mut self) {}
    /// [audio-thread] End every voice at once, keep the parameter values; a note in the next block must sound.
    fn reset(&mut self) {}
    /// [audio-thread] An event at its own sample time (even when it comes after a later-timed event), before the
    /// run of samples that follows it.
    fn event(&mut self, _event: &Event, _block: &mut Block) {}
    /// [audio-thread] A whole System Exclusive message on a note port, at its own sample time; `data` lives for the call.
    fn sysex(&mut self, _port: u16, _data: &[u8], _block: &mut Block) {}
    /// [audio-thread] A block begins, before its first event: apply what the main thread queued
    /// ([`contexts::Playing::next_change`]) and give up the voices past a limit. With [`Plugin::SOUND_CONTEXTS`] a
    /// parameter flush calls it too, before its events, with a block of no ports or frames.
    fn begin_block(&mut self, _block: &mut Block) {}
    /// [audio-thread] Renders one run of samples between two events. The crate calls it once at the end of every
    /// block for the remaining run, possibly with zero frames; events outside the core event space are ignored.
    fn render(&mut self, block: &mut Block);
    /// [audio-thread] Whether the host's audio buffers fit this plugin; false makes `process` return
    /// CLAP_PROCESS_ERROR without touching the outputs.
    fn buffers_ok(&self, _block: &Block) -> bool {
        true
    }
    /// [audio-thread] After the block: [`Status::Sleep`] when the plugin makes no sound until something comes for it
    /// (no voice, no tail). `input_silent`: every input sample of the block was zero (true with no inputs).
    fn status(&self, _input_silent: bool) -> Status {
        Status::Continue
    }
    /// [main-thread] The object that answers the host while a block runs, asked once when the plugin is made.
    fn main_thread(&self) -> Option<Arc<dyn MainThread>> {
        None
    }
    /// [main-thread] The plugin's [`contexts::Sounds`], asked once when it is made ([`Plugin::SOUND_CONTEXTS`]).
    fn sound_contexts(&self) -> Option<Arc<dyn contexts::SoundContexts>> {
        None
    }
    /// [main-thread, no block running] Writes a whole state holding only sound `id`, as its default played by every
    /// channel on the main output ([`Plugin::SAVES_SOUNDS`]); false for an unknown id.
    fn save_sound(&self, _id: u32, _out: &mut Vec<u8>) -> bool {
        false
    }
    /// [main-thread] Loads one of the plugin's presets ([`Plugin::PRESET_LOAD`]). `params` is at the defaults; on Err
    /// the crate puts it back as it was.
    fn load_preset(&mut self, _location: PresetLocation, _key: Option<&str>, _params: &Params) -> Result<(), String> {
        Err("no such preset".into())
    }
    /// [main-thread] What [`Plugin::request_callback`](Host::request_callback) asked for.
    fn on_main_thread(&mut self) {}

    /// [main-thread] Writes the whole saved state in this plugin's own format (for a plugin whose
    /// non-SDK build saved its own format), from the current parameter values. Return false to let
    /// the crate save the parameters and [`Plugin::save`]'s body in its own format.
    fn save_state(&self, _params: &Params, _out: &mut Vec<u8>) -> bool {
        false
    }
    /// [main-thread] The state beyond the parameter values (which the crate saves itself), in this plugin's own
    /// format, version [`Plugin::STATE_VERSION`]. Deterministic, the same on every CPU architecture.
    fn save(&self, _body: &mut Vec<u8>) {}
    /// [main-thread] A saved state: `version` is the [`Plugin::STATE_VERSION`] that wrote `body`, and `params`
    /// already holds its values (every parameter it did not name at its default). Keep nothing from the last state
    /// that this one does not set. On Err the crate puts the parameters back as they were.
    fn load(&mut self, _version: u32, _body: &[u8], _params: &Params) -> Result<(), String> {
        Ok(())
    }
    /// [main-thread] A state this crate did not write (one a plugin's earlier, non-SDK build saved), whole; `params`
    /// is at the defaults. A port to this crate reads its old states here.
    fn load_foreign(&mut self, _bytes: &[u8], _params: &Params) -> Result<(), String> {
        Err("not a state this plugin saved".into())
    }
    /// [main-thread] Parameter `id`'s default when it is not the table's: a plugin whose models set defaults returns
    /// the loaded model's here, and calls [`Host::rescan_params`] with CLAP_PARAM_RESCAN_INFO when it changes.
    /// Clamped to the parameter's range.
    fn param_default(&self, _id: u32) -> Option<f64> {
        None
    }
    /// [main-thread] Whether parameter `id` is hidden (`CLAP_PARAM_IS_HIDDEN`) when it differs from the table's
    /// `.hidden()` flag: `Some(true)` hides it and its `oscairn.ui` hint, `Some(false)` shows it, `None` keeps the
    /// table's flag. Call
    /// [`Host::rescan_params`] with CLAP_PARAM_RESCAN_INFO when it changes.
    fn param_hidden(&self, _id: u32) -> Option<bool> {
        None
    }
    /// [main-thread] How long the envelope stage of the time or rate parameter `id` takes at `value`, in seconds
    /// (`oscairn.ui`), so its curve is drawn by time; None when it has none. Approximate is enough.
    fn seconds(_id: u32, _value: f64) -> Option<f64> {
        None
    }
    /// [main-thread] The operator routing of the algorithm parameter `id` at `value` (`oscairn.ui`).
    fn algorithm(_id: u32, _value: u32) -> Option<Algorithm> {
        None
    }
    /// [main-thread, or a [`gui::Module`]'s thread] A value's text; the default is [`Param::text`]. Return Err(()) to
    /// refuse the value.
    #[allow(clippy::result_unit_err)] // there is nothing to say: CLAP takes only false
    fn value_to_text(id: u32, value: f64) -> Result<String, ()> {
        Self::PARAMS.iter().find(|p| p.id == id).map(|p| p.text(value)).ok_or(())
    }
    /// [main-thread] Parameter `id`'s value from `text`; the default is [`Param::parse`]. Return Err(()) to refuse.
    #[allow(clippy::result_unit_err)]
    fn text_to_value(id: u32, text: &str) -> Result<f64, ()> {
        Self::PARAMS.iter().find(|p| p.id == id).and_then(|p| p.parse(text)).ok_or(())
    }

    /// [main-thread, being-activated or active] Latency in samples (`clap.latency`); 0 when none.
    fn latency(&self) -> u32 {
        0
    }
    /// [main-thread or audio-thread] Tail length in samples (`clap.tail`); 0 when none, `>= i32::MAX as u32` for
    /// infinite. Must not allocate or lock.
    fn tail(&self) -> u32 {
        0
    }
    /// [main-thread] Whether the plugin requires real-time processing (`clap.render`, when [`Plugin::RENDER_MODE`] is
    /// set).
    fn has_hard_realtime_requirement(&self) -> bool {
        false
    }
    /// [main-thread] Applies a rendering mode (`clap.render`, when [`Plugin::RENDER_MODE`] is set). Return false if
    /// the mode cannot be applied.
    fn set_render_mode(&mut self, _mode: RenderMode) -> bool {
        true
    }
    /// [main-thread] Creates a sibling effect context sharing this instance's engine state (for example via `Arc`),
    /// with its own `host`, parameters and lifecycle (`oscairn.effect-contexts`, when [`Plugin::EFFECT_CONTEXTS`] is
    /// set). Return None when capacity is exhausted or unsupported.
    fn create_effect_context(&self, _host: Host) -> Option<Self> {
        None
    }
    /// [main-thread] Shared and per-context memory usage, context capacity and prepared count (including this
    /// instance), and whether the tail is still active (`oscairn.effect-contexts`).
    fn effect_resources(&self) -> Option<EffectResources> {
        None
    }

    /// [main-thread] What activating at this rate and block size would allocate for the current state, without
    /// allocating it; None when not known.
    fn memory(&self, _rate: f64, _max_frames: u32) -> Option<Memory> {
        None
    }
    /// [main-thread] Every asset the current state uses.
    fn assets(&self, _out: &mut Vec<Asset>) {}

    /// [audio-thread] The voices the instance may keep from the next block on (0: as many as it holds), and each
    /// context's settings; give up the voices past them at the start of the next block, faded.
    fn set_voice_limits(&mut self, _limit: u32, _contexts: &[VoiceContext]) {}
    /// [audio-thread] The voices sounding now, fading ones included, and one voice's cost estimate in microseconds a
    /// block (0: none).
    fn active_voices(&self) -> (u32, f64) {
        (0, 0.0)
    }
    /// [audio-thread] Each sounding note; returns how many it wrote.
    fn voice_notes(&self, _out: &mut [VoiceNote]) -> usize {
        0
    }
    /// [audio-thread] Each sounding context's least important voices (voice-budget.h says the order); returns how
    /// many contexts it wrote.
    fn voice_importance(&self, _out: &mut [VoiceImportance]) -> usize {
        0
    }
}

/// Exports plugins as this binary's `clap_entry`: `oscairn_plugin::entry!(Gain, Sine);` once, at the crate's root
/// (a `cdylib`). One binary may hold several plugins; each needs its own id. `entry!(Synth; presets = Factory);` also
/// exports a preset provider ([`Presets`]).
#[macro_export]
macro_rules! entry {
    ($($plugin:ty),+ $(,)? $(; presets = $presets:ty)?) => {
        #[doc(hidden)]
        static OSCAIRN_PLUGIN_FACTORY: $crate::Factory = $crate::Factory::new(&[$($crate::Class::of::<$plugin>()),+]);
        #[doc(hidden)]
        unsafe extern "C" fn oscairn_plugin_get_factory(id: *const ::std::ffi::c_char) -> *const ::std::ffi::c_void {
            $(
                static PRESETS: $crate::PresetFactory = $crate::PresetFactory::of::<$presets>();
                // SAFETY: the host's NUL-terminated id (CLAP).
                let presets = unsafe { PRESETS.get(id) };
                if !presets.is_null() {
                    return presets;
                }
            )?
            // SAFETY: the host's NUL-terminated id (CLAP).
            unsafe { OSCAIRN_PLUGIN_FACTORY.get(id) }
        }
        $crate::__exported! {
            /// The CLAP entry point.
            #[allow(non_upper_case_globals)]
            pub static clap_entry: $crate::clap_sys::entry::clap_plugin_entry = $crate::clap_sys::entry::clap_plugin_entry {
                clap_version: $crate::CLAP_VERSION,
                init: Some($crate::Factory::init),
                deinit: Some($crate::Factory::deinit),
                get_factory: Some(oscairn_plugin_get_factory),
            };
        }
    };
}

/// `entry!`'s `clap_entry`, exported by that name for a host to find in the binary; not with the `linked` feature, where
/// several plugins are linked into one program (the iOS app, #965): every one's would be one symbol, and the linker
/// would bind them all to one plugin. The program reaches each through its crate's path instead.
#[cfg(not(feature = "linked"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __exported {
    ($item:item) => {
        #[no_mangle]
        $item
    };
}
#[cfg(feature = "linked")]
#[doc(hidden)]
#[macro_export]
macro_rules! __exported {
    ($item:item) => {
        $item
    };
}
