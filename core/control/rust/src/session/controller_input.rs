// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0011's instant controls (controller_input.cpp, controller_mapping.cpp): the device's control groups
//! (control_groups.h, RFC 0024), a controller's MIDI messages mapped to what its controls play, with pickup for absolute
//! controls and the relative encodings, against a snapshot of the Session that service() compiles again when what it
//! reads changes; then what they played applied to the Session's model.
//!
//! The C++ maps a message on the MIDI thread under a lock. Here a MIDI thread only hands the message over (MidiQueue:
//! fixed slots, atomics, no allocation and no lock), and the control thread maps it (Session::take_controller_midi, at
//! the start of service(), or when a host wakes it) against the same snapshot, then applies the moves as the C++'s
//! service() does.
//!
//! A panel's controls (a wheel, the lever, pedals) are played by identity (Session::controller_control): links, holding,
//! sprung inputs and a control's standard function, from the built-in source.
//!
//! shortcut: no ignored inputs from a host profile yet.

use super::assignments::{cc_name, flatten, resolve_controls, role_name, Assignment, AssignmentKind, AssignmentSource, ResolvedControl, ScreenPage};
use super::controls::{drive, Destination, Drive, LiveValues, Macro, MacroTarget, TargetKind};
use super::parts::{EndpointKind, MidiEndpoint};
use super::scenes::{Launch, LaneState, PartUntouchedKind, Scene, SceneCurve, UntouchedPart, WireMix, WireRef, ENABLED, MAPPINGS, MIX, MUTES, PARAMETERS};
use super::{Session, WireOwner, MASTER_SLOTS};
use clap_sys::ext::params::{CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
use oscairn_engine_core::graph::Graph;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};

/// BankKind: a part's Assign banks, the role banks, and its effects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BankKind {
    #[default]
    Assign,
    Filter,
    AmpEG,
    EQ,
    Levels,
    Effects,
}
/// bankKinds, as profiles name rows.
const BANK_KINDS: [(&str, BankKind); 6] = [
    ("assign", BankKind::Assign),
    ("filter", BankKind::Filter),
    ("ampEG", BankKind::AmpEG),
    ("eq", BankKind::EQ),
    ("levels", BankKind::Levels),
    ("effects", BankKind::Effects),
];
pub fn bank_kind(name: &str) -> Option<BankKind> {
    BANK_KINDS.iter().find(|k| k.0 == name).map(|k| k.1)
}

/// The panel's knob bank mode: Assign (default paging), PanLevel (pan on knobs, level on faders),
/// or Ctrl (Attack, Release, Reverb, Chorus, Low/Mid/High Gain, EQ On).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KnobBank {
    #[default]
    Assign,
    PanLevel,
    Ctrl,
}

/// ControlGroup::Role.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GroupRole {
    Notes,
    Screen,
    #[default]
    Assign,
    Fixed,
}
pub const GROUP_ROLES: [(&str, GroupRole); 4] =
    [("notes", GroupRole::Notes), ("screen", GroupRole::Screen), ("assign", GroupRole::Assign), ("fixed", GroupRole::Fixed)];

/// Encoding: how a control's value is sent. Steps: one value for a step up and another for a step down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Absolute,
    TwosComplement,
    BinaryOffset,
    SignMagnitude,
    Steps,
}
pub const ENCODINGS: [(&str, Encoding); 5] = [
    ("absolute", Encoding::Absolute),
    ("twosComplement", Encoding::TwosComplement),
    ("binaryOffset", Encoding::BinaryOffset),
    ("signMagnitude", Encoding::SignMagnitude),
    ("steps", Encoding::Steps),
];

/// ControlGroup::Midi::Message. Pressure: channel pressure, a group of one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MidiMessage {
    #[default]
    CC,
    Note,
    PitchBend,
    Pressure,
}
pub const MIDI_MESSAGES: [(&str, MidiMessage); 4] =
    [("cc", MidiMessage::CC), ("note", MidiMessage::Note), ("pitchBend", MidiMessage::PitchBend), ("pressure", MidiMessage::Pressure)];

/// ControlGroup::Midi: how an external controller's group talks MIDI; an empty device: not MIDI (a panel's own).
#[derive(Clone, Debug, PartialEq)]
pub struct GroupMidi {
    pub device: String,
    pub port: u32,
    pub channel: u32,
    pub channels: Vec<u32>,
    pub message: MidiMessage,
    pub numbers: Vec<u8>,
    pub encodings: Vec<Encoding>,
    pub steps: Vec<[u8; 2]>,
    pub latch: bool,
    pub feedback: bool,
}
impl Default for GroupMidi {
    fn default() -> Self {
        GroupMidi {
            device: String::new(),
            port: 1,
            channel: 1,
            channels: Vec::new(),
            message: MidiMessage::CC,
            numbers: Vec::new(),
            encodings: Vec::new(),
            steps: Vec::new(),
            latch: false,
            feedback: false,
        }
    }
}

/// ControlGroup::Row: a hardware row, a bank its row button picks directly.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupRow {
    pub name: String,
    pub bank: BankKind,
}

/// ControlGroup: a group of a device's controls, its kind (knobs, faders, buttons, wheels...), count and role. jump,
/// follows and rest come only from a host's profile, never from controllers.set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlGroup {
    pub role: GroupRole,
    pub jump: bool, // a host profile's: absolute controls jump, no pickup
    pub kind: String,
    pub count: u32,
    pub rows: Vec<GroupRow>,
    pub modes: Vec<String>,
    pub scenes: bool,
    pub paged: bool,
    pub switches: bool,
    pub panic: bool,
    pub functions: Vec<String>,
    pub follows: Vec<String>,
    pub rest: Vec<f64>,
    pub midi: GroupMidi,
}

/// Control::ControllerPort: which input is which controller profile's port.
#[derive(Clone, Debug, PartialEq)]
pub struct ControllerPort {
    pub input: String,
    pub device: String,
    pub port: u32,
}

/// ControlInput: a control's input without MIDI (a position, Absolute, 0 to 1, picked up; a change, Relative, in the same
/// units; or a switch, 1 pressed and 0 released). The MIDI messages become these.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputKind {
    Absolute,
    Relative,
    Switch,
}
#[derive(Clone, Copy, Debug)]
pub struct ControlInput {
    pub kind: InputKind,
    pub value: f64,
}

/// bendOf: a position, 0 to 1, as a 14-bit pitch bend.
fn bend_of(v: f64) -> i32 {
    ((v.clamp(0.0, 1.0) * 16383.0).round() as i32).clamp(0, 16383)
}
/// conditioned: a sprung input's position with a dead zone of 1% of its throw (to either side of its rest) about the
/// rest position, the rest scaled to reach both ends: a panel's lever reads 512 of 1023 at rest, not 511.5, and its
/// spring never lands on one value, so what the spring returns to is exactly the rest.
fn conditioned(x: f64, rest: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let span = if x >= rest { 1.0 - rest } else { rest };
    let (zone, distance) = (0.01 * span, (x - rest).abs());
    if span <= 0.0 || distance <= zone {
        return rest;
    }
    rest + ((distance - zone) / (span - zone) * span).copysign(x - rest)
}
/// The standard controllers a panel control's function sends from the built-in source (ControllerInput::played).
const FUNCTION_CONTROLLERS: [(&str, i32); 8] =
    [("modulation", 1), ("breath", 2), ("foot", 4), ("expression", 11), ("sustain", 64), ("portamento", 65), ("sostenuto", 66), ("soft", 67)];

/// Control::Waiting: a target an absolute control plays now that it has not picked up, and where the control sits.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    pub control: String,
    pub target: Assignment,
    pub position: f64,
}
/// Control::ControllerState: what controllers.get answers.
#[derive(Clone, Debug, PartialEq)]
pub struct ControllerState {
    /// The part the knobs follow (0 the Performance's controls) and whether the screen shows lists, as `ControlView` set them.
    pub part: u32,
    pub lists: bool,
    pub positions: Vec<u32>,
    pub touched: String,
    pub touches: u64,
    pub navigation: BTreeMap<String, i64>,
    pub waiting: Vec<Waiting>,
    /// Keyboard octave shift in semitones (multiples of 12, clamped to ±36).
    pub octave_shift: i8,
    /// Fine transpose shift in semitones (clamped to ±12).
    pub transpose_shift: i8,
}
/// Control::ControlView: what controllers.view sets, each only when given.
#[derive(Default)]
pub struct ControlView {
    pub part: Option<u32>,
    pub screen: Option<ScreenPage>,
    pub lists: Option<bool>,
    pub positions: Vec<(u32, u32)>,
}

/// The MIDI threads' hand-over: each message (its input, size and first three bytes, all a controller's message has) a
/// word in a fixed slot, Vyukov's bounded queue, so any number of threads push without a lock or an allocation and the
/// control thread takes them in order. When it is full (a control thread busy for seconds, a Performance loading), a
/// channel message goes to a fixed table instead, keyed by its control and its edge (a switch's press, or its release):
/// each edge's latest message and how many came, so the control thread plays every press and release pair again in
/// order, a press before its release, and a knob or fader ends at its last value. There are two tables: the control
/// thread takes one whole, keys and all, while the MIDI threads write the other, so each drain frees every key. A
/// message neither holds (a system message, or a control past one table's keys between two drains) is dropped and
/// counted (midi_event_drops). Each message carries its number, so the control thread plays the queue and the table
/// together in the order they came.
pub struct MidiQueue {
    slots: Box<[[AtomicU64; 2]]>, // each slot's turn and its word
    head: AtomicU64,
    tail: AtomicU64,
    sequence: AtomicU64,
    tables: [Box<[[AtomicU64; 2]]>; 2], // each entry's key (0: free) and its edge's latest message with its count (0: none)
    epoch: AtomicU64,                   // the table the MIDI threads write: tables[epoch % 2]
    writers: [AtomicU64; 2],            // the MIDI threads writing each table now
    dropped: AtomicU64,
    wake: Mutex<Option<Box<dyn Fn() + Send + Sync>>>, // a MIDI thread only tries it, so never waits on it
    woken: AtomicBool,
}
pub const MIDI_QUEUE: usize = 1024;
/// The controls' edges one table keeps between two drains: a controller's knobs, faders, buttons and pads, many times.
pub const MIDI_LATEST: usize = 2048;
const SEQUENCE: u64 = (1 << 24) - 1; // a message's number, as the words carry it
const PRESENT: u64 = 1 << 63;
const COUNT: u64 = (1 << 13) - 1; // how many of an edge a table entry counts, saturating
/// A message's number's age, counted back from `now` (wrapping as the numbers do).
fn age(now: u64, sequence: u64) -> u64 {
    now.wrapping_sub(sequence) & SEQUENCE
}
/// A table entry's message: present, its count, number, size and bytes.
fn entry(count: u64, number: u64, size: u64, status: u8, data1: u8, data2: u8) -> u64 {
    PRESENT | count.min(COUNT) << 50 | number << 26 | size << 24 | u64::from(status) << 16 | u64::from(data1) << 8 | u64::from(data2)
}
impl MidiQueue {
    fn new() -> MidiQueue {
        let table = || (0..MIDI_LATEST).map(|_| [AtomicU64::new(0), AtomicU64::new(0)]).collect();
        MidiQueue {
            slots: (0..MIDI_QUEUE as u64).map(|i| [AtomicU64::new(i), AtomicU64::new(0)]).collect(),
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            sequence: AtomicU64::new(0),
            tables: [table(), table()],
            epoch: AtomicU64::new(0),
            writers: [AtomicU64::new(0), AtomicU64::new(0)],
            dropped: AtomicU64::new(0),
            wake: Mutex::new(None),
            woken: AtomicBool::new(false),
        }
    }
    /// Sets the wake callback called once per drain when a MIDI thread pushes a message (none: no wake). A call of the
    /// one it replaces ends first, so that one is never called after this returns.
    fn set_wake(&self, wake: Option<Box<dyn Fn() + Send + Sync>>) {
        *self.wake.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = wake;
    }
    fn notify(&self) {
        if self.woken.compare_exchange(false, true, AcqRel, Relaxed).is_ok() {
            // Held only by set_wake, which is changing it: this drain's wake is skipped, the control thread's tick takes it.
            if let Ok(w) = self.wake.try_lock() {
                if let Some(w) = w.as_ref() {
                    w();
                }
            }
        }
    }
    /// Any thread: a message from the input numbered `source`. False: neither the queue nor the table could hold it, so
    /// it is dropped and counted.
    pub fn push(&self, source: u8, bytes: &[u8]) -> bool {
        let number = self.sequence.fetch_add(1, Relaxed) & SEQUENCE;
        // Bytes past the third never matter to a controller (midiControl reads three; a longer size counts as three).
        let mut word = u64::from(source) | (bytes.len().min(3) as u64) << 8 | number << 40;
        for (i, b) in bytes.iter().take(3).enumerate() {
            word |= u64::from(*b) << (16 + 8 * i);
        }
        let mut at = self.head.load(Relaxed);
        loop {
            let Some(slot) = self.slots.get((at % MIDI_QUEUE as u64) as usize) else { return false };
            let turn = slot[0].load(Acquire);
            if turn == at {
                match self.head.compare_exchange_weak(at, at + 1, Relaxed, Relaxed) {
                    Ok(_) => {
                        slot[1].store(word, Relaxed);
                        slot[0].store(at + 1, Release);
                        self.notify();
                        return true;
                    }
                    Err(now) => at = now,
                }
            } else if turn < at {
                // A lap behind: full.
                if self.keep(source, bytes, number) {
                    self.notify();
                    return true;
                }
                self.dropped.fetch_add(1, Relaxed);
                return false;
            } else {
                at = self.head.load(Relaxed);
            }
        }
    }
    /// The full queue's table: a channel message kept as its control's edge's latest, counted. A note's on and a CC at
    /// 64 or more are presses, a note's off and a CC below 64 releases; pressure, pitch bend and program change have one
    /// entry per channel. The table written is the one the control thread is not taking.
    fn keep(&self, source: u8, bytes: &[u8], number: u64) -> bool {
        let (Some(&status), data1, data2) = (bytes.first(), bytes.get(1).copied().unwrap_or(0), bytes.get(2).copied().unwrap_or(0)) else {
            return false;
        };
        if !(0x80..0xF0).contains(&status) {
            return false; // system messages: no control's value
        }
        let kind = status & 0xF0;
        let class = if kind == 0x80 { 0x90 | (status & 15) } else { status };
        let numbered = matches!(kind, 0x80 | 0x90 | 0xA0 | 0xB0);
        let edge = match kind {
            0x90 => u64::from(data2 > 0) + 1,
            0x80 => 1,
            0xB0 => u64::from(data2 >= 64) + 1,
            _ => 0, // 1 a release, 2 a press, 0 no edges
        };
        let key = edge << 32 | 1 << 24 | u64::from(source) << 16 | u64::from(class) << 8 | if numbered { u64::from(data1) } else { 0 };
        let size = bytes.len().min(3) as u64;
        loop {
            let e = self.epoch.load(SeqCst);
            let [w0, w1] = &self.writers;
            let writers = if e.is_multiple_of(2) { w0 } else { w1 };
            writers.fetch_add(1, SeqCst);
            if self.epoch.load(SeqCst) != e {
                writers.fetch_sub(1, SeqCst); // the control thread took this table meanwhile: the other one
                continue;
            }
            let sibling = if edge == 0 { 0 } else { (3 - edge) << 32 | (key & 0xFFFF_FFFF) };
            let [t0, t1] = &self.tables;
            let table = if e.is_multiple_of(2) { t0 } else { t1 };
            let kept = Self::keep_in(table, key, sibling, number, size, status, data1, data2);
            writers.fetch_sub(1, SeqCst);
            return kept;
        }
    }
    /// The latest number of `key`'s edge in `table`, if it has one.
    fn latest(table: &[[AtomicU64; 2]], key: u64) -> Option<u64> {
        let start = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize;
        for i in 0..MIDI_LATEST {
            let slot = table.get((start + i) % MIDI_LATEST)?;
            match slot[0].load(Acquire) {
                0 => return None,
                k if k == key => {
                    let v = slot[1].load(Acquire);
                    return (v & PRESENT != 0).then_some(v >> 26 & SEQUENCE);
                }
                _ => {}
            }
        }
        None
    }
    /// `key`'s edge kept in `table`: its latest bytes, and counted unless the control's last message was on this edge too
    /// (a fader moving on one side of the middle is no new press or release). `sibling`: the other edge's key (0: none).
    #[allow(clippy::too_many_arguments)]
    fn keep_in(table: &[[AtomicU64; 2]], key: u64, sibling: u64, number: u64, size: u64, status: u8, data1: u8, data2: u8) -> bool {
        let start = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize;
        for i in 0..MIDI_LATEST {
            let Some(slot) = table.get((start + i) % MIDI_LATEST) else { return false };
            let mut k = slot[0].load(Acquire);
            if k == 0 {
                k = match slot[0].compare_exchange(0, key, AcqRel, Acquire) {
                    Ok(_) => key,
                    Err(other) => other,
                };
            }
            if k != key {
                continue;
            }
            let mut now = slot[1].load(Acquire);
            loop {
                let mine = now >> 26 & SEQUENCE;
                let repeat = now & PRESENT != 0 && sibling != 0 && Self::latest(table, sibling).is_none_or(|other| age(number, other) > age(number, mine));
                let count = if now & PRESENT == 0 { 1 } else { (now >> 50 & COUNT) + u64::from(!repeat) };
                // Of two threads' messages for one edge, the later one's bytes stay; both are counted.
                let newer = now & PRESENT == 0 || age(number, now >> 26 & SEQUENCE) <= SEQUENCE / 2;
                let next = if newer { entry(count, number, size, status, data1, data2) } else { (now & !(COUNT << 50)) | count.min(COUNT) << 50 };
                match slot[1].compare_exchange_weak(now, next, AcqRel, Acquire) {
                    Ok(_) => return true,
                    Err(other) => now = other,
                }
            }
        }
        false // every key taken
    }
    /// The control thread only: the next message in the queue, its input, bytes, size and number.
    fn pop(&self) -> Option<(u8, [u8; 3], usize, u64)> {
        let at = self.tail.load(Relaxed);
        let slot = self.slots.get((at % MIDI_QUEUE as u64) as usize)?;
        if slot[0].load(Acquire) != at + 1 {
            return None;
        }
        let word = slot[1].load(Relaxed);
        slot[0].store(at + MIDI_QUEUE as u64, Release);
        self.tail.store(at + 1, Relaxed);
        let [s, n, a, b, c, ..] = word.to_le_bytes();
        Some((s, [a, b, c], usize::from(n), word >> 40))
    }
    /// The control thread only: every message waiting, the queue's and the table's, in the order they came. The table the
    /// MIDI threads wrote is taken whole once none is writing it, its keys freed.
    fn drain(&self) -> Vec<(u8, [u8; 3], usize)> {
        self.woken.store(false, Release);
        let mut all = Vec::new();
        while let Some(m) = self.pop() {
            all.push(m);
        }
        let e = self.epoch.fetch_add(1, SeqCst);
        let [w0, w1] = &self.writers;
        let writers = if e.is_multiple_of(2) { w0 } else { w1 };
        while writers.load(SeqCst) != 0 {
            std::hint::spin_loop(); // a MIDI thread finishing its write: a few instructions
        }
        // By control: each edge's latest and count (press and release apart).
        let mut edges: BTreeMap<u64, [(u64, u64); 3]> = BTreeMap::new();
        let mut messages: BTreeMap<(u64, u64), (u8, [u8; 3], usize)> = BTreeMap::new();
        let [t0, t1] = &self.tables;
        let table = if e.is_multiple_of(2) { t0 } else { t1 };
        for slot in table.iter() {
            let key = slot[0].swap(0, AcqRel);
            let v = slot[1].swap(0, AcqRel);
            if key == 0 || v & PRESENT == 0 {
                continue;
            }
            let [data2, data1, status, ..] = v.to_le_bytes();
            let (control, edge) = (key & 0xFFFF_FFFF, key >> 32);
            if let Some(e) = edges.entry(control).or_default().get_mut(edge as usize) {
                *e = (v >> 50 & COUNT, v >> 26 & SEQUENCE);
            }
            messages.insert((control, edge), ((key >> 16) as u8, [status, data1, data2], (v >> 24 & 3) as usize));
        }
        let now = self.sequence.load(Relaxed);
        for (control, [single, release, press]) in edges {
            if single.0 != 0 {
                if let Some(&(s, b, n)) = messages.get(&(control, 0)) {
                    all.push((s, b, n, single.1));
                }
                continue;
            }
            // A switch's presses and releases alternate, ending with the edge that came last; a surplus of one edge
            // comes first. Each but the last is numbered as the older edge's latest, to play before it.
            let press_last = press.0 != 0 && (release.0 == 0 || age(now, press.1) < age(now, release.1));
            let (mut rem_rel, mut rem_press, mut newest_first, mut is_press) = (release.0, press.0, Vec::new(), press_last);
            while (if is_press { rem_press } else { rem_rel }) > 0 {
                newest_first.push(is_press);
                if is_press {
                    rem_press -= 1;
                    if rem_rel > 0 {
                        is_press = false;
                    }
                } else {
                    rem_rel -= 1;
                    if rem_press > 0 {
                        is_press = true;
                    }
                }
            }
            let (newest, older) = if press_last {
                (press.1, if release.0 == 0 { press.1 } else { release.1 })
            } else {
                (release.1, if press.0 == 0 { release.1 } else { press.1 })
            };
            let last = newest_first.len();
            for (i, is_press) in newest_first.into_iter().rev().enumerate() {
                let Some(&(s, b, n)) = messages.get(&(control, if is_press { 2 } else { 1 })) else { continue };
                all.push((s, b, n, if i + 1 == last { newest } else { older }));
            }
        }
        all.sort_by_key(|m| std::cmp::Reverse(age(now, m.3))); // stable: a control's pairs keep their order
        all.into_iter().map(|(s, b, n, _)| (s, b, n)).collect()
    }
    /// The messages neither the queue nor the table could hold (the host adds them to midi_event_drops).
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }
}
/// What a MIDI input thread holds: its way into the controller input (Session::controller_midi_input).
#[derive(Clone)]
pub struct ControllerMidi(Arc<MidiQueue>);
impl ControllerMidi {
    /// A message from the input numbered `source` (the session status's midiInputs); never on the audio thread.
    /// Allocates nothing, takes no lock. False: dropped, the queue full.
    pub fn push(&self, source: u8, bytes: &[u8]) -> bool {
        self.0.push(source, bytes)
    }
}

const TOLERANCE: f64 = 1.0 / 127.0 + 1e-9;

/// relativeSteps: an encoder's message as steps, up positive.
fn relative_steps(encoding: Encoding, value: u8, steps: [u8; 2]) -> i32 {
    let value = value & 0x7F;
    match encoding {
        Encoding::Absolute => 0,
        Encoding::TwosComplement => {
            if value < 64 {
                i32::from(value)
            } else {
                i32::from(value) - 128
            }
        }
        Encoding::BinaryOffset => i32::from(value) - 64,
        Encoding::SignMagnitude => {
            if value & 0x40 != 0 {
                -i32::from(value & 0x3F)
            } else {
                i32::from(value)
            }
        }
        Encoding::Steps => {
            if value == steps[0] {
                1
            } else if value == steps[1] {
                -1
            } else {
                0
            }
        }
    }
}

/// midiControl: which group's control (and row, when its numbers name rows) a message is, from the device and port.
fn midi_control(groups: &[ControlGroup], device: &str, port: u32, bytes: &[u8]) -> Option<(usize, u32, Option<u32>)> {
    let (&b0, &b1) = (bytes.first()?, bytes.get(1)?);
    if device.is_empty() {
        return None;
    }
    let (kind, d1, channel) = (b0 & 0xF0, b1 & 0x7F, u32::from(b0 & 0x0F) + 1);
    if ![0xB0, 0x90, 0x80, 0xE0, 0xD0].contains(&kind) || (bytes.len() < 3 && kind != 0xD0) {
        return None;
    }
    let message = match kind {
        0xB0 => MidiMessage::CC,
        0xE0 => MidiMessage::PitchBend,
        0xD0 => MidiMessage::Pressure,
        _ => MidiMessage::Note,
    };
    for (g, group) in groups.iter().enumerate() {
        let m = &group.midi;
        if m.device != device || m.port != port || m.message != message || group.count == 0 {
            continue;
        }
        // A control's channel: its own, or the group's.
        let on = |control: u32| m.channels.get(control as usize).copied().unwrap_or(m.channel) == channel;
        if message == MidiMessage::PitchBend || message == MidiMessage::Pressure {
            if on(0) {
                return Some((g, 0, None));
            }
            continue;
        }
        let Some(k) = m.numbers.iter().enumerate().position(|(k, &n)| n == d1 && on(k as u32 % group.count)) else { continue };
        let k = k as u32;
        let rows = !group.rows.is_empty() && m.numbers.len() > group.count as usize;
        return Some((g, k % group.count, rows.then_some(k / group.count)));
    }
    None
}

/// ControllerMapping::Action: what a control played, the target and its value 0 to 1.
#[derive(Clone, Debug)]
pub(super) struct Action {
    control: String,
    target: Assignment,
    value: f64,
}

/// What a control plays: its target, or with a function and nothing assigned, each part's Sound's (none: the
/// controller's message reaches the parts on its own).
fn targets_of(r: &ResolvedControl) -> Vec<Assignment> {
    if r.target.kind != AssignmentKind::None {
        std::iter::once(r.target).chain(r.also.iter().copied()).collect()
    } else {
        r.parts.iter().map(|p| p.1).collect()
    }
}
fn pickup_key(control: &str, t: &Assignment) -> String {
    format!("{control}/{}.{}.{}.{}", t.node, t.param, t.id, t.kind as i32)
}

/// ControllerMapping::Pickup: an absolute control's state on one target.
#[derive(Clone)]
struct Pickup {
    target: Assignment,
    caught: bool,
    knob: f64,
    sent: [f64; 32],
    sends: usize,
}
impl Default for Pickup {
    fn default() -> Self {
        Pickup { target: Assignment::default(), caught: false, knob: -1.0, sent: [0.0; 32], sends: 0 }
    }
}
impl Pickup {
    /// Whether `now` is one of this control's recent sends (values read back may lag a little).
    fn ours(&self, now: f64) -> bool {
        self.sent.iter().take(self.sends.min(self.sent.len())).any(|v| (v - now).abs() <= TOLERANCE)
    }
}

/// ControllerMapping: a controller's messages to values for what its controls play.
#[derive(Default)]
pub(super) struct ControllerMapping {
    pickup: BTreeMap<String, Pickup>,
    places: BTreeMap<String, f64>,   // each absolute control's last position, 0 to 1
    by_value: BTreeMap<String, u32>, // the scene each control assigned to scene 0 (by value) last chose
    held_back: Option<String>,       // the control the last input moved, when it has yet to pick a target up
}
impl ControllerMapping {
    /// ControllerMapping::handle for a MIDI message: `positions` gains the row a message names; `value` reads a
    /// target's value, 0 to 1.
    #[allow(clippy::too_many_arguments)]
    fn handle(
        &mut self,
        s: &AssignmentSource,
        groups: &[ControlGroup],
        part: u32,
        positions: &mut Vec<u32>,
        device: &str,
        port: u32,
        bytes: &[u8],
        value: &dyn Fn(&Assignment) -> f64,
        steps: &dyn Fn(&Assignment) -> f64,
    ) -> Vec<Action> {
        let Some((g, index, row)) = midi_control(groups, device, port, bytes) else { return Vec::new() };
        let byte = |i: usize| bytes.get(i).map_or(0, |b| b & 0x7F);
        let (kind, d1, d2) = (bytes.first().map_or(0, |b| b & 0xF0), byte(1), byte(2));
        if let Some(row) = row {
            if positions.len() <= g {
                positions.resize(g + 1, 0);
            }
            if let Some(p) = positions.get_mut(g) {
                *p = row;
            }
        }
        let Some(group) = groups.get(g) else { return Vec::new() };
        let message = group.midi.message;
        let resolved = resolve_controls(s, groups, part, positions);
        let Some(r) = resolved.iter().find(|c| c.group == g && c.index == index) else { return Vec::new() };
        // The message as a control's input: a press or release, a relative step, or a position.
        let encoding = group.midi.encodings.get(index as usize).copied().unwrap_or(Encoding::Absolute);
        let input = if group.kind == "buttons" || group.kind == "footswitches" || message == MidiMessage::Note {
            let on = if message == MidiMessage::Note { kind == 0x90 && d2 > 0 } else { d2 >= 64 };
            ControlInput { kind: InputKind::Switch, value: if on { 1.0 } else { 0.0 } }
        } else if encoding != Encoding::Absolute {
            let steps = group.midi.steps.get(index as usize).copied().unwrap_or_default();
            ControlInput { kind: InputKind::Relative, value: f64::from(relative_steps(encoding, d2, steps)) / 127.0 }
        } else {
            let v = match message {
                MidiMessage::PitchBend => f64::from(u32::from(d1) | u32::from(d2) << 7) / 16383.0,
                MidiMessage::Pressure => f64::from(d1) / 127.0,
                _ => f64::from(d2) / 127.0,
            };
            ControlInput { kind: InputKind::Absolute, value: v }
        };
        self.play(r, group.midi.latch, input, s, value, steps, group.jump)
    }

    /// ControllerMapping::handle for a control by identity (a panel's): what it plays at `input`.
    #[allow(clippy::too_many_arguments)]
    fn handle_control(
        &mut self,
        s: &AssignmentSource,
        groups: &[ControlGroup],
        part: u32,
        positions: &[u32],
        control: &str,
        input: ControlInput,
        value: &dyn Fn(&Assignment) -> f64,
        steps: &dyn Fn(&Assignment) -> f64,
    ) -> Vec<Action> {
        let resolved = resolve_controls(s, groups, part, positions);
        let Some(r) = resolved.iter().find(|c| c.control == control) else { return Vec::new() };
        let jump = groups.get(r.group).is_some_and(|g| g.jump);
        self.play(r, false, input, s, value, steps, jump)
    }

    /// A control change from a controller no profile describes (`control`, its cc_name): a knob or fader, or a button, which
    /// only what it plays tells. A target with a position follows it as a knob's does; one that is on or off (a mute, a
    /// bypass, a scene, the transport, panic) is switched as the value passes the middle, so a button presses it and a sweep does so once.
    fn handle_cc(&mut self, s: &AssignmentSource, part: u32, control: &str, x: f64, value: &dyn Fn(&Assignment) -> f64) -> Vec<Action> {
        let was = self.places.insert(control.to_owned(), x).is_some_and(|x| x >= 0.5);
        let mut out = Vec::new();
        for r in resolve_controls(s, &[], part, &[]).into_iter().filter(|r| r.control == control) {
            for target in targets_of(&r) {
                let switched = matches!(target.kind, AssignmentKind::PartMute | AssignmentKind::Bypass | AssignmentKind::Transport | AssignmentKind::Panic) || (target.kind == AssignmentKind::Scene && target.id != 0);
                if switched && was == (x >= 0.5) {
                    continue;
                }
                let input = ControlInput { kind: if switched { InputKind::Switch } else { InputKind::Absolute }, value: x };
                out.extend(self.play(&ResolvedControl { target, also: Vec::new(), ..r.clone() }, false, input, s, value, &|_| 0.0, false));
            }
        }
        out
    }

    /// ControllerMapping::latest: each continuous target (a parameter, control, part level or send) once, at its last value
    /// where that came; mutes and scenes keep every action, in order.
    fn latest(actions: Vec<Action>) -> Vec<Action> {
        let mut kept = Vec::new();
        let mut seen: Vec<Assignment> = Vec::new();
        for a in actions.into_iter().rev() {
            let continuous = match a.target.kind {
                AssignmentKind::Parameter
                | AssignmentKind::Control
                | AssignmentKind::PartLevel
                | AssignmentKind::PartPan
                | AssignmentKind::SendLevel
                | AssignmentKind::RoleOffset => true,
                AssignmentKind::None
                | AssignmentKind::PartMute
                | AssignmentKind::Scene
                | AssignmentKind::Panic
                | AssignmentKind::Bypass
                | AssignmentKind::Transport => false,
            };
            if continuous {
                if seen.contains(&a.target) {
                    continue;
                }
                seen.push(a.target);
            }
            kept.push(a);
        }
        kept.reverse();
        kept
    }

    /// ControllerMapping::play: a control's input to its targets' values; steps: a stepped parameter's number of steps
    /// (its maximum less its minimum), 0 for any other target.
    #[allow(clippy::too_many_arguments)]
    fn play(
        &mut self,
        r: &ResolvedControl,
        latch: bool,
        input: ControlInput,
        s: &AssignmentSource,
        value: &dyn Fn(&Assignment) -> f64,
        steps: &dyn Fn(&Assignment) -> f64,
        jump: bool,
    ) -> Vec<Action> {
        let mut out = Vec::new();
        let action = |target: Assignment, value: f64| Action { control: r.control.clone(), target, value };
        if input.kind == InputKind::Absolute {
            self.places.insert(r.control.clone(), input.value.clamp(0.0, 1.0));
        }
        for t in targets_of(r) {
            if t.kind == AssignmentKind::Scene && t.id == 0 {
                // Scene 0: select by value. A position picks the scene at that point of the list, once per change; a
                // switch or an encoder plays nothing.
                if input.kind != InputKind::Absolute || s.scenes.is_empty() {
                    continue;
                }
                let at = ((input.value.clamp(0.0, 1.0) * s.scenes.len() as f64) as usize).min(s.scenes.len() - 1);
                let Some(&(pick, _)) = s.scenes.get(at) else { continue };
                let last = self.by_value.entry(r.control.clone()).or_default();
                if *last != pick {
                    *last = pick;
                    out.push(action(Assignment { kind: AssignmentKind::Scene, node: 0, param: 0, id: pick }, 1.0));
                }
                continue;
            }
            let now = value(&t).clamp(0.0, 1.0);
            if input.kind == InputKind::Switch {
                let on = input.value >= 0.5;
                // A latching switch changes state on every press, so each message is a press.
                if t.kind == AssignmentKind::Scene || t.kind == AssignmentKind::Panic {
                    if on || latch {
                        out.push(action(t, 1.0));
                    }
                    continue;
                }
                if latch || r.momentary {
                    out.push(action(t, if on { 1.0 } else { 0.0 })); // the controller keeps the state, or on only while held
                } else if on {
                    out.push(action(t, if now >= 0.5 { 0.0 } else { 1.0 }));
                }
                continue;
            }
            if matches!(t.kind, AssignmentKind::Panic | AssignmentKind::Transport) {
                continue; // a button's only
            }
            if input.kind == InputKind::Relative {
                let n = steps(&t);
                if n >= 1.0 && input.value != 0.0 {
                    // A stepped parameter moves whole steps: one a detent (1/127), at least one a message, so a small
                    // turn still reaches the next choice. A hair over the step: the send truncates.
                    let by = (input.value.abs() * 127.0).round().max(1.0).copysign(input.value);
                    let to = ((now * n).round() + by).clamp(0.0, n);
                    out.push(action(t, (to / n + 1e-9).min(1.0)));
                } else {
                    out.push(action(t, (now + input.value).clamp(0.0, 1.0)));
                }
                continue;
            }
            // Absolute: pick up. Lost when the target changes or something else moves it (a value that is none of
            // this control's recent ones: values read back may lag a little).
            let x = input.value.clamp(0.0, 1.0);
            let p = self.pickup.entry(pickup_key(&r.control, &t)).or_default();
            let ours = p.ours(now);
            if p.target != t || (p.caught && !ours) {
                (p.target, p.caught, p.sends) = (t, false, 0);
            }
            if !p.caught && (jump || (x - now).abs() <= TOLERANCE || (p.knob >= 0.0 && (p.knob - now) * (x - now) <= 0.0)) {
                p.caught = true;
            }
            p.knob = x;
            if !p.caught {
                self.held_back = Some(r.control.clone());
                continue;
            }
            let n = p.sent.len();
            if let Some(slot) = p.sent.get_mut(p.sends % n) {
                *slot = x;
            }
            p.sends += 1;
            out.push(action(t, x));
        }
        out
    }

    /// ControllerMapping::waiting: what the controls play now that their absolute control has not picked up, with where
    /// the control was last put (play()'s rule read without a move); one never moved is not listed.
    fn waiting(&self, s: &AssignmentSource, groups: &[ControlGroup], part: u32, positions: &[u32], value: &dyn Fn(&Assignment) -> f64) -> Vec<Waiting> {
        let mut out = Vec::new();
        if self.places.is_empty() {
            return out;
        }
        for r in resolve_controls(s, groups, part, positions) {
            let Some(&x) = self.places.get(&r.control) else { continue };
            if groups.get(r.group).is_some_and(|g| g.jump) {
                continue;
            }
            for t in targets_of(&r) {
                if matches!(t.kind, AssignmentKind::None | AssignmentKind::Scene | AssignmentKind::Panic | AssignmentKind::Transport) {
                    continue;
                }
                let now = value(&t).clamp(0.0, 1.0);
                if (x - now).abs() <= TOLERANCE {
                    continue;
                }
                if self.pickup.get(&pickup_key(&r.control, &t)).is_some_and(|p| p.target == t && p.caught && p.ours(now)) {
                    continue;
                }
                out.push(Waiting { control: r.control.clone(), target: t, position: x });
                // A control (macro) waiting: its parameters too, each where the control's position puts it alone (start,
                // end and curve: a reversed range reverses it), so a parameter page shows them.
                if t.kind == AssignmentKind::Control {
                    for m in s.controls.iter().filter(|m| m.id == t.id) {
                        for mt in m.targets.iter().filter(|mt| mt.kind == TargetKind::Parameter && !mt.relative) {
                            let target = Assignment { kind: AssignmentKind::Parameter, node: mt.node, param: mt.param, id: 0 };
                            out.push(Waiting { control: r.control.clone(), target, position: mt.map(x).clamp(0.0, 1.0) });
                        }
                    }
                }
            }
        }
        out
    }
}

/// An assignment's kind, node, param and id: a value's place in the snapshot.
type Key = (i32, u32, u32, u32);

/// A send's level among the values, as its assignment's key: {SEND_KEY, 0, bus, part}.
const SEND_KEY: i32 = AssignmentKind::SendLevel as i32;

/// A stepped parameter's number of steps, 0 for any other target.
fn stepped_steps(ranges: &BTreeMap<Key, Range>, a: &Assignment) -> f64 {
    match ranges.get(&key(a)) {
        Some(r) if a.kind == AssignmentKind::Parameter && r.stepped && r.maximum > r.minimum => (r.maximum - r.minimum).round(),
        _ => 0.0,
    }
}

fn key(a: &Assignment) -> Key {
    (a.kind as i32, a.node, a.param, a.id)
}
fn kind_key(kind: AssignmentKind, node: u32, param: u32, id: u32) -> Key {
    (kind as i32, node, param, id)
}

/// A parameter's range, and whether a control may write it (a read-only one is still read, as a range's high end).
#[derive(Clone, Copy)]
struct Range {
    minimum: f64,
    maximum: f64,
    stepped: bool,
    writable: bool,
}

/// All unmuted non-bus parts' parameters matching a role, as (node, param) pairs.
fn role_offset_params(s: &AssignmentSource, role: u32) -> Vec<(u32, u32)> {
    let name = role_name(role);
    let mut out = Vec::new();
    for part in &s.parts {
        if part.mute || part.input.kind == super::parts::InputKind::Bus { continue; }
        for node_id in flatten(part) {
            if let Some(node) = s.nodes.get(&node_id) {
                for param in &node.params {
                    if param.role == name { out.push((node_id, param.id)); }
                }
            }
        }
    }
    out
}

/// ControllerInput: the groups and ports as set, what the views sent, and the snapshot the controls play against.
pub(super) struct ControllerInput {
    pub(super) groups: Vec<ControlGroup>,
    ports: Vec<ControllerPort>,
    pub(super) positions: Vec<u32>,
    bindings: BTreeMap<u8, Vec<(String, u32)>>, // by source: each profile's device and port it is
    source: AssignmentSource,
    pub(super) part: u32,
    pub(super) screen: ScreenPage,
    lists: bool,
    mapping: ControllerMapping,
    values: BTreeMap<Key, f64>, // each target's value, 0 to 1
    unapplied: BTreeSet<Key>,   // targets played since service() last took the moves: newer than the model
    macros: Vec<Macro>,         // the controls, with their values and bases
    written: BTreeMap<Destination, f64>,
    mapping_scene: u32,
    scene: u32,
    slots: BTreeMap<u32, u8>,     // each live part's gain slot
    pans: BTreeMap<u32, [u8; 2]>, // each live pan's slots
    sends: BTreeMap<(u32, u32), u8>, // each live send's slot, by (part, bus)
    master: bool,                 // whether the master is live
    stereo: bool,                 // and its pan a balance
    scenes: Vec<Scene>,           // for morphs and scene buttons
    live_scenes: BTreeSet<u32>,   // those selecting changes only live gains and parameters in, at once (live_scene)
    untouched_parts: BTreeSet<UntouchedPart>, // part mix controls scenes leave alone (#317)
    blending: bool,               // a control a blend drives does not morph meanwhile
    ranges: BTreeMap<Key, Range>, // each parameter's, for its plain value
    played: Vec<(Assignment, f64)>,
    sent: BTreeMap<Key, f64>, // each parameter's plain value sent since service() took the moves
    driven: BTreeSet<Key>,    // those of them a control's target set (not an assignment's)
    gains: BTreeMap<u8, f32>, // each live gain written since then
    moves: u64,
    touched: String,
    touches: u64,
    navigation: BTreeMap<String, i64>,
    shift: bool, // the panel's SHIFT is held
    pub(super) knob_bank: KnobBank,
    pub(super) zone_select: bool,
    pub(super) zone_offset: bool,
    born: std::time::Instant, // what the TEMPO button's presses are timed from
    /// The controls whose press confirmed and that are still down: each one let go counts a `release`.
    confirming: BTreeSet<String>,
    // What the snapshot was compiled from (none: compile it at the next service()).
    compiled: Option<(u64, u64)>,
    inputs: Vec<MidiEndpoint>,
    live_seen: Option<LiveValues>,
    pub(super) midi: Arc<MidiQueue>,
    // Role-offset state: the knob position for each role (default 0.5), and the base parameter value
    // (normalized) for each (role, node, param) when the offset first touched it. Persistent across
    // compile(); cleared on Performance load (opened) and scene switch.
    role_offsets: BTreeMap<u32, f64>,
    role_bases: BTreeMap<(u32, u32, u32), f64>,
    // Panel controls (ControllerInput::control): each one's link (the logical control it follows, and its rest, NaN when
    // unsprung), the Performance's unlinked ones, and by logical control the value held and the input holding it.
    links: BTreeMap<String, (String, f64)>,
    unlinked: BTreeSet<String>,
    holding: BTreeMap<String, (f64, String)>,
    // The app's groups and ports (controllers.set), and the host profile's, after them.
    own: (Vec<ControlGroup>, Vec<ControllerPort>),
    host: (Vec<ControlGroup>, Vec<ControllerPort>),
    // Octave/transpose (#982): octave in multiples of 12 (clamped ±36), fine in semitones (clamped ±12),
    // and whether the transpose button is held for fine-semitone mode.
    octave_shift: i8,
    transpose_shift: i8,
    transpose_held: bool,
    octave_down_held: bool,
    octave_up_held: bool,
    transpose_adjusted: bool,
}
impl Default for ControllerInput {
    fn default() -> Self {
        ControllerInput {
            groups: Vec::new(),
            ports: Vec::new(),
            positions: Vec::new(),
            bindings: BTreeMap::new(),
            source: AssignmentSource::default(),
            part: 0,
            screen: ScreenPage::default(),
            lists: false,
            mapping: ControllerMapping::default(),
            values: BTreeMap::new(),
            unapplied: BTreeSet::new(),
            macros: Vec::new(),
            written: BTreeMap::new(),
            mapping_scene: 0,
            scene: 0,
            slots: BTreeMap::new(),
            pans: BTreeMap::new(),
            sends: BTreeMap::new(),
            master: false,
            stereo: false,
            scenes: Vec::new(),
            live_scenes: BTreeSet::new(),
            untouched_parts: BTreeSet::new(),
            blending: false,
            ranges: BTreeMap::new(),
            played: Vec::new(),
            sent: BTreeMap::new(),
            driven: BTreeSet::new(),
            gains: BTreeMap::new(),
            moves: 0,
            touched: String::new(),
            touches: 0,
            navigation: BTreeMap::new(),
            shift: false,
            knob_bank: KnobBank::default(),
            zone_select: true,
            zone_offset: false,
            born: std::time::Instant::now(),
            confirming: BTreeSet::new(),
            compiled: None,
            inputs: Vec::new(),
            live_seen: None,
            midi: Arc::new(MidiQueue::new()),
            role_offsets: BTreeMap::new(),
            role_bases: BTreeMap::new(),
            links: BTreeMap::new(),
            unlinked: BTreeSet::new(),
            holding: BTreeMap::new(),
            own: Default::default(),
            host: Default::default(),
            octave_shift: 0,
            transpose_shift: 0,
            transpose_held: false,
            octave_down_held: false,
            octave_up_held: false,
            transpose_adjusted: false,
        }
    }
}

/// ControllerInput::value: a target's value as the snapshot has it.
fn value_of(values: &BTreeMap<Key, f64>, macros: &[Macro], scene: u32, playing: bool, a: &Assignment) -> f64 {
    match a.kind {
        AssignmentKind::Control => macros.iter().find(|m| m.id == a.id).map_or(0.0, |m| m.value),
        AssignmentKind::Scene => {
            if scene == a.id {
                1.0
            } else {
                0.0
            }
        }
        AssignmentKind::Transport => f64::from(u8::from(playing)),
        AssignmentKind::None | AssignmentKind::Panic => 0.0,
        AssignmentKind::RoleOffset => values.get(&key(a)).copied().unwrap_or(0.5),
        _ => values.get(&key(a)).copied().unwrap_or(0.0),
    }
}

/// What playing reaches besides the snapshot: the graph's live gains and modulation, and the transport and its state.
struct Reach<'a> {
    graph: &'a Graph,
    shared: &'a super::Shared,
    playing: bool,
}

impl ControllerInput {
    /// ControllerInput::set.
    fn set(&mut self, groups: Vec<ControlGroup>, ports: Vec<ControllerPort>) {
        self.positions = vec![0; groups.len()];
        (self.groups, self.ports) = (groups, ports);
        self.holding.clear();
        self.links = resolve_controls(&AssignmentSource::default(), &self.groups, 0, &[])
            .into_iter()
            .filter(|r| !r.follows.is_empty() || !r.rest.is_nan())
            .map(|r| (r.control, (r.follows, r.rest)))
            .collect();
        self.mapping = ControllerMapping::default();
        self.compiled = None;
    }
    /// ControllerInput::invalidate: the Session's assignments changed; the snapshot is compiled again at the next
    /// service().
    pub(super) fn invalidate(&mut self) {
        self.compiled = None;
    }
    /// ControllerInput::opened: another Performance is open: the scenes chosen by value were the last one's, so the next
    /// move chooses again.
    pub(super) fn opened(&mut self) {
        self.mapping.by_value.clear();
        self.role_offsets.clear();
        self.role_bases.clear();
    }
    /// ControllerInput::setUnlinked: the Performance's unlinked controls; what each held starts afresh.
    pub(super) fn set_unlinked(&mut self, unlinked: &[String]) {
        self.unlinked = unlinked.iter().cloned().collect();
        self.holding.clear();
    }

    /// ControllerInput::view.
    fn view(&mut self, view: ControlView) -> Result<(), String> {
        if let Some(part) = view.part {
            self.part = part;
        }
        if let Some(screen) = view.screen {
            self.source.screen.clone_from(&screen);
            self.screen = screen;
        }
        if let Some(lists) = view.lists {
            self.lists = lists;
        }
        for (group, position) in view.positions {
            if group as usize >= self.groups.len() {
                return Err("no such control group".to_owned());
            }
            if self.positions.len() <= group as usize {
                self.positions.resize(group as usize + 1, 0);
            }
            if let Some(p) = self.positions.get_mut(group as usize) {
                *p = position;
            }
        }
        Ok(())
    }

    /// ControllerInput::withinRange: a parameter's value kept within the ranges the app published with the page: a low
    /// end at most its high end, a high end at least its low end.
    fn within_range(&self, a: &Assignment, v: f64) -> f64 {
        if a.kind != AssignmentKind::Parameter {
            return v;
        }
        let Some(r) = self.ranges.get(&key(a)).filter(|r| r.maximum > r.minimum) else { return v };
        let (span, plain) = (r.maximum - r.minimum, r.minimum + v * (r.maximum - r.minimum));
        let mut kept = plain;
        // The app's ids are not trusted: an end of another node, of no parameter or equal to its other end is no range.
        for (low, &high) in self.screen.params.iter().zip(&self.screen.highs) {
            if high == 0 || low.kind != AssignmentKind::Parameter || low.node != a.node || low.param == high || (low.param != a.param && high != a.param) {
                continue;
            }
            let other = kind_key(AssignmentKind::Parameter, a.node, if low.param == a.param { high } else { low.param }, 0);
            let (Some(o), Some(ov)) = (self.ranges.get(&other), self.values.get(&other)) else { continue };
            let mut end = o.minimum + ov * (o.maximum - o.minimum);
            if o.stepped {
                end = end.round();
            }
            kept = if low.param == a.param { kept.min(end) } else { kept.max(end) };
        }
        if kept == plain {
            return v;
        }
        // A stepped end is truncated when sent: a hair over the other end's step, so the round trip lands on it.
        ((kept - r.minimum) / span + if r.stepped { 1e-9 } else { 0.0 }).clamp(0.0, 1.0)
    }

    /// ControllerInput::setFader: a live fader is heard at the next block; any other waits for service().
    fn set_fader(&mut self, graph: &Graph, part: u32, level: Option<f64>, mute: Option<bool>) {
        let (l, m) = (kind_key(AssignmentKind::PartLevel, 0, 0, part), kind_key(AssignmentKind::PartMute, 0, 0, part));
        if let Some(level) = level {
            self.values.insert(l, level);
            self.unapplied.insert(l);
        }
        if let Some(mute) = mute {
            self.values.insert(m, if mute { 1.0 } else { 0.0 });
            self.unapplied.insert(m);
        }
        if let Some(&slot) = self.slots.get(&part) {
            let muted = *self.values.entry(m).or_insert(0.0) >= 0.5;
            let level = *self.values.entry(l).or_insert(0.0);
            self.write(graph, slot, if muted { -level } else { level }); // as write_live_gains
        }
    }
    /// A part's pan: a live one is heard at the next block; any other waits for service(). `v` is 0..1.
    fn set_pan(&mut self, graph: &Graph, part: u32, v: f64) {
        let k = kind_key(AssignmentKind::PartPan, 0, 0, part);
        self.values.insert(k, v);
        self.unapplied.insert(k);
        if let Some(&[l, r]) = self.pans.get(&part) {
            let pan = v * 2.0 - 1.0; // 0..1 → -1..1
            self.write(graph, l, (1.0 - pan).min(1.0));
            self.write(graph, r, (1.0 + pan).min(1.0));
        }
    }

    /// A send's level: a live one is heard at the next block; any other waits for service().
    fn set_send(&mut self, graph: &Graph, part: u32, bus: u32, level: f64) {
        let k = (SEND_KEY, 0, bus, part);
        let Some(value) = self.values.get_mut(&k) else { return };
        *value = level;
        self.unapplied.insert(k);
        if let Some(&slot) = self.sends.get(&(part, bus)) {
            self.write(graph, slot, level);
        }
    }
    fn write(&mut self, graph: &Graph, slot: u8, gain: f64) {
        graph.set_live_gain(u32::from(slot), gain as f32, true);
        self.gains.insert(slot, gain as f32);
    }

    /// ControllerInput::send: a parameter's plain value as Session::applyParameter makes it; rounded: a stepped one
    /// switches halfway (a control's target), else truncated (an assignment's).
    fn send(&mut self, graph: &Graph, k: Key, rounded: bool) {
        let Some(r) = self.ranges.get(&k).filter(|r| r.writable).copied() else { return };
        let mut v = (r.minimum + self.values.get(&k).copied().unwrap_or(0.0) * (r.maximum - r.minimum)).clamp(r.minimum, r.maximum);
        if r.stepped {
            v = if rounded { v.round() } else { v.trunc() };
        }
        self.queue(graph, k, v);
    }
    /// ControllerInput::queue: heard at the next block.
    fn queue(&mut self, graph: &Graph, k: Key, plain: f64) {
        self.sent.insert(k, plain);
        graph.queue_parameter(k.1, k.2, plain); // full: the control thread's value follows
    }
    /// ControllerInput::setPlain: a scene's value, queued if it is not the value now.
    fn set_plain(&mut self, graph: &Graph, k: Key, plain: f64) {
        let Some(r) = self.ranges.get(&k).filter(|r| r.writable).copied() else { return };
        let mut plain = plain.clamp(r.minimum, r.maximum);
        if r.stepped {
            plain = plain.trunc();
        }
        let v = if r.maximum > r.minimum { (plain - r.minimum) / (r.maximum - r.minimum) } else { 0.0 };
        if self.values.get(&k).is_some_and(|now| (now - v).abs() < 1e-12) {
            return;
        }
        self.values.insert(k, v);
        self.unapplied.insert(k);
        self.queue(graph, k, plain);
    }

    /// ControllerInput::drive: a control and its targets by the summing rule, as the Session drives them.
    fn drive(&mut self, reach: &Reach, control: u32, value: f64) -> Result<(), String> {
        drive(&mut SnapshotDrive { c: self, reach }, control, value)
    }

    /// ControllerInput::morph: as Session::morphScenes, of what blend() sets.
    fn morph(&mut self, reach: &Reach, from: u32, to: u32, t: f64) -> Result<(), String> {
        if self.blending {
            return Ok(());
        }
        let (Some(f), Some(g)) = (self.scenes.iter().find(|s| s.id == from).cloned(), self.scenes.iter().find(|s| s.id == to).cloned()) else { return Ok(()) };
        if g.scope & MAPPINGS != 0 {
            self.mapping_scene = if t >= 0.5 { g.id } else { f.id };
        }
        self.blend(reach, &f, &g, t, g.scope)
    }

    /// ControllerInput::blend: what Session::blendScenes sets at t between two scenes that plays without a plan: the
    /// controls the scenes hold, live faders, pans and the master, and parameter values (a stepped one switching
    /// halfway); at an end, that scene as it is.
    fn blend(&mut self, reach: &Reach, from: &Scene, to: &Scene, t: f64, scope: u32) -> Result<(), String> {
        self.blending = true;
        let blended = self.blended(reach, from, to, t, scope);
        self.blending = false;
        blended
    }
    fn blended(&mut self, reach: &Reach, from: &Scene, to: &Scene, t: f64, scope: u32) -> Result<(), String> {
        let end = if t >= 1.0 {
            Some(to)
        } else if t <= 0.0 {
            Some(from)
        } else {
            None
        };
        let mid = end.unwrap_or(to);
        let eased = if to.curve == SceneCurve::Ease { t * t * (3.0 - 2.0 * t) } else { t };
        let mix = |a: f64, b: f64| a + (b - a) * eased;
        let gain = |a: f64, b: f64| if to.curve == SceneCurve::EqualPower { ((1.0 - t) * a * a + t * b * b).sqrt() } else { mix(a, b) };
        if scope & PARAMETERS != 0 {
            for &(id, value) in &mid.macros {
                let Some(m) = self.macros.iter().find(|x| x.id == id) else { continue };
                if m.targets.iter().any(|x| x.kind == TargetKind::Morph) {
                    continue;
                }
                let mut v = value;
                if end.is_none() {
                    for &(other, was) in &from.macros {
                        if other == id {
                            v = mix(was, value);
                        }
                    }
                }
                if v != m.value {
                    self.drive(reach, id, v)?;
                    self.unapplied.insert(kind_key(AssignmentKind::Control, 0, 0, id));
                }
            }
        }
        for p in &mid.parts {
            if !self.values.contains_key(&kind_key(AssignmentKind::PartLevel, 0, 0, p.part)) {
                continue;
            }
            let skip_level = self.untouched_parts.contains(&UntouchedPart { part: p.part, kind: PartUntouchedKind::Level });
            let skip_sends = self.untouched_parts.contains(&UntouchedPart { part: p.part, kind: PartUntouchedKind::Sends });
            let f = if end.is_none() { from.parts.iter().rev().find(|x| x.part == p.part) } else { None };
            let level = (scope & MIX != 0 && !skip_level).then(|| match f {
                Some(f) => gain(if f.mute { 0.0 } else { f.level }, if p.mute { 0.0 } else { p.level }),
                None => p.level,
            });
            let mute = (scope & MUTES != 0).then(|| {
                if skip_level {
                    f.map_or(p.mute, |f| if t >= 0.5 { p.mute } else { f.mute })
                } else {
                    f.map_or(p.mute, |f| f.mute && p.mute)
                }
            });
            if level.is_some() || mute.is_some() {
                self.set_fader(reach.graph, p.part, level, mute);
            }
            if scope & MIX == 0 {
                continue;
            }
            if !skip_level {
                if let Some(&[l, r]) = self.pans.get(&p.part) {
                    let pan = f.map_or(p.pan, |f| mix(f.pan, p.pan));
                    self.write(reach.graph, l, (1.0 - pan).min(1.0));
                    self.write(reach.graph, r, (1.0 + pan).min(1.0));
                }
            }
            if !skip_sends {
                for x in &p.sends {
                    if let Some(&slot) = self.sends.get(&(p.part, x.0)) {
                        let mut v = x.1;
                        if let Some(f) = f {
                            for was in &f.sends {
                                if was.0 == x.0 {
                                    v = gain(was.1, x.1);
                                }
                            }
                        }
                        self.write(reach.graph, slot, v);
                    }
                }
            }
        }
        if scope & MIX != 0 && self.master {
            let (level, pan) = match end {
                Some(e) => (e.master_level, e.master_pan),
                None => (gain(from.master_level, to.master_level), mix(from.master_pan, to.master_pan)),
            };
            let [ml, mr] = MASTER_SLOTS;
            let left = level * if self.stereo { (1.0 - pan).min(1.0) } else { 1.0 };
            reach.graph.set_live_gain(ml, left as f32, true);
            self.gains.insert(ml as u8, left as f32);
            let right = level * (1.0 + pan).min(1.0);
            reach.graph.set_live_gain(mr, right as f32, true);
            self.gains.insert(mr as u8, right as f32);
        }
        if scope & PARAMETERS != 0 {
            let morphed = super::morph::governed(&self.macros, &mid.macros); // where their morph's position put them
            for (i, &(at, value)) in mid.values.iter().enumerate().filter(|(_, v)| !morphed.contains(&v.0)) {
                let k = kind_key(AssignmentKind::Parameter, at.0, at.1, 0);
                let Some(r) = self.ranges.get(&k).copied() else { continue };
                let mut value = value;
                if end.is_none() {
                    // Scenes list their values in one order: the same place first.
                    let was = from.values.get(i).filter(|x| x.0 == at).or_else(|| from.values.iter().find(|x| x.0 == at));
                    if let Some(&(_, was)) = was {
                        value = if r.stepped {
                            if t >= 0.5 {
                                value
                            } else {
                                was
                            }
                        } else {
                            mix(was, value)
                        };
                    }
                }
                self.set_plain(reach.graph, k, value);
            }
        }
        Ok(())
    }

    /// ControllerInput::play: one action, into the snapshot and, where it plays live, the graph.
    fn play(&mut self, reach: &Reach, panic: &dyn Fn(), action: Action) -> Result<(), String> {
        if !action.control.is_empty() {
            self.touched = action.control;
            self.touches += 1;
        }
        self.moves += 1;
        let target = action.target;
        // A range's ends do not cross (#609): a knob on either end stops at the other, as a drag and the dial do.
        let v = self.within_range(&target, action.value);
        match target.kind {
            AssignmentKind::PartLevel => self.set_fader(reach.graph, target.id, Some(v), None),
            AssignmentKind::PartMute => self.set_fader(reach.graph, target.id, None, Some(v >= 0.5)),
            AssignmentKind::PartPan => self.set_pan(reach.graph, target.id, v),
            AssignmentKind::Parameter => {
                self.values.insert(key(&target), v);
                self.unapplied.insert(key(&target));
                self.send(reach.graph, key(&target), false);
            }
            AssignmentKind::Control => {
                self.drive(reach, target.id, v)?;
                self.unapplied.insert(key(&target));
            }
            AssignmentKind::Panic => panic(),
            AssignmentKind::SendLevel => self.set_send(reach.graph, target.id, target.param, v),
            AssignmentKind::Bypass => {
                // Switched by service(): it compiles a plan.
                self.values.insert(key(&target), f64::from(u8::from(v >= 0.5)));
                self.unapplied.insert(key(&target));
            }
            AssignmentKind::Transport => super::set_playing(reach.shared, v >= 0.5),
            AssignmentKind::Scene => {
                // Selected at once (no beat to wait for) with nothing to switch or glide.
                if let Some(scene) = self.scenes.iter().find(|s| s.id == target.id).cloned() {
                    if self.live_scenes.contains(&scene.id) && (scene.launch == Launch::Now || !reach.playing) {
                        if scene.scope & MAPPINGS != 0 {
                            self.mapping_scene = scene.id;
                        }
                        self.scene = scene.id;
                        self.blend(reach, &scene, &scene, 1.0, scene.scope)?;
                    }
                }
            }
            AssignmentKind::RoleOffset => {
                let role = target.param;
                self.values.insert(key(&target), v);
                self.unapplied.insert(key(&target));
                self.role_offsets.insert(role, v);
                let params = role_offset_params(&self.source, role);
                for (node_id, param_id) in params {
                    let pk = kind_key(AssignmentKind::Parameter, node_id, param_id, 0);
                    let base = *self.role_bases.entry((role, node_id, param_id))
                        .or_insert_with(|| self.values.get(&pk).copied().unwrap_or(0.5));
                    let new = (base + (v - 0.5)).clamp(0.0, 1.0);
                    self.values.insert(pk, new);
                    self.unapplied.insert(pk);
                    self.send(reach.graph, pk, false);
                }
            }
            AssignmentKind::None => {}
        }
        self.played.push((target, v));
        Ok(())
    }
}

/// The controller input's copy of the controls driven (ControllerInput::drive's closures): the snapshot's values, its
/// live gains, and the graph's modulation queue.
struct SnapshotDrive<'a, 'b> {
    c: &'a mut ControllerInput,
    reach: &'a Reach<'b>,
}
impl Drive for SnapshotDrive<'_, '_> {
    fn controls(&mut self) -> (&mut Vec<Macro>, &mut BTreeMap<Destination, f64>, u32) {
        (&mut self.c.macros, &mut self.c.written, self.c.mapping_scene)
    }
    fn current(&self, m: &MacroTarget) -> Option<f64> {
        let values = &self.c.values;
        match m.kind {
            TargetKind::Parameter => values.get(&kind_key(AssignmentKind::Parameter, m.node, m.param, 0)).copied(),
            TargetKind::PartLevel => Some(values.get(&kind_key(AssignmentKind::PartLevel, 0, 0, m.part)).map_or(1.0, |v| v.clamp(0.0, 1.0))),
            TargetKind::PartMute => Some(values.get(&kind_key(AssignmentKind::PartMute, 0, 0, m.part)).copied().unwrap_or(0.0)),
            TargetKind::SendLevel => values.get(&(SEND_KEY, 0, m.bus, m.part)).map(|v| v.clamp(0.0, 1.0)),
            TargetKind::Macro => Some(self.c.macros.iter().find(|x| x.id == m.macro_id).map_or(0.0, |x| x.value)),
            TargetKind::Morph | TargetKind::Tempo => Some(0.0),
        }
    }
    fn apply(&mut self, m: &MacroTarget, x: f64) -> Result<(), String> {
        let c = &mut *self.c;
        match m.kind {
            TargetKind::Parameter => {
                let k = kind_key(AssignmentKind::Parameter, m.node, m.param, 0);
                if let Some(v) = c.values.get_mut(&k) {
                    *v = x;
                    c.unapplied.insert(k);
                    if !m.glide {
                        // else the Session's own drive glides it there, at the next service()
                        c.send(self.reach.graph, k, true);
                        c.driven.insert(k);
                    }
                }
            }
            TargetKind::PartLevel => c.set_fader(self.reach.graph, m.part, Some(x), None),
            TargetKind::PartMute => c.set_fader(self.reach.graph, m.part, None, Some(x >= 0.5)),
            TargetKind::SendLevel => c.set_send(self.reach.graph, m.part, m.bus, x),
            TargetKind::Morph => c.morph(self.reach, m.scene_from, m.scene_to, x)?,
            TargetKind::Tempo => {} // the Session's own drive sets it, at the next service()
            TargetKind::Macro => {}
        }
        Ok(())
    }
    /// A relative target's CLAP modulation, heard at the next block; the Session sends the same when it plays the move.
    fn modulate(&mut self, m: &MacroTarget, x: f64) {
        if let Some(r) = self.c.ranges.get(&kind_key(AssignmentKind::Parameter, m.node, m.param, 0)).filter(|r| r.writable) {
            self.reach.graph.queue_modulation(m.node, m.param, x * (r.maximum - r.minimum));
        }
    }
}

impl Session {
    /// Session::setControllers: the device's control groups and the controllers' ports, as the app resolves them.
    pub fn set_controllers(&mut self, groups: Vec<ControlGroup>, ports: Vec<ControllerPort>) -> Result<(), String> {
        if groups.len() > 64 || ports.len() > 64 {
            return Err("at most 64 control groups and 64 ports".to_owned());
        }
        self.controller.own = (groups, ports);
        let host = self.controller.host.clone();
        self.set_host_controllers(host.0, host.1)
    }

    /// Session::setHostControllers: the host profile's own groups (a panel's wheels, lever, pedals, with jump, follows
    /// and rest, which only a profile gives) and ports, after the app's.
    // shortcut: no ignored inputs yet (applyIgnored).
    pub fn set_host_controllers(&mut self, groups: Vec<ControlGroup>, ports: Vec<ControllerPort>) -> Result<(), String> {
        self.controller.host = (groups, ports);
        let (mut all_groups, mut all_ports) = self.controller.own.clone();
        all_groups.extend(self.controller.host.0.iter().cloned());
        all_ports.extend(self.controller.host.1.iter().cloned());
        let heard: Vec<_> = self.parts.iter().map(|p| self.input_for(p, &self.physical.assignments)).collect();
        self.controller.set(all_groups, all_ports);
        // Which controllers a Sound's assignment replaces follows the groups' functions.
        let changed = self.parts.iter().zip(&heard).any(|(p, h)| self.input_for(p, &self.physical.assignments) != *h);
        if changed {
            self.build_parts()?;
            self.sync_wires()?;
        }
        self.set_bank_lamps();
        Ok(())
    }

    /// Session::setHostStatus for its MIDI inputs: a changed list re-resolves the parts' device selectors, applied at
    /// once unless edits are staged (then with them). A part sending MIDI may send its input's.
    /// Apps' own sources (#985) are kept, unless the host now numbers one of its inputs the same.
    pub fn set_midi_inputs(&mut self, mut inputs: Vec<MidiEndpoint>) {
        let apps: Vec<MidiEndpoint> =
            self.midi_inputs.iter().filter(|e| e.kind == EndpointKind::App && !inputs.iter().any(|i| i.source == e.source || i.name == e.name)).cloned().collect();
        inputs.extend(apps);
        self.replace_midi_inputs(inputs);
    }
    pub(super) fn replace_midi_inputs(&mut self, inputs: Vec<MidiEndpoint>) {
        if inputs == self.midi_inputs {
            return;
        }
        let gone: Vec<u8> = self.midi_inputs.iter().map(|e| e.source).filter(|s| !inputs.iter().any(|e| e.source == *s)).collect();
        self.shared.gone_sources.fetch_or(gone.iter().filter(|s| **s < 64).fold(0, |mask, s| mask | 1 << s), Release);
        self.midi_inputs = inputs;
        let apps = self.midi_inputs.iter().filter(|e| e.kind == EndpointKind::App && e.source < 64).fold(0u64, |m, e| m | 1 << e.source);
        self.shared.unshifted.store(apps, Release);
        self.release_sources(&gone);
        self.apply_ignored();
        if self.parts.iter().any(|p| !p.input.devices.is_empty() || !p.midi_out.devices.is_empty()) {
            self.resolve_selectors();
        }
    }
    /// The parts' device selectors resolved again, applied at once unless edits are staged (then with them).
    pub(super) fn resolve_selectors(&mut self) {
        let staged = self.staged;
        // Devices coming and going are not edits. shortcut: the C++ only logs a failure here; so does nothing here.
        let _ = self.quietly(|s| {
            s.edit_wires(Session::build_parts)?;
            if !staged {
                s.commit()?;
            }
            Ok::<(), String>(())
        });
    }

    /// Session::setControlView: what controllers.view sets.
    pub fn set_control_view(&mut self, view: ControlView) -> Result<(), String> {
        self.controller.view(view)
    }

    /// Session::controllerState (ControllerInput::state): the positions, the control moved last and how many moves, the
    /// navigation totals, and with input.controls on what the absolute controls wait to pick up.
    pub fn controller_state(&self) -> ControllerState {
        let c = &self.controller;
        let waiting = if self.input_controls() {
            c.mapping.waiting(&c.source, &c.groups, c.part, &c.positions, &|a| value_of(&c.values, &c.macros, c.scene, false, a))
        } else {
            Vec::new()
        };
        ControllerState {
            part: c.part,
            lists: c.lists,
            positions: c.positions.clone(),
            touched: c.touched.clone(),
            touches: c.touches,
            navigation: c.navigation.clone(),
            waiting,
            octave_shift: c.octave_shift,
            transpose_shift: c.transpose_shift,
        }
    }

    /// What a MIDI input thread holds to hand its messages to the controller input.
    pub fn controller_midi_input(&self) -> ControllerMidi {
        ControllerMidi(self.controller.midi.clone())
    }
    /// Registers a callback invoked once per drain when a MIDI input thread pushes a controller message,
    /// so the host can wake the control thread immediately instead of waiting for the next 5 ms tick.
    pub fn set_controller_wake(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.controller.midi.set_wake(Some(Box::new(wake)));
    }
    /// No wake from now on: once this returns the last one set is not called again (Session::setControllerWake({})).
    pub fn clear_controller_wake(&mut self) {
        self.controller.midi.set_wake(None);
    }
    /// The controllers' MIDI messages dropped: neither the queue nor its table of each control's latest could hold
    /// them. The host adds them to the session status's midiEventDrops.
    pub fn midi_event_drops(&self) -> u64 {
        self.controller.midi.dropped()
    }

    /// The messages the MIDI threads handed over, mapped and played into the snapshot in order (what
    /// ControllerInput::midi does on the MIDI thread in the C++); service() applies them to the model.
    pub fn take_controller_midi(&mut self) {
        for (source, bytes, size) in self.controller.midi.drain() {
            self.controller_message(source, bytes.get(..size).unwrap_or_default());
        }
    }

    /// ControllerInput::midi: a message from the input numbered `source`.
    fn controller_message(&mut self, source: u8, bytes: &[u8]) {
        // input.controls off: the controller plays nothing; the parts keep notes, pedals and wheels.
        if !self.input_controls() {
            return;
        }
        let bound = self.controller.bindings.get(&source).cloned().unwrap_or_default();
        // A controller no profile describes: its control changes are controls by channel and number (not the channel mode
        // messages, and not an input left out).
        let cc = match *bytes {
            [status, number, value, ..]
                if bound.is_empty()
                    && status & 0xF0 == 0xB0
                    && number < 120
                    && self.midi_inputs.iter().any(|i| i.source == source)
                    && self.ignored_sources().checked_shr(source.into()).unwrap_or(0) & 1 == 0 =>
            {
                Some((cc_name((status & 15) + 1, number), f64::from(value & 0x7F) / 127.0))
            }
            _ => None,
        };
        let reach = Reach { graph: &self.graph, shared: &self.shared, playing: self.shared.status_playing.load(SeqCst) };
        let shared = &self.shared;
        let panic = || super::all_notes_off(shared);
        let c = &mut self.controller;
        if let Some((control, x)) = cc {
            let actions = {
                let ControllerInput { mapping, source, part, values, macros, scene, .. } = &mut *c;
                mapping.handle_cc(source, *part, &control, x, &|a: &Assignment| value_of(values, macros, *scene, reach.playing, a))
            };
            c.mapping.held_back = None;
            if actions.is_empty() {
                c.touched = control; // it moved, whatever it plays: Learn takes it
                c.touches += 1;
            }
            for action in actions {
                if c.play(&reach, &panic, action).is_err() {
                    return;
                }
            }
        }
        for (device, port) in &bound {
            let actions = {
                let ControllerInput { mapping, source, groups, part, positions, values, macros, scene, ranges, .. } = &mut *c;
                let value = |a: &Assignment| value_of(values, macros, *scene, reach.playing, a);
                let steps = |a: &Assignment| stepped_steps(ranges, a);
                mapping.handle(source, groups, *part, positions, device, *port, bytes, &value, &steps)
            };
            if let Some(control) = c.mapping.held_back.take().filter(|_| actions.is_empty()) {
                c.touched = control; // it moved, though it plays nothing until it picks up
                c.touches += 1;
            }
            for action in actions {
                // An error stops the message, as the C++'s exception does; what it played so far stays.
                if c.play(&reach, &panic, action).is_err() {
                    return;
                }
            }
        }
    }

    /// ControllerInput::control: a panel's control by identity. An input with a rest position (sprung) is conditioned about
    /// it. An extra input that follows a logical control (a lever's axis, `follows`) while the Performance leaves it
    /// linked drives that control, with the control's own input (a wheel) when it has one: the one holding the value is
    /// the latest to move, except that a sprung input takes over only when its position reaches or crosses the value,
    /// measured from its rest (so it does not drag back a value another input was left at), and then follows it, back to
    /// its rest when released; an input that stays where it is left takes over at once. A control alone is played as it
    /// came. Whether it played something.
    /// The panel's buttons with a function of their own (record, play, stop, TEMPO, WRITE while SHIFT is held) do it first.
    // shortcut: on the control thread (the C++ plays it on the host's panel thread, under the controller input's lock);
    // a host's panel thread hands its controls over as the MIDI threads do (MidiQueue) once a Rust host has a panel.
    pub fn controller_control(&mut self, control: &str, mut input: ControlInput) -> bool {
        if let Some(press) = self.function_button(control, input) {
            return press;
        }
        // SHIFT + Zone: mute/unmute the part, always (even with zoneSelect on).
        if self.controller.shift && input.kind == InputKind::Switch && input.value >= 0.5 {
            if let Some(n) = control.strip_prefix("button:").and_then(|s| s.parse::<u32>().ok()) {
                if (101..=108).contains(&n) {
                    let index = (n - 101) as usize + if self.controller.zone_offset { 8 } else { 0 };
                    if let Some((id, level, mute)) = super::assignments::fader_order(&self.parts)
                        .get(index)
                        .map(|p| (p.id, p.level, !p.mute))
                    {
                        if self.play_part_level(id, level, mute).is_ok() {
                            self.write_live_gains();
                            self.controller.compiled = None;
                        }
                        return true;
                    }
                }
            }
        }
        // Zone select: a convention button press selects the part instead of toggling its mute.
        if self.controller.zone_select && input.kind == InputKind::Switch && input.value >= 0.5 {
            if let Some(n) = control.strip_prefix("button:").and_then(|s| s.parse::<u32>().ok()) {
                if (101..=108).contains(&n) {
                    let index = (n - 101) as usize + if self.controller.zone_offset { 8 } else { 0 };
                    if let Some(id) = super::assignments::fader_order(&self.parts).get(index).map(|p| p.id) {
                        let was = self.controller.part;
                        self.controller.part = if was == id { 0 } else { id };
                        self.controller.compiled = None;
                        return true;
                    }
                }
            }
        }
        let c = &mut self.controller;
        if input.kind == InputKind::Switch && input.value < 0.5 && c.confirming.remove(control) {
            *c.navigation.entry("release".into()).or_insert(0) += 1;
        }
        let own = c.links.get(control).cloned();
        let declared = own.is_some(); // it follows a control or has a rest position: a lever or wheel
        let linked = own.as_ref().is_some_and(|(follows, _)| !follows.is_empty()) && !c.unlinked.contains(control);
        let logical = match &own {
            Some((follows, _)) if linked => follows.clone(),
            _ => control.to_owned(),
        };
        let rest = own.as_ref().map_or(f64::NAN, |o| o.1);
        if input.kind == InputKind::Absolute && !rest.is_nan() {
            input.value = conditioned(input.value, rest);
        }
        let shared = linked || c.links.iter().any(|(k, (follows, _))| follows == control && !c.unlinked.contains(k));
        if shared && input.kind == InputKind::Absolute {
            let held = c.holding.entry(logical.clone()).or_insert((f64::NAN, String::new()));
            let mut takes = held.0.is_nan() || held.1 == control || rest.is_nan();
            if !takes {
                let v = held.0;
                takes = (v - rest).abs() < 1e-9 || if v >= rest { input.value >= v } else { input.value <= v };
            }
            if !takes {
                control.clone_into(&mut c.touched);
                return false;
            }
            *held = (input.value, control.to_owned());
        }
        let played = self.played_control(&logical, input, control);
        if !played && declared {
            // A lever or wheel that plays nothing is still the control moved last, for learn and for a client to see
            // which one it is.
            control.clone_into(&mut self.controller.touched);
        }
        played
    }

    /// A panel button with a function of its own, on the press as the app's own buttons: whether it was one; none when the
    /// control is not such a button. A release does nothing.
    fn function_button(&mut self, control: &str, input: ControlInput) -> Option<bool> {
        let press = input.kind == InputKind::Switch && input.value >= 0.5;
        let mut update_bank_lamps = false;
        {
            let c = &mut self.controller;
            match control {
                "record" => self.recording.pressed |= press,
                "play" | "stop" if press => self.set_playing(control == "play"),
                "play" | "stop" => {}
                "tempo" if press => {
                    *c.navigation.entry("tempo".to_owned()).or_insert(0) += 1;
                    let at = i64::try_from(c.born.elapsed().as_millis()).unwrap_or(i64::MAX);
                    c.navigation.insert("tempoAt".to_owned(), at);
                }
                "tempo" => {}
                "menu" if press => *c.navigation.entry("apps".to_owned()).or_insert(0) += 1,
                "menu" => {}
                "write" if c.shift && press => *c.navigation.entry("reload".to_owned()).or_insert(0) += 1,
                "shift" => {
                    c.shift = press;
                    return None;
                }
                "panLevel" if press => {
                    c.knob_bank = KnobBank::PanLevel;
                    c.compiled = None;
                    update_bank_lamps = true;
                }
                "panLevel" => {}
                "ctrl" if press => {
                    c.knob_bank = KnobBank::Ctrl;
                    c.compiled = None;
                    update_bank_lamps = true;
                }
                "ctrl" => {}
                "assign" if press => {
                    c.knob_bank = KnobBank::Assign;
                    c.compiled = None;
                    update_bank_lamps = true;
                }
                "assign" => {}
                "zoneSelect" if press => {
                    c.zone_select = !c.zone_select;
                    update_bank_lamps = true;
                }
                "zoneSelect" => {}
                "zone9to16" if press => {
                    c.zone_offset = !c.zone_offset;
                    c.compiled = None;
                    update_bank_lamps = true;
                }
                "zone9to16" => {}
                "octaveDown" | "octaveUp" | "transpose" => {}
                _ => return None,
            }
        }
        if matches!(control, "octaveDown" | "octaveUp" | "transpose") {
            self.octave_transpose_button(control, press);
        }
        if update_bank_lamps {
            self.set_bank_lamps();
        }
        Some(press)
    }

    /// Set the LED lamps for the active knob bank, zoneSelect and zone9to16.
    fn set_bank_lamps(&mut self) {
        use super::Lamp;
        let bank = self.controller.knob_bank;
        let lamps = [
            Lamp { control: "panLevel".into(), on: bank == KnobBank::PanLevel, ..Lamp::default() },
            Lamp { control: "ctrl".into(), on: bank == KnobBank::Ctrl, ..Lamp::default() },
            Lamp { control: "assign".into(), on: bank == KnobBank::Assign, ..Lamp::default() },
            Lamp { control: "zoneSelect".into(), on: self.controller.zone_select, ..Lamp::default() },
            Lamp { control: "zone9to16".into(), on: self.controller.zone_offset, ..Lamp::default() },
        ];
        let _ = self.set_lamps(&lamps);
    }

    /// Octave/transpose button press and release (#982).
    fn octave_transpose_button(&mut self, control: &str, press: bool) {
        let c = &mut self.controller;
        match (control, press) {
            ("transpose", true) => {
                c.transpose_held = true;
                c.transpose_adjusted = false;
            }
            ("transpose", false) => {
                if !c.transpose_adjusted && c.transpose_shift != 0 {
                    c.transpose_shift = 0;
                }
                c.transpose_held = false;
            }
            ("octaveDown", true) | ("octaveUp", true) => {
                let up = control == "octaveUp";
                if control == "octaveDown" { c.octave_down_held = true; }
                if control == "octaveUp" { c.octave_up_held = true; }
                if c.transpose_held {
                    c.transpose_adjusted = true;
                    let delta: i8 = if up { 1 } else { -1 };
                    c.transpose_shift = (c.transpose_shift + delta).clamp(-12, 12);
                } else {
                    let delta: i8 = if up { 12 } else { -12 };
                    c.octave_shift = (c.octave_shift + delta).clamp(-36, 36);
                }
                // Both octave buttons: reset the active mode.
                if c.octave_down_held && c.octave_up_held {
                    if c.transpose_held {
                        c.transpose_shift = 0;
                        c.transpose_adjusted = true;
                    } else {
                        c.octave_shift = 0;
                    }
                }
            }
            ("octaveDown", false) => { c.octave_down_held = false; }
            ("octaveUp", false) => { c.octave_up_held = false; }
            _ => {}
        }
        self.shared.note_shift.store(
            (c.octave_shift as i16 + c.transpose_shift as i16).clamp(-48, 48) as i8,
            std::sync::atomic::Ordering::Release,
        );
        self.set_octave_transpose_lamps();
    }

    fn set_octave_transpose_lamps(&mut self) {
        let c = &self.controller;
        let lamps = [
            super::hosts::Lamp { control: "octaveDown".into(), on: c.octave_shift < 0, ..super::hosts::Lamp::default() },
            super::hosts::Lamp { control: "octaveUp".into(), on: c.octave_shift > 0, ..super::hosts::Lamp::default() },
            super::hosts::Lamp { control: "transpose".into(), on: c.transpose_shift != 0 || c.transpose_held, ..super::hosts::Lamp::default() },
        ];
        let _ = self.set_lamps(&lamps);
    }

    /// Reset octave and transpose to zero (#982), for the UI or for both-buttons-together.
    pub fn reset_octave_transpose(&mut self) {
        let c = &mut self.controller;
        c.octave_shift = 0;
        c.transpose_shift = 0;
        c.transpose_held = false;
        c.octave_down_held = false;
        c.octave_up_held = false;
        c.transpose_adjusted = false;
        self.shared.note_shift.store(0, std::sync::atomic::Ordering::Release);
        self.set_octave_transpose_lamps();
    }
    /// ControllerInput::control(name, input, navigation): in list mode (`controllers.view` `lists: true`) the control
    /// does not play and always records its navigation; outside list mode it plays first and records navigation only if
    /// nothing played it.
    pub fn controller_control_with_navigation(&mut self, control: &str, input: ControlInput, navigation: Navigation) -> bool {
        if let Some(press) = self.function_button(control, input) {
            return press;
        }
        let lists = self.controller.lists;
        let played = if lists { false } else { self.controller_control(control, input) };
        if !played || lists {
            let delta = match navigation.action {
                NavigationAction::Move | NavigationAction::Step => i64::from(navigation.steps),
                NavigationAction::Confirm | NavigationAction::Cancel | NavigationAction::Apps | NavigationAction::Number | NavigationAction::Bank | NavigationAction::Library => 1,
            };
            if navigation.action == NavigationAction::Confirm {
                self.controller.confirming.insert(control.to_owned());
            }
            *self.controller.navigation.entry(navigation_key(navigation.action, navigation.pane)).or_insert(0) += delta;
        }
        played
    }

    /// ControllerInput::played: what the control is assigned plays; a panel control with a standard controller's
    /// function (a hold jack: sustain; the lever: pitchBend, modulation) sends that controller to the parts from the
    /// built-in source, as a MIDI controller's own message reaches them, unless the Performance has reassigned the
    /// control itself. A Sound's own assignment of the control drives its target as well.
    fn played_control(&mut self, control: &str, input: ControlInput, physical: &str) -> bool {
        let (mut played, mut mapped, mut held_back) = (false, false, false);
        let (mut controller, mut function) = (-1, String::new());
        // input.controls off: the assignable control plays nothing; the standard function below still reaches the parts.
        if self.input_controls() {
            let reach = Reach { graph: &self.graph, shared: &self.shared, playing: self.shared.status_playing.load(SeqCst) };
            let shared = &self.shared;
            let panic = || super::all_notes_off(shared);
            let c = &mut self.controller;
            let actions = {
                let ControllerInput { mapping, source, groups, part, positions, values, macros, scene, ranges, .. } = &mut *c;
                let value = |a: &Assignment| value_of(values, macros, *scene, reach.playing, a);
                let steps = |a: &Assignment| stepped_steps(ranges, a);
                mapping.handle_control(source, groups, *part, positions, control, input, &value, &steps)
            };
            held_back = c.mapping.held_back.take().is_some();
            for action in actions {
                // An error stops the control, as the C++'s exception does; what it played so far stays.
                if c.play(&reach, &panic, action).is_err() {
                    break;
                }
                (played, mapped) = (true, true);
            }
        }
        let c = &self.controller;
        for r in resolve_controls(&c.source, &c.groups, c.part, &c.positions) {
            if r.control == control && (r.target.kind == AssignmentKind::None || r.passes) {
                if let Some(&(_, n)) = FUNCTION_CONTROLLERS.iter().find(|f| f.0 == r.function) {
                    controller = n;
                } else if r.function == "pitchBend" || r.function == "aftertouch" {
                    function = r.function;
                }
            }
        }
        if !function.is_empty() {
            let v = input.value.clamp(0.0, 1.0);
            let sent = if function == "pitchBend" { self.pitch_bend(bend_of(v), 0) } else { self.channel_pressure((v * 127.0).round() as i32, 0) };
            played = sent.unwrap_or(played);
        }
        if controller >= 0 {
            let v = if input.kind == InputKind::Switch { f64::from(u8::from(input.value >= 0.5)) } else { input.value.clamp(0.0, 1.0) };
            played = self.controller(controller, (v * 127.0).round() as i32, 0).unwrap_or(played);
        }
        if played {
            // Counted as any played control is: the control moved last (by the input's own identity, a lever's axis not
            // the control it drove), and the moves so far.
            let c = &mut self.controller;
            physical.clone_into(&mut c.touched);
            if !mapped && (controller >= 0 || !function.is_empty()) {
                c.touches += 1;
            }
        } else if held_back {
            // It moved, though it plays nothing until it picks up.
            let c = &mut self.controller;
            physical.clone_into(&mut c.touched);
            c.touches += 1;
        }
        played
    }

    /// ControllerInput::service: what the controls played applied to the model, then the snapshot compiled again
    /// where what it reads has changed.
    pub(super) fn service_controllers(&mut self) {
        let c = &mut self.controller;
        let played = std::mem::take(&mut c.played);
        let moves = c.moves;
        c.unapplied.clear();
        let sent = std::mem::take(&mut c.sent);
        let driven = std::mem::take(&mut c.driven);
        c.gains.clear();
        // A parameter a control's target set here plays at that value once a block has run: the controls set it, not
        // something else, so the Session's drive does not rebase on it.
        for k in &driven {
            let (_, node, param, _) = *k;
            let at: Destination = (TargetKind::Parameter, node, param, 0, 0);
            let (Some(&plain), true) = (sent.get(k), self.controls.written.contains_key(&at) && self.has_parameter(node, param)) else { continue };
            let (Ok(info), Ok(now)) = (self.find_parameter(node, param), self.parameter(node, param)) else { continue };
            if info.maximum <= info.minimum {
                continue;
            }
            let span = info.maximum - info.minimum;
            let now = (now - info.minimum) / span;
            if (now - (plain - info.minimum) / span).abs() < 1e-9 {
                self.controls.written.insert(at, now);
            }
        }
        let moved = !played.is_empty();
        if moved {
            // The latest value per continuous target, mutes and scenes each in order.
            let actions = played.into_iter().map(|(target, value)| Action { control: String::new(), target, value }).collect();
            for a in ControllerMapping::latest(actions) {
                let _ = self.apply_played(&a.target, a.value); // shortcut: the C++ logs a failure to stderr and goes on; nothing logs here
            }
            // The model has every move now. With no newer move on its way, the live gains take the model's values;
            // otherwise those the newer moves wrote win over the older a scene's edit has just written.
            if self.controller.moves == moves {
                self.write_live_gains();
            } else {
                for (&slot, &gain) in &self.controller.gains {
                    self.graph.set_live_gain(u32::from(slot), gain, true);
                }
            }
        }
        self.refresh_controllers(moved);
    }

    /// ControllerInput::resend: after the Session sent its waiting parameter values to the plugins, a parameter a control
    /// moved since service() took the moves goes to the graph again, so the older value just sent is not the last the
    /// plugin hears.
    pub(super) fn resend_controllers(&mut self) {
        let c = &mut self.controller;
        for k in &c.unapplied {
            // A value still waiting in the Session is replaced by this one at the next service().
            if let Some(&plain) = c.sent.get(k) {
                if !self.pending.contains_key(&(k.1, k.2)) {
                    self.graph.queue_parameter(k.1, k.2, plain);
                }
            }
        }
    }

    /// ControllerInput::apply: one move applied to the model.
    fn apply_played(&mut self, t: &Assignment, value: f64) -> Result<(), String> {
        let part = |s: &Session, id: u32| s.parts.iter().find(|x| x.id == id).map(|p| (p.level, p.mute));
        match t.kind {
            AssignmentKind::Parameter => {
                if self.has_parameter(t.node, t.param) {
                    let info = self.find_parameter(t.node, t.param)?;
                    self.set_parameter(t.node, t.param, info.minimum + value * (info.maximum - info.minimum))?;
                }
            }
            AssignmentKind::Control => self.play_macro(t.id, value, false)?,
            AssignmentKind::PartLevel => {
                if let Some((_, mute)) = part(self, t.id) {
                    self.play_part_level(t.id, value, mute)?;
                }
            }
            AssignmentKind::PartMute => {
                if let Some((level, _)) = part(self, t.id) {
                    self.play_part_level(t.id, level, value >= 0.5)?;
                }
            }
            AssignmentKind::PartPan => {
                let pan = value * 2.0 - 1.0;
                self.play_part_pan(t.id, pan)?;
            }
            AssignmentKind::Scene => self.select_scene(t.id)?,
            AssignmentKind::SendLevel => self.play_send(t.id, t.param, value)?,
            AssignmentKind::Bypass => self.play_bypass(t.node, value >= 0.5)?,
            AssignmentKind::Transport => self.tell_link(value >= 0.5), // played at once, told here
            AssignmentKind::RoleOffset => {
                let role = t.param;
                let params = role_offset_params(&self.controller.source, role);
                for (node, param) in params {
                    if self.has_parameter(node, param) {
                        let info = self.find_parameter(node, param)?;
                        let base = self.controller.role_bases.get(&(role, node, param)).copied().unwrap_or(0.5);
                        let norm = (base + (value - 0.5)).clamp(0.0, 1.0);
                        self.set_parameter(node, param, info.minimum + norm * (info.maximum - info.minimum))?;
                    }
                }
                if (value - 0.5).abs() < 1e-9
                    && self.controller.role_offsets.get(&role).is_none_or(|&cur| (cur - 0.5).abs() < 1e-9)
                {
                    self.controller.role_bases.retain(|&(r, _, _), _| r != role);
                }
            }
            AssignmentKind::None | AssignmentKind::Panic => {} // a panic was played at once
        }
        Ok(())
    }

    /// Session::playPartLevel: a part's fader played, not edited.
    fn play_part_level(&mut self, id: u32, level: f64, mute: bool) -> Result<(), String> {
        self.find_part(id)?;
        if !level.is_finite() || level < 0.0 {
            return Err("invalid part level".to_owned());
        }
        let change = |s: &mut Session| {
            for p in s.parts.iter_mut().filter(|p| p.id == id) {
                (p.level, p.mute) = (level, mute);
            }
        };
        if self.live_fader(id) {
            // Session::editFaders, its live gains left to the caller.
            self.edit_faders(|s| { change(s); Ok(()) }, false)?;
        } else {
            self.edit_wires(|s| {
                change(s);
                s.build_parts()
            })?;
        }
        self.commit()
    }

    /// A part's pan played, not edited.
    fn play_part_pan(&mut self, id: u32, pan: f64) -> Result<(), String> {
        let pan = pan.clamp(-1.0, 1.0);
        if !self.parts.iter().any(|p| p.id == id) {
            return Ok(());
        }
        let change = |s: &mut Session| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.pan = pan;
            }
        };
        if self.live_pan(id) {
            self.edit_faders(|s| { change(s); Ok(()) }, false)?;
        } else {
            self.edit_wires(|s| {
                change(s);
                s.build_parts()
            })?;
        }
        self.commit()
    }

    /// A part's send played, not edited, as a control's target on it is; its live gain is left to the caller. A send or bus
    /// gone since is nothing.
    fn play_send(&mut self, part: u32, bus: u32, level: f64) -> Result<(), String> {
        let sent = |p: &super::Part| p.id == part && p.sends.iter().any(|x| x.bus == bus);
        if !self.parts.iter().any(sent) {
            return Ok(());
        }
        self.quietly(|s| {
            let change = |s: &mut Session| {
                for x in s.parts.iter_mut().filter(|p| p.id == part).flat_map(|p| &mut p.sends).filter(|x| x.bus == bus) {
                    x.level = level;
                }
            };
            if s.live_send(part, bus) {
                s.edit_faders(|s| { change(s); Ok(()) }, false)?;
            } else {
                s.edit_wires(|s| {
                    change(s);
                    s.build_parts()
                })?;
                s.ramp_gains = true;
            }
            s.commit()
        })
    }

    /// A plugin's bypass played, not edited, as a scene switches it.
    fn play_bypass(&mut self, node: u32, bypassed: bool) -> Result<(), String> {
        if !self.nodes.contains_key(&node) || self.enabled(node) != bypassed {
            return Ok(()); // gone since, or so already
        }
        self.quietly(|s| {
            s.set_node_enabled(node, !bypassed)?;
            s.commit()
        })
    }

    /// ControllerInput::liveScene: whether selecting the scene now changes only what blend() plays, and at once.
    fn live_scene(&self, s: &Scene) -> bool {
        if s.glide != 0 || self.staged {
            return false;
        }
        let has = |kind: u32| s.scope & kind != 0;
        if has(ENABLED) {
            if self.nodes.keys().any(|n| s.off.contains(n) != self.disabled.contains(n)) {
                return false;
            }
            if self.wires.iter().any(|w| w.enabled == s.off_wires.contains(&WireRef::of(w))) {
                return false;
            }
        }
        if has(MIX) && (s.master_level != self.master_level || s.master_pan != self.master_pan) && self.static_master {
            return false;
        }
        for state in &s.parts {
            for p in self.parts.iter().filter(|p| p.id == state.part) {
                if has(MUTES) && (state.solo != p.solo || (state.mute != p.mute && !self.live_fader(p.id))) {
                    return false;
                }
                if !has(MIX) {
                    continue;
                }
                if !self.part_untouched(p.id, PartUntouchedKind::Level)
                    && ((state.level != p.level && !self.live_fader(p.id)) || (state.pan != p.pan && !self.live_pan(p.id)))
                {
                    return false;
                }
                if !self.part_untouched(p.id, PartUntouchedKind::Sends) {
                    for send in &p.sends {
                        for was in &state.sends {
                            if was.0 == send.bus && was.1 != send.level && !self.live_send(p.id, send.bus) {
                                return false;
                            }
                        }
                    }
                }
                for sp in &p.splits {
                    for lane in &state.lanes {
                        if lane.split != sp.id {
                            continue;
                        }
                        let Some(current) = usize::try_from(lane.lane).ok().and_then(|i| sp.lanes.get(i)) else { continue };
                        let now = LaneState {
                            split: lane.split,
                            lane: lane.lane,
                            level: current.level,
                            pan: current.pan,
                            mute: current.mute,
                            solo: current.solo,
                        };
                        if now != *lane {
                            return false;
                        }
                    }
                }
            }
        }
        if has(MIX) {
            for w in self.wires.iter().filter(|w| w.owner == WireOwner::User) {
                let now = |m: &WireMix| WireMix { wire: m.wire, level: w.level, pan: w.pan, mute: w.mute, solo: w.solo };
                if s.wires.iter().any(|m| m.wire == WireRef::of(w) && now(m) != *m) {
                    return false;
                }
            }
        }
        // A control the scene moves drives its targets: each must play live too.
        // Each control worked out once, so many paths through the same controls take no longer than their targets.
        fn live(s: &Session, id: u32, known: &mut BTreeMap<u32, bool>) -> bool {
            if let Some(&k) = known.get(&id) {
                return k;
            }
            known.insert(id, false); // while being worked out: a loop plays no control live
            let all = s.controls.list.iter().find(|m| m.id == id).is_none_or(|m| {
                m.targets.iter().all(|t| match t.kind {
                    TargetKind::Parameter | TargetKind::Morph | TargetKind::Tempo => true,
                    TargetKind::Macro => live(s, t.macro_id, known),
                    TargetKind::SendLevel => s.live_send(t.part, t.bus),
                    _ => s.live_fader(t.part),
                })
            });
            known.insert(id, all);
            all
        }
        let mut known = BTreeMap::new();
        if has(PARAMETERS) {
            for &(id, value) in &s.macros {
                for m in self.controls.list.iter().filter(|m| m.id == id) {
                    if m.value != value && !m.targets.iter().any(|t| t.kind == TargetKind::Morph) && !live(self, id, &mut known) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// ControllerInput::refresh: the snapshot, compiled again when the Session, the inputs or the groups changed.
    // shortcut: compiled whole on every change of the Session (a parameter turned on screen too), as the C++ does.
    fn refresh_controllers(&mut self, moved: bool) {
        let live = self.live_values();
        let c = &self.controller;
        if !moved && c.compiled == Some((self.sequence, self.revision)) && c.inputs == self.midi_inputs && c.live_seen.as_ref() == Some(&live) {
            return;
        }
        let mut source = self.assignment_source(self.physical.assignments.clone());
        let mut values: BTreeMap<Key, f64> = BTreeMap::new();
        for p in &self.parts {
            values.insert(kind_key(AssignmentKind::PartLevel, 0, 0, p.id), p.level);
            values.insert(kind_key(AssignmentKind::PartMute, 0, 0, p.id), if p.mute { 1.0 } else { 0.0 });
            values.insert(kind_key(AssignmentKind::PartPan, 0, 0, p.id), (p.pan + 1.0) / 2.0);
            for x in &p.sends {
                values.insert((SEND_KEY, 0, x.bus, p.id), x.level);
            }
        }
        let mut ranges = BTreeMap::new();
        for (&id, node) in &source.nodes {
            values.insert(kind_key(AssignmentKind::Bypass, id, 0, 0), f64::from(u8::from(!self.enabled(id))));
            for param in &node.params {
                let k = kind_key(AssignmentKind::Parameter, id, param.id, 0);
                let (Ok(info), Ok(now)) = (self.find_parameter(id, param.id), self.parameter(id, param.id)) else { continue };
                values.insert(k, if info.maximum > info.minimum { (now - info.minimum) / (info.maximum - info.minimum) } else { 0.0 });
                let range = Range {
                    minimum: info.minimum,
                    maximum: info.maximum,
                    stepped: info.flags & CLAP_PARAM_IS_STEPPED != 0,
                    writable: info.flags & CLAP_PARAM_IS_READONLY == 0,
                };
                ranges.insert(k, range);
            }
        }
        let mut slots = BTreeMap::new();
        for (&part, &slot) in &self.fader_slots {
            if self.live_fader(part) {
                slots.insert(part, slot);
            }
        }
        let mut pans = BTreeMap::new();
        for (&part, &slot) in &self.pan_slots {
            if self.live_pan(part) {
                pans.insert(part, slot);
            }
        }
        let mut sends = BTreeMap::new();
        for (&(part, bus), &slot) in &self.send_slots {
            if self.live_send(part, bus) {
                sends.insert((part, bus), slot);
            }
        }
        let stereo = self.graph.output_ports().first().is_some_and(|p| p.channels == 2);
        let scenes = self.scenes.list.clone();
        let live_scenes: BTreeSet<u32> = scenes.iter().filter(|s| self.live_scene(s)).map(|s| s.id).collect();
        let mut bindings: BTreeMap<u8, Vec<(String, u32)>> = BTreeMap::new();
        for input in &self.midi_inputs {
            for port in self.controller.ports.iter().filter(|p| p.input == input.name) {
                bindings.entry(input.source).or_default().push((port.device.clone(), port.port));
            }
        }
        let c = &mut self.controller;
        source.screen.clone_from(&c.screen);
        source.momentary.clone_from(&self.physical.momentary);
        source.scene_select.clone_from(&self.scene_select);
        source.knob_bank = c.knob_bank;
        source.zone_offset = c.zone_offset;
        c.source = source;
        // A value played since the moves were taken is newer than the model's.
        for k in &c.unapplied {
            if let Some(&v) = c.values.get(k) {
                values.insert(*k, v);
            }
        }
        c.values = values;
        // A scene switch resets the role-offset state: the scene changes parameter values.
        if c.scene != self.scenes.selected {
            c.role_offsets.clear();
            c.role_bases.clear();
        }
        for (&role, &v) in &c.role_offsets {
            c.values.insert(kind_key(AssignmentKind::RoleOffset, 0, role, 0), v);
        }
        let mut macros = self.controls.list.clone();
        for m in &mut macros {
            if c.unapplied.contains(&kind_key(AssignmentKind::Control, 0, 0, m.id)) {
                if let Some(old) = c.macros.iter().find(|x| x.id == m.id) {
                    m.value = old.value;
                }
            }
        }
        c.macros = macros;
        c.written.clone_from(&self.controls.written);
        (c.mapping_scene, c.scene) = (self.scenes.mapping, self.scenes.selected);
        (c.slots, c.pans, c.sends) = (slots, pans, sends);
        (c.master, c.stereo) = (!self.static_master, stereo);
        (c.scenes, c.live_scenes) = (scenes, live_scenes);
        c.untouched_parts = self.scenes.untouched_parts.iter().copied().collect();
        c.ranges = ranges;
        c.bindings = bindings;
        c.positions.resize(c.groups.len(), 0);
        c.compiled = Some((self.sequence, self.revision));
        c.inputs.clone_from(&self.midi_inputs);
        c.live_seen = Some(live);
    }
}

/// Physical panel navigation action (physical_controls.h's Navigation::Action).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NavigationAction {
    #[default]
    Move,
    Confirm,
    Cancel,
    Step,
    /// Opens the app switcher.
    Apps,
    /// A numbered button, its number from 1 in `pane` (#21).
    Number,
    /// The button that makes the next number a bank's (#21).
    Bank,
    /// Goes to the Library, or from it back to the Performance (#275).
    Library,
}

/// Physical panel navigation in list views (physical_controls.h's Navigation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Navigation {
    pub action: NavigationAction,
    pub pane: i32,
    pub steps: i32,
}

impl Default for Navigation {
    fn default() -> Self {
        Self { action: NavigationAction::Move, pane: -1, steps: 1 }
    }
}

/// A navigation's key in ControllerState::navigation (physical_controls.h's navigationKey).
pub fn navigation_key(action: NavigationAction, pane: i32) -> String {
    let name = match action {
        NavigationAction::Move => "move",
        NavigationAction::Confirm => "confirm",
        NavigationAction::Cancel => "cancel",
        NavigationAction::Step => "step",
        NavigationAction::Apps => "apps",
        NavigationAction::Number => "number",
        NavigationAction::Bank => "bank",
        NavigationAction::Library => "library",
    };
    if pane < 0 {
        name.to_owned()
    } else {
        format!("{name}:{pane}")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_midi_queue_hands_over_in_order() {
        let q = MidiQueue::new();
        assert!(q.drain().is_empty());
        for lap in 0..3u8 {
            for i in 0..MIDI_QUEUE {
                assert!(q.push(lap, &[0xB0, (i % 128) as u8, 7, 9]), "slot {i} of lap {lap}");
            }
            let taken = q.drain();
            assert_eq!(taken.len(), MIDI_QUEUE);
            for (i, m) in taken.iter().enumerate() {
                assert_eq!(*m, (lap, [0xB0, (i % 128) as u8, 7], 3));
            }
        }
        assert!(q.push(5, &[0xD0, 64]));
        assert_eq!(q.drain(), vec![(5, [0xD0, 64, 0], 2)]);
        assert_eq!(q.dropped(), 0);
    }

    // A queue filled by a control thread busy for seconds: past it, every press and release pair of a switch is kept in
    // order (a release never before its press), a fader ends at its last value, and they come after the queue's in the
    // order they were played; a system message is dropped and counted.
    #[test]
    fn the_full_midi_queue_keeps_presses_releases_and_latest_values() {
        let q = MidiQueue::new();
        let fill = |q: &MidiQueue| {
            for i in 0..MIDI_QUEUE {
                assert!(q.push(1, &[0xB0, 1, (i % 128) as u8]));
            }
        };
        fill(&q);
        for v in 0..100u8 {
            assert!(q.push(1, &[0xB0, 7, v])); // a fader moved on: it ends at its last value
        }
        for _ in 0..3 {
            assert!(q.push(1, &[0xB0, 60, 127])); // a toggle button pressed and let go three times
            assert!(q.push(1, &[0xB0, 60, 0]));
        }
        assert!(q.push(2, &[0x90, 36, 100])); // a pad struck and let go on another input
        assert!(q.push(2, &[0x80, 36, 0]));
        assert!(q.push(2, &[0x90, 38, 90])); // a pad still held
        assert!(q.push(1, &[0xE2, 0, 80])); // pitch bend, its two bytes
        assert!(q.push(1, &[0xE2, 5, 90]));
        assert!(!q.push(1, &[0xF8]), "a clock tick holds no control's value");
        assert!(q.push(1, &[0xB0, 7, 101])); // the fader again, after the others
        assert_eq!(q.dropped(), 1);
        let taken = q.drain();
        assert_eq!(taken.get(MIDI_QUEUE - 1), Some(&(1, [0xB0, 1, ((MIDI_QUEUE - 1) % 128) as u8], 3)));
        let rest = taken.get(MIDI_QUEUE..).unwrap_or_default();
        let of = |bytes: [u8; 2]| rest.iter().filter(|m| m.1[0] == bytes[0] && m.1[1] == bytes[1]).map(|m| m.1[2]).collect::<Vec<_>>();
        assert_eq!(of([0xB0, 60]), [127, 0, 127, 0, 127, 0], "each press before its release, none lost");
        assert_eq!(of([0x90, 36]), [100], "the pad's press");
        assert_eq!(of([0x80, 36]), [0], "and its release");
        assert!(rest.iter().position(|m| m.1 == [0x90, 36, 100]) < rest.iter().position(|m| m.1 == [0x80, 36, 0]));
        assert_eq!(of([0x90, 38]), [90]);
        assert_eq!(of([0xE2, 5]), [90], "pitch bend's latest");
        assert_eq!(of([0xB0, 7]), [63, 101], "the fader: its last value below the middle, then its last");
        assert_eq!(rest.last(), Some(&(1, [0xB0, 7, 101], 3)), "played in the order they came");
        // The queue and the table taken, both hold messages again; a release whose press was played before comes alone.
        fill(&q);
        assert!(q.push(2, &[0x80, 38, 0]));
        let taken = q.drain();
        assert_eq!(taken.last(), Some(&(2, [0x80, 38, 0], 3)));
    }

    // Each drain frees the table's keys: more controls than one table holds, over two overflows, lose nothing; within one
    // overflow, a control past the table is dropped and counted.
    #[test]
    fn the_full_midi_queue_frees_its_keys_at_each_drain() {
        let q = MidiQueue::new();
        let controls = |q: &MidiQueue, first: usize, count: usize| {
            let mut kept = 0;
            for i in first..first + count {
                let (source, channel, number) = (1 + (i / 2048) as u8, ((i / 128) % 16) as u8, (i % 128) as u8);
                kept += usize::from(q.push(source, &[0x90 | channel, number, 0]));
            }
            kept
        };
        for round in 0..3 {
            for i in 0..MIDI_QUEUE {
                assert!(q.push(9, &[0xB0, (i % 128) as u8, 1]));
            }
            assert_eq!(controls(&q, round * MIDI_LATEST, MIDI_LATEST), MIDI_LATEST, "round {round}: every release kept");
            assert_eq!(q.drain().len(), MIDI_QUEUE + MIDI_LATEST);
        }
        assert_eq!(q.dropped(), 0);
        for i in 0..MIDI_QUEUE {
            assert!(q.push(9, &[0xB0, (i % 128) as u8, 1]));
        }
        assert_eq!(controls(&q, 0, MIDI_LATEST + 10), MIDI_LATEST);
        assert_eq!(q.dropped(), 10);
    }

    // Of two threads' messages for one control, the later one's bytes stay whichever is written last; both are counted.
    #[test]
    fn the_table_keeps_the_later_message() {
        let q = MidiQueue::new();
        let table = &q.tables[0];
        assert!(MidiQueue::keep_in(table, 5, 0, 20, 3, 0xB0, 7, 100));
        assert!(MidiQueue::keep_in(table, 5, 0, 19, 3, 0xB0, 7, 50)); // older, written after
        let v = table.iter().find(|s| s[0].load(Relaxed) == 5).map_or(0, |s| s[1].load(Relaxed));
        assert_eq!((v & 0xFF, v >> 26 & SEQUENCE, v >> 50 & COUNT), (100, 20, 2));
    }

    #[test]
    fn midi_threads_push_together() {
        let q = Arc::new(MidiQueue::new());
        let threads: Vec<_> = (0..4u8)
            .map(|t| {
                let q = q.clone();
                std::thread::spawn(move || (0..120u8).filter(|&i| q.push(t, &[0xB0, i, i])).count())
            })
            .collect();
        let pushed: usize = threads.into_iter().map(|t| t.join().unwrap_or(0)).sum();
        let mut last = [None::<u8>; 4];
        let mut taken = 0;
        for (s, b, _) in q.drain() {
            let Some(l) = last.get_mut(s as usize) else { continue };
            assert!(l.is_none_or(|l| b[1] == l + 1), "each thread's messages in its order");
            *l = Some(b[1]);
            taken += 1;
        }
        assert_eq!((pushed, taken), (480, 480));
    }

    // #667 item 14, measured off the device: the Rust maps a controller's message on the control thread, the C++ on the
    // MIDI thread at once; both queue the parameter for the next block. The difference is the hand-over: the control
    // thread woken (or its next 5 ms tick) and the message mapped there. This measures both parts on this machine:
    //   cargo test --release -p oscairn-control --lib mapping_latency -- --ignored --nocapture
    // (OSCAIRN_TEST_PLUGIN: a plugin with a parameter 1, the Basic Synth). What a FANTOM's cores, its MIDI and panel
    // threads' priorities and the audio buffer add, knob to sound, needs the keyboard.
    #[test]
    #[ignore = "a measurement, run by hand"]
    fn mapping_latency() -> Result<(), String> {
        use crate::session::{EndpointKind, MidiEndpoint, PartInput};
        use std::time::{Duration, Instant};
        let Some(synth) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        let (mut left, mut right) = (vec![0f32; 256], vec![0f32; 256]);
        let node = session.add("synth", &synth, "")?;
        let part = session.add_part("Keys", PartInput::default(), None)?;
        session.insert_into_part(part, 0, node, Default::default())?;
        session.commit()?;
        let midi = GroupMidi { device: "smk".into(), numbers: vec![21], ..GroupMidi::default() };
        let knobs = ControlGroup { kind: "knobs".into(), count: 1, midi, ..ControlGroup::default() };
        session.set_controllers(vec![knobs], vec![ControllerPort { input: "SMK".into(), device: "smk".into(), port: 1 }])?;
        session.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 3, name: "SMK".into(), port: 0 }]);
        session.assign("knob:1", Assignment { kind: AssignmentKind::Parameter, node, param: 1, id: 0 }, 0, false)?;
        for _ in 0..4 {
            session.service()?;
            audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256);
        }
        let percentiles = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            let at = |q: f64| v.get(((v.len() - 1) as f64 * q) as usize).copied().unwrap_or(0.0);
            format!("median {:.1} us, p99 {:.1} us, max {:.1} us", at(0.5), at(0.99), at(1.0))
        };
        // The mapping on the control thread: a knob's message taken and played into the snapshot and the graph's queue.
        let input = session.controller_midi_input();
        let mut mapped = Vec::new();
        for i in 0..2000u32 {
            input.push(3, &[0xB0, 21, (i % 128) as u8]);
            let t = Instant::now();
            session.take_controller_midi();
            mapped.push(t.elapsed().as_secs_f64() * 1e6);
            if i % 8 == 0 {
                session.service()?;
                audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256);
            }
        }
        let state = session.controller_state();
        assert!(state.touched == "knob:1" && state.touches > 1000, "the knob played its parameter");
        // The hand-over: a MIDI thread pushes and wakes the control thread, which takes it.
        let woken = std::sync::Arc::new((std::sync::Mutex::new(None::<Instant>), std::sync::Condvar::new()));
        let mut handed = Vec::new();
        for _ in 0..2000 {
            let w = woken.clone();
            let waiter = std::thread::spawn(move || {
                let (lock, ready) = &*w;
                let mut at = lock.lock().unwrap_or_else(|e| e.into_inner());
                while at.is_none() {
                    at = ready.wait(at).unwrap_or_else(|e| e.into_inner());
                }
                at.map(|t| t.elapsed())
            });
            std::thread::sleep(Duration::from_micros(200));
            {
                let (lock, ready) = &*woken;
                *lock.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                ready.notify_one();
            }
            if let Ok(Some(d)) = waiter.join() {
                handed.push(d.as_secs_f64() * 1e6);
            }
            *woken.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        eprintln!("mapping on the control thread: {}", percentiles(mapped));
        eprintln!("waking the control thread: {}", percentiles(handed));
        Ok(())
    }

    #[test]
    fn relative_encodings() {
        assert_eq!(relative_steps(Encoding::TwosComplement, 1, [0, 0]), 1);
        assert_eq!(relative_steps(Encoding::TwosComplement, 127, [0, 0]), -1);
        assert_eq!(relative_steps(Encoding::BinaryOffset, 63, [0, 0]), -1);
        assert_eq!(relative_steps(Encoding::SignMagnitude, 0x41, [0, 0]), -1);
        assert_eq!(relative_steps(Encoding::Steps, 9, [8, 9]), -1);
        assert_eq!(relative_steps(Encoding::Absolute, 9, [8, 9]), 0);
    }

    #[test]
    fn navigation_records_moves_in_list_mode_and_when_unmapped() -> Result<(), String> {
        assert_eq!(navigation_key(NavigationAction::Move, -1), "move");
        assert_eq!(navigation_key(NavigationAction::Move, 0), "move:0");
        assert_eq!(navigation_key(NavigationAction::Confirm, 1), "confirm:1");
        assert_eq!(navigation_key(NavigationAction::Cancel, -1), "cancel");
        assert_eq!(navigation_key(NavigationAction::Step, 2), "step:2");
        assert_eq!(navigation_key(NavigationAction::Number, 5), "number:5");
        assert_eq!(navigation_key(NavigationAction::Bank, -1), "bank");

        let mut session = Session::new(48_000.0, 128)?;
        let turn = ControlInput { kind: InputKind::Relative, value: 0.1 };
        let mv = Navigation { action: NavigationAction::Move, pane: 0, steps: 3 };
        // Outside list mode, an unmapped control records navigation.
        assert!(!session.controller_control_with_navigation("dial", turn, mv));
        assert_eq!(session.controller_state().navigation.get("move:0"), Some(&3));
        // Confirm and cancel increment by 1 regardless of steps.
        assert!(!session.controller_control_with_navigation("ok", turn, Navigation { action: NavigationAction::Confirm, pane: -1, steps: 5 }));
        assert!(!session.controller_control_with_navigation("esc", turn, Navigation { action: NavigationAction::Cancel, pane: 1, steps: 9 }));
        assert!(!session.controller_control_with_navigation("inc", turn, Navigation { action: NavigationAction::Step, pane: 0, steps: -2 }));
        let nav = session.controller_state().navigation;
        assert_eq!(nav.get("confirm"), Some(&1));
        assert_eq!(nav.get("cancel:1"), Some(&1));
        assert_eq!(nav.get("step:0"), Some(&-2));
        // The app switcher's button counts its presses.
        assert!(!session.controller_control_with_navigation("switch", turn, Navigation { action: NavigationAction::Apps, pane: -1, steps: 5 }));
        assert_eq!(session.controller_state().navigation.get("apps"), Some(&1));
        // And so does the one between the Library and the Performance (#275).
        assert!(!session.controller_control_with_navigation("sounds", turn, Navigation { action: NavigationAction::Library, pane: -1, steps: 5 }));
        assert_eq!(session.controller_state().navigation.get("library"), Some(&1));
        // A numbered button and BANK count presses, each number its own total (#21).
        let press = ControlInput { kind: InputKind::Switch, value: 1.0 };
        for (control, action, pane) in [("bank", NavigationAction::Bank, -1), ("tone2", NavigationAction::Number, 2), ("tone2", NavigationAction::Number, 2)] {
            assert!(!session.controller_control_with_navigation(control, press, Navigation { action, pane, steps: 1 }));
        }
        let nav = session.controller_state().navigation;
        assert_eq!((nav.get("bank"), nav.get("number:2"), nav.get("number:1")), (Some(&1), Some(&2), None));
        // In list mode, navigation is always recorded and the control does not play.
        session.set_control_view(ControlView { lists: Some(true), ..ControlView::default() })?;
        assert!(!session.controller_control_with_navigation("dial", turn, mv));
        assert_eq!(session.controller_state().navigation.get("move:0"), Some(&6));
        // The panel's PLAY and STOP drive the transport in list mode too, on the press, and move no list.
        let press = |value| ControlInput { kind: InputKind::Switch, value };
        assert!(session.controller_control_with_navigation("play", press(1.0), mv) && session.shared.playing.load(SeqCst));
        assert!(!session.controller_control_with_navigation("stop", press(0.0), mv) && session.shared.playing.load(SeqCst), "a release plays nothing");
        assert!(session.controller_control_with_navigation("stop", press(1.0), mv) && !session.shared.playing.load(SeqCst));
        assert_eq!(session.controller_state().navigation.get("move:0"), Some(&6));
        Ok(())
    }

    /// TEMPO counts its presses and says when the last was; SHIFT with WRITE counts a reload, WRITE alone is any button's
    /// (#471, #333). In list mode too.
    #[test]
    fn tempo_and_shift_write_are_counted_for_the_ui() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        let get = |s: &Session, key: &str| s.controller_state().navigation.get(key).copied();
        assert_eq!((get(&session, "tempo"), get(&session, "tempoAt"), get(&session, "reload")), (None, None, None), "nothing before a press");
        assert!(session.controller_control("tempo", switch(1.0)));
        assert!(!session.controller_control("tempo", switch(0.0)), "a release does nothing");
        let first = get(&session, "tempoAt").ok_or("no time of the press")?;
        std::thread::sleep(std::time::Duration::from_millis(30));
        session.set_control_view(ControlView { lists: Some(true), ..ControlView::default() })?;
        assert!(session.controller_control_with_navigation("tempo", switch(1.0), Navigation::default()));
        assert_eq!(get(&session, "tempo"), Some(2));
        let apart = get(&session, "tempoAt").unwrap_or(0) - first;
        assert!((30..5000).contains(&apart), "{apart} ms between presses 30 ms apart");

        assert!(!session.controller_control("write", switch(1.0)), "WRITE alone plays nothing unless assigned");
        assert_eq!(get(&session, "reload"), None);
        session.controller_control("shift", switch(1.0));
        assert!(session.controller_control("write", switch(1.0)));
        session.controller_control("write", switch(0.0));
        assert_eq!(get(&session, "reload"), Some(1));
        session.controller_control("shift", switch(0.0));
        assert!(!session.controller_control("write", switch(1.0)), "SHIFT let go");
        assert_eq!(get(&session, "reload"), Some(1));
        Ok(())
    }

    /// MENU opens the app switcher (#274): each press is counted, in list mode too, and a release is not.
    #[test]
    fn menu_is_counted_as_the_app_switchers_button() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        for (lists, presses) in [(false, 1), (true, 2)] {
            session.set_control_view(ControlView { lists: Some(lists), ..ControlView::default() })?;
            assert!(session.controller_control("menu", switch(1.0)));
            assert!(!session.controller_control("menu", switch(0.0)), "a release does nothing");
            assert_eq!(session.controller_state().navigation.get("apps"), Some(&presses));
        }
        Ok(())
    }

    #[test]
    fn controller_midi_push_wakes_once_per_drain() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let wakes = Arc::new(AtomicU64::new(0));
        let w = wakes.clone();
        session.set_controller_wake(move || {
            w.fetch_add(1, Relaxed);
        });
        let midi = session.controller_midi_input();
        assert!(midi.push(1, &[0xB0, 1, 64]));
        assert!(midi.push(1, &[0xB0, 1, 65]));
        assert_eq!(wakes.load(Relaxed), 1, "multiple pushes before drain wake once");
        session.take_controller_midi();
        assert!(midi.push(1, &[0xB0, 1, 66]));
        assert_eq!(wakes.load(Relaxed), 2, "next push after drain wakes again");
        session.take_controller_midi();
        session.clear_controller_wake(); // the host may free what the wake reaches
        assert!(midi.push(1, &[0xB0, 1, 67]));
        assert_eq!(wakes.load(Relaxed), 2, "no wake once cleared");
        Ok(())
    }

    /// Bank switching buttons set the knob bank mode and light the matching LED lamps (#979).
    #[test]
    fn bank_buttons_switch_the_knob_bank_and_light_lamps() -> Result<(), String> {
        use crate::session::{Lamp, Lamps};
        let mut session = Session::new(48_000.0, 128)?;
        let lamps: Arc<Mutex<Vec<Vec<Lamp>>>> = Arc::new(Mutex::new(Vec::new()));
        let l = lamps.clone();
        session.set_lamp_host(Some(Box::new(move |batch: &[Lamp]| {
            l.lock().unwrap().push(batch.to_vec());
            Ok(Lamps { supported: true, sent: batch.len() as u32, unknown: Vec::new() })
        })));
        let press = ControlInput { kind: InputKind::Switch, value: 1.0 };
        let release = ControlInput { kind: InputKind::Switch, value: 0.0 };
        // Press panLevel: lights panLevel lamp, turns off assign lamp.
        assert!(session.controller_control("panLevel", press));
        let last = lamps.lock().unwrap().last().cloned().unwrap_or_default();
        assert!(last.iter().any(|l| l.control == "panLevel" && l.on), "panLevel lamp on");
        assert!(last.iter().any(|l| l.control == "assign" && !l.on), "assign lamp off");
        // Release does nothing.
        let lamp_count = lamps.lock().unwrap().len();
        assert!(!session.controller_control("panLevel", release));
        assert_eq!(lamps.lock().unwrap().len(), lamp_count, "release sends no lamps");
        // Press ctrl: lights ctrl, turns off panLevel.
        assert!(session.controller_control("ctrl", press));
        let last = lamps.lock().unwrap().last().cloned().unwrap_or_default();
        assert!(last.iter().any(|l| l.control == "ctrl" && l.on), "ctrl lamp on");
        assert!(last.iter().any(|l| l.control == "panLevel" && !l.on), "panLevel lamp off");
        // Press assign: lights assign, turns off ctrl.
        assert!(session.controller_control("assign", press));
        let last = lamps.lock().unwrap().last().cloned().unwrap_or_default();
        assert!(last.iter().any(|l| l.control == "assign" && l.on), "assign lamp on");
        assert!(last.iter().any(|l| l.control == "ctrl" && !l.on), "ctrl lamp off");
        Ok(())
    }

    /// zoneSelect toggles zone-select mode; zone buttons select a part when active (#979).
    #[test]
    fn zone_select_makes_zone_buttons_select_parts() -> Result<(), String> {
        use crate::session::PartInput;
        let mut session = Session::new(48_000.0, 128)?;
        let p1 = session.add_part("Piano", PartInput::default(), None)?;
        let p2 = session.add_part("Strings", PartInput::default(), None)?;
        session.commit()?;
        let buttons = ControlGroup { kind: "buttons".into(), count: 8, role: GroupRole::Assign, ..ControlGroup::default() };
        session.set_controllers(vec![buttons], Vec::new())?;
        let press = ControlInput { kind: InputKind::Switch, value: 1.0 };
        assert_eq!(session.controller_state().part, 0, "no part selected initially");
        // zoneSelect defaults ON; button:101 selects the first part in fader order.
        assert!(session.controller_control("button:101", press));
        assert_eq!(session.controller_state().part, p1, "first zone button selects first part");
        // button:102 selects the second part.
        assert!(session.controller_control("button:102", press));
        assert_eq!(session.controller_state().part, p2, "second zone button selects second part");
        // Pressing the same button again deselects.
        assert!(session.controller_control("button:102", press));
        assert_eq!(session.controller_state().part, 0, "same button deselects");
        Ok(())
    }

    /// zone9to16 shifts to parts 9-16 for zone buttons in zone-select mode (#979).
    #[test]
    fn zone_offset_shifts_zone_select_to_parts_9_16() -> Result<(), String> {
        use crate::session::PartInput;
        let mut session = Session::new(48_000.0, 128)?;
        for i in 1..=16 {
            session.add_part(&format!("P{i}"), PartInput::default(), None)?;
        }
        session.commit()?;
        let buttons = ControlGroup { kind: "buttons".into(), count: 8, role: GroupRole::Assign, ..ControlGroup::default() };
        session.set_controllers(vec![buttons], Vec::new())?;
        let press = ControlInput { kind: InputKind::Switch, value: 1.0 };
        // zoneSelect defaults ON; shift to 9-16.
        session.controller_control("zone9to16", press);
        // button:101 with zone offset selects part 9 (index 8 in fader order).
        assert!(session.controller_control("button:101", press));
        assert_eq!(session.controller_state().part, 9, "zone offset shifts to part 9");
        Ok(())
    }

    /// zoneSelect defaults ON at boot: zone buttons select parts without pressing the zoneSelect
    /// button first; set_bank_lamps runs when host controllers are set (#979).
    #[test]
    fn zone_select_defaults_on_at_boot() -> Result<(), String> {
        use crate::session::PartInput;
        let mut session = Session::new(48_000.0, 128)?;
        let p1 = session.add_part("P1", PartInput::default(), None)?;
        session.commit()?;
        let buttons = ControlGroup { kind: "buttons".into(), count: 8, role: GroupRole::Assign, ..ControlGroup::default() };
        session.set_controllers(vec![buttons], Vec::new())?;
        let press = ControlInput { kind: InputKind::Switch, value: 1.0 };
        // Without pressing zoneSelect, zone buttons select parts (zone_select defaults ON).
        assert!(session.controller_control("button:101", press));
        assert_eq!(session.controller_state().part, p1, "zone select active at boot");
        Ok(())
    }

    /// SHIFT + Zone buttons mute/unmute even when zoneSelect is ON (#979).
    #[test]
    fn shift_zone_mutes_while_zone_select_on() -> Result<(), String> {
        use crate::session::PartInput;
        let mut session = Session::new(48_000.0, 128)?;
        session.add_part("Piano", PartInput::default(), None)?;
        session.add_part("Strings", PartInput::default(), None)?;
        session.commit()?;
        let buttons = ControlGroup { kind: "buttons".into(), count: 8, role: GroupRole::Assign, ..ControlGroup::default() };
        session.set_controllers(vec![buttons], Vec::new())?;
        let press = ControlInput { kind: InputKind::Switch, value: 1.0 };
        // zoneSelect is ON by default. Hold SHIFT and press button:101 to mute part 1.
        session.controller_control("shift", press);
        assert!(session.controller_control("button:101", press), "SHIFT+Zone mutes");
        assert!(session.parts.iter().find(|p| p.id == 1).unwrap().mute, "part 1 muted after SHIFT+Zone");
        // SHIFT+button:101 again unmutes.
        assert!(session.controller_control("button:101", press), "SHIFT+Zone unmutes");
        assert!(!session.parts.iter().find(|p| p.id == 1).unwrap().mute, "part 1 unmuted after second SHIFT+Zone");
        Ok(())
    }

    /// zone9to16 shifts mute buttons to parts 9-16 when zoneSelect is OFF (#979).
    #[test]
    fn zone_offset_shifts_mute_buttons() -> Result<(), String> {
        use crate::session::PartInput;
        let mut session = Session::new(48_000.0, 128)?;
        for i in 1..=16 {
            session.add_part(&format!("P{i}"), PartInput::default(), None)?;
        }
        session.commit()?;
        let buttons = ControlGroup { kind: "buttons".into(), count: 8, role: GroupRole::Assign, ..ControlGroup::default() };
        session.set_controllers(vec![buttons], Vec::new())?;
        let press = ControlInput { kind: InputKind::Switch, value: 1.0 };
        // Turn zoneSelect OFF so buttons revert to mute behavior.
        session.controller_control("zoneSelect", press);
        // Turn zone9to16 ON, then service to refresh the assignment source.
        session.controller_control("zone9to16", press);
        session.service_controllers();
        // button:101 should mute part 9 (shifted by +8).
        session.controller_control("button:101", press);
        session.service_controllers();
        assert!(session.parts.iter().find(|p| p.id == 9).unwrap().mute, "zone offset shifts mute to part 9");
        assert!(!session.parts.iter().find(|p| p.id == 1).unwrap().mute, "part 1 unaffected");
        Ok(())
    }

    /// RoleOffset knobs use persistent base values and survive clamping (#979).
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn role_offset_uses_base_values_and_survives_clamping() -> Result<(), String> {
        use super::super::assignments::{AssignableNode, AssignableParam};
        use crate::session::PartInput;
        let mut session = Session::new(48_000.0, 128)?;
        session.add_part("Synth A", PartInput::default(), None)?;
        session.add_part("Synth B", PartInput::default(), None)?;
        session.commit()?;
        // Inject fake nodes with a "cutoff" role (role 1) into the controller's source.
        let node_a = AssignableNode::test(100, "Synth A", true, vec![AssignableParam::test(10, "cutoff")]);
        let node_b = AssignableNode::test(200, "Synth B", true, vec![AssignableParam::test(20, "cutoff")]);
        {
            let c = &mut session.controller;
            c.source.parts = session.parts.clone();
            c.source.parts[0].chain = vec![100];
            c.source.parts[1].chain = vec![200];
            c.source.nodes.insert(100, node_a);
            c.source.nodes.insert(200, node_b);
            let pk_a = kind_key(AssignmentKind::Parameter, 100, 10, 0);
            let pk_b = kind_key(AssignmentKind::Parameter, 200, 20, 0);
            c.values.insert(pk_a, 0.9);
            c.values.insert(pk_b, 0.3);
            c.ranges.insert(pk_a, Range { minimum: 0.0, maximum: 1.0, stepped: false, writable: false });
            c.ranges.insert(pk_b, Range { minimum: 0.0, maximum: 1.0, stepped: false, writable: false });
        }
        let pk_a = kind_key(AssignmentKind::Parameter, 100, 10, 0);
        let pk_b = kind_key(AssignmentKind::Parameter, 200, 20, 0);
        let role_key = kind_key(AssignmentKind::RoleOffset, 0, 1, 0);
        let role_target = Assignment { kind: AssignmentKind::RoleOffset, param: 1, ..Assignment::default() };
        let reach = Reach { graph: &session.graph, shared: &session.shared, playing: false };

        // (a) Move knob to 0.7: +0.2 offset. A's base 0.9 + 0.2 clamps at 1.0, B's 0.3 + 0.2 = 0.5.
        session.controller.play(&reach, &|| {}, Action { control: String::new(), target: role_target, value: 0.7 })?;
        let va = session.controller.values.get(&pk_a).copied().unwrap();
        let vb = session.controller.values.get(&pk_b).copied().unwrap();
        assert!((va - 1.0).abs() < 1e-9, "A clamped at 1.0: {va}");
        assert!((vb - 0.5).abs() < 1e-9, "B at 0.5: {vb}");

        // (b) Consecutive small move to 0.71 — must NOT double-apply.
        session.controller.play(&reach, &|| {}, Action { control: String::new(), target: role_target, value: 0.71 })?;
        let va = session.controller.values.get(&pk_a).copied().unwrap();
        let vb = session.controller.values.get(&pk_b).copied().unwrap();
        assert!((va - 1.0).abs() < 1e-9, "A still clamped: {va}");
        assert!((vb - 0.51).abs() < 1e-9, "B at 0.51: {vb}");

        // (c) Return to center: both parts restored to their exact original base values.
        session.controller.play(&reach, &|| {}, Action { control: String::new(), target: role_target, value: 0.5 })?;
        let va = session.controller.values.get(&pk_a).copied().unwrap();
        let vb = session.controller.values.get(&pk_b).copied().unwrap();
        assert!((va - 0.9).abs() < 1e-9, "A restored to base 0.9: {va}");
        assert!((vb - 0.3).abs() < 1e-9, "B restored to base 0.3: {vb}");
        assert_eq!(session.controller.values.get(&role_key).copied(), Some(0.5));
        assert!(!session.controller.role_bases.is_empty(), "bases retained until apply_played runs");
        // (d) Muted parts are untouched (run before service_controllers() replaces fake test nodes).
        session.controller.values.insert(pk_a, 0.9);
        session.controller.values.insert(pk_b, 0.3);
        session.controller.role_bases.clear();
        session.controller.source.parts[0].mute = true;
        session.controller.play(&reach, &|| {}, Action { control: String::new(), target: role_target, value: 0.8 })?;
        assert!((session.controller.values[&pk_a] - 0.9).abs() < 1e-9, "muted A unchanged");
        assert!((session.controller.values[&pk_b] - 0.6).abs() < 1e-9, "unmuted B moved: {}", session.controller.values[&pk_b]);
        // (e) Returning to center and servicing clears role_bases in apply_played.
        session.controller.play(&reach, &|| {}, Action { control: String::new(), target: role_target, value: 0.5 })?;
        assert!(!session.controller.role_bases.is_empty(), "bases retained until apply_played");
        session.service_controllers();
        assert!(session.controller.role_bases.is_empty(), "bases cleared after apply_played at center");
        Ok(())
    }

    // --- Octave/transpose (#982) ---

    #[test]
    fn octave_up_down_shifts_by_twelve_and_clamps() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        assert_eq!(session.controller_state().octave_shift, 12);
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        assert_eq!(session.controller_state().octave_shift, 24);
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        assert_eq!(session.controller_state().octave_shift, 36, "third press: +36");
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        assert_eq!(session.controller_state().octave_shift, 36, "clamped at +36");
        session.controller_control("octaveDown", switch(1.0));
        session.controller_control("octaveDown", switch(0.0));
        assert_eq!(session.controller_state().octave_shift, 24, "one step back");
        // Go all the way down.
        for _ in 0..6 {
            session.controller_control("octaveDown", switch(1.0));
            session.controller_control("octaveDown", switch(0.0));
        }
        assert_eq!(session.controller_state().octave_shift, -36, "clamped at -36");
        session.controller_control("octaveDown", switch(1.0));
        session.controller_control("octaveDown", switch(0.0));
        assert_eq!(session.controller_state().octave_shift, -36, "stays at -36");
        Ok(())
    }

    #[test]
    fn both_octave_buttons_reset() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        assert_eq!(session.controller_state().octave_shift, 12);
        // Hold both: reset.
        session.controller_control("octaveDown", switch(1.0));
        session.controller_control("octaveUp", switch(1.0));
        assert_eq!(session.controller_state().octave_shift, 0, "both held resets octave");
        session.controller_control("octaveDown", switch(0.0));
        session.controller_control("octaveUp", switch(0.0));
        Ok(())
    }

    #[test]
    fn transpose_hold_plus_octave_adjusts_semitones_and_clamps() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        // Set octave to +12 first, transpose must not clobber it.
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        assert_eq!(session.controller_state().octave_shift, 12);
        // Hold transpose, press octaveUp for +1 semitone.
        session.controller_control("transpose", switch(1.0));
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        assert_eq!(session.controller_state().transpose_shift, 1);
        assert_eq!(session.controller_state().octave_shift, 12, "octave not clobbered");
        // Go to the limit.
        for _ in 0..12 {
            session.controller_control("octaveUp", switch(1.0));
            session.controller_control("octaveUp", switch(0.0));
        }
        assert_eq!(session.controller_state().transpose_shift, 12, "clamped at +12");
        // And negative.
        for _ in 0..25 {
            session.controller_control("octaveDown", switch(1.0));
            session.controller_control("octaveDown", switch(0.0));
        }
        assert_eq!(session.controller_state().transpose_shift, -12, "clamped at -12");
        session.controller_control("transpose", switch(0.0));
        Ok(())
    }

    #[test]
    fn transpose_tap_resets_when_nonzero() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        // Set a transpose shift.
        session.controller_control("transpose", switch(1.0));
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        session.controller_control("transpose", switch(0.0));
        assert_eq!(session.controller_state().transpose_shift, 1);
        // Tap transpose (press + release without octave): resets to 0.
        session.controller_control("transpose", switch(1.0));
        session.controller_control("transpose", switch(0.0));
        assert_eq!(session.controller_state().transpose_shift, 0, "tap reset");
        Ok(())
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::type_complexity)]
    fn lamps_updated_on_press_and_release() -> Result<(), String> {
        use std::sync::{Arc, Mutex};
        use crate::session::hosts::{Lamp, Lamps};
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        let log: Arc<Mutex<Vec<Vec<(String, bool)>>>> = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        session.set_lamp_host(Some(Box::new(move |lamps: &[Lamp]| {
            l.lock().unwrap().push(lamps.iter().map(|l| (l.control.clone(), l.on)).collect());
            Ok(Lamps { supported: true, sent: lamps.len() as u32, unknown: vec![] })
        })));
        session.controller_control("octaveUp", switch(1.0));
        let calls = log.lock().unwrap().len();
        assert!(calls >= 1, "lamp set on press");
        session.controller_control("octaveUp", switch(0.0));
        assert!(log.lock().unwrap().len() > calls, "lamp set again on release");
        // Check octaveUp is lit.
        let last = log.lock().unwrap().last().cloned().unwrap_or_default();
        let up = last.iter().find(|(c, _)| c == "octaveUp");
        assert_eq!(up, Some(&("octaveUp".to_owned(), true)), "octaveUp lamp on after +12");
        Ok(())
    }

    #[test]
    fn reset_octave_transpose_clears_both() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        session.controller_control("transpose", switch(1.0));
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        session.controller_control("transpose", switch(0.0));
        assert_ne!(session.controller_state().octave_shift, 0);
        assert_ne!(session.controller_state().transpose_shift, 0);
        session.reset_octave_transpose();
        let s = session.controller_state();
        assert_eq!(s.octave_shift, 0, "octave reset");
        assert_eq!(s.transpose_shift, 0, "transpose reset");
        Ok(())
    }

    #[test]
    fn controllers_get_returns_shift() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 128)?;
        let switch = |value| ControlInput { kind: InputKind::Switch, value };
        session.controller_control("octaveUp", switch(1.0));
        session.controller_control("octaveUp", switch(0.0));
        let s = session.controller_state();
        assert_eq!(s.octave_shift, 12);
        assert_eq!(s.transpose_shift, 0);
        Ok(())
    }

    #[test]
    fn latest_deduplicates_part_pan() {
        let target = Assignment { kind: AssignmentKind::PartPan, node: 0, param: 0, id: 1 };
        let actions = vec![
            Action { control: String::new(), target, value: 0.2 },
            Action { control: String::new(), target, value: 0.8 },
        ];
        let kept = ControllerMapping::latest(actions);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept.first().map(|a| a.value), Some(0.8));
    }
}
