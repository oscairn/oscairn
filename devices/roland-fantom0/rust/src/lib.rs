// SPDX-License-Identifier: AGPL-3.0-or-later
//! The FANTOM-0's message link between its Linux side and its sound chips (the BMCs) as Roland's stock
//! BMC firmware speaks it, on /dev/ttyGS0 (docs/fantom-0.md, "The message link"): the framing of its
//! frames, their parsing, and the frames Oscairn writes. Ported from devices/roland-fantom0/src/BmcLink.h,
//! whose C++ the engine still calls (DeviceReaders.cpp); tests/differential.rs feeds the same bytes to both.
//!
//! Nothing here touches a device: a parser is fed byte slices, and the encoders return arrays.

/// A long frame's length beyond this loses the place (BmcLink.h's `BmcLinkParser::maxLong`).
pub const MAX_LONG: u32 = 1 << 20;
/// The longest frame the search can place itself on (BmcLink.h's `BmcLinkParser::lookahead`).
pub const LOOKAHEAD: usize = 4096;

/// One frame's header, as it came (BmcLink.h's `BmcFrame`): a short frame is all of it, a long frame's
/// payload follows and is not kept.
#[derive(Clone, Copy, Default)]
pub struct Frame {
    pub raw: [u8; 16],
    pub is_long: bool,
    /// A long frame's payload length; a short frame's payload count.
    pub length: u32,
}

impl Frame {
    pub fn kind(&self) -> u8 {
        self.raw[0] >> 1
    }
    pub fn from(&self) -> u8 {
        self.raw[1]
    }
    pub fn to(&self) -> u8 {
        self.raw[2]
    }
}

/// The MIDI message in a frame of kind 3 (one MIDI word, laid out like a USB MIDI event: byte 0's low
/// four bits the code index, bytes 1 to 3 the message)): a channel message, its size; 0 for anything
/// else. The code index must agree with the status, as USB MIDI's does (BmcLink.h's `bmcMidi`).
pub fn midi(f: &Frame, out: &mut [u8; 3]) -> usize {
    if f.is_long || f.kind() != 3 || f.length != 4 {
        return 0;
    }
    let w = &f.raw[4..];
    if w[1] < 0x80 || w[1] >= 0xF0 || (w[1] >> 4) != (w[0] & 0x0F) {
        return 0;
    }
    // Program change and channel pressure: one data byte.
    let size = if (w[1] & 0xE0) == 0xC0 { 2 } else { 3 };
    for i in 1..size {
        if w[1 + i] > 0x7F {
            return 0;
        }
    }
    out[..size].copy_from_slice(&w[1..1 + size]);
    size
}

/// The note in a key's own frame: kind 6 from the keyboard (0x02), a panel word of 0x88 (on) or 0x87
/// (off), the note, 0, the velocity (a release velocity on an off). Its size, 3; 0 for any other frame
/// (BmcLink.h's `bmcKey`).
pub fn key(f: &Frame, out: &mut [u8; 3]) -> usize {
    if f.is_long || f.kind() != 6 || f.from() != 0x02 || f.length != 4 {
        return 0;
    }
    let w = &f.raw[4..];
    if (w[0] != 0x88 && w[0] != 0x87) || w[1] > 0x7F || w[3] > 0x7F {
        return 0;
    }
    out[0] = if w[0] == 0x88 { 0x90 } else { 0x80 };
    out[1] = w[1];
    out[2] = w[3];
    3
}

/// The parser's counts (BmcLink.h's `BmcLinkParser::Stats`): skipped bytes outside any frame, and places lost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub frames: u64,
    pub skipped: u64,
    pub lost: u64,
}

/// The link's byte stream cut into frames (BmcLink.h's `BmcLinkParser`): no delimiter and no checksum, so
/// a reader that starts mid-stream finds its place again. No allocation; memory bounded by `LOOKAHEAD`.
/// One parser per stream, used by one thread.
pub struct Parser {
    buffer: [u8; 16 + LOOKAHEAD + 16],
    have: usize,
    skip: u64,
    placed: bool,
    stats: Stats,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    pub fn new() -> Self {
        Parser { buffer: [0; 16 + LOOKAHEAD + 16], have: 0, skip: 0, placed: false, stats: Stats::default() }
    }

    /// Calls `frame` for each frame `data` completes, long ones too (BmcLink.h's `feed`).
    pub fn feed<F: FnMut(&Frame)>(&mut self, mut data: &[u8], mut frame: F) {
        while !data.is_empty() {
            if self.skip > 0 {
                let n = (self.skip as usize).min(data.len());
                self.skip -= n as u64;
                data = &data[n..];
                continue;
            }
            let n = data.len().min(self.buffer.len() - self.have);
            self.buffer[self.have..self.have + n].copy_from_slice(&data[..n]);
            self.have += n;
            data = &data[n..];
            self.drain(&mut frame);
        }
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The stream starts again (the device opened again): what was buffered is not joined to it.
    pub fn reset(&mut self) {
        self.have = 0;
        self.skip = 0;
        self.placed = false;
    }

    fn length(h: &[u8]) -> u32 {
        u32::from(h[12]) | u32::from(h[13]) << 8 | u32::from(h[14]) << 16 | u32::from(h[15]) << 24
    }

    fn plausible_short(h: &[u8]) -> bool {
        (h[0] >> 1) > 0 && h[11] <= 7
    }

    /// A short frame the search may place itself on (BmcLink.h's `known`).
    fn known(h: &[u8]) -> bool {
        if h[11] != 4 {
            return false;
        }
        if h[0] == 3 << 1 {
            return h[5] >= 0x80 && h[5] < 0xF0 && (h[5] >> 4) == (h[4] & 0x0F);
        }
        h[0] == 6 << 1 && (h[4] & 0x80) != 0
    }

    /// Whether a frame the search may place itself on starts at `at`: 1 yes, 0 no, -1 not yet known.
    fn candidate(&self, at: usize) -> i32 {
        let h = &self.buffer[at..];
        let have = self.have - at;
        let mut size = 12;
        if h[0] & 1 != 0 {
            if h[0] != (9 << 1 | 1) {
                return 0;
            }
            if have < 16 {
                return -1;
            }
            if Self::length(h) > LOOKAHEAD as u32 {
                return 0;
            }
            size = 16 + Self::length(h) as usize;
        } else {
            if h[0] != 3 << 1 && h[0] != 6 << 1 {
                return 0;
            }
            if have < 12 {
                return -1;
            }
            if !Self::known(h) {
                return 0;
            }
        }
        if have < size + 1 {
            return -1;
        }
        let next = &h[size..];
        if next[0] & 1 != 0 {
            return if have < size + 16 {
                -1
            } else if Self::length(next) <= MAX_LONG {
                1
            } else {
                0
            };
        }
        if have < size + 12 {
            -1
        } else if Self::plausible_short(next) {
            1
        } else {
            0
        }
    }

    fn drain<F: FnMut(&Frame)>(&mut self, frame: &mut F) {
        let mut at = 0;
        while at < self.have {
            let have = self.have - at;
            if !self.placed {
                match self.candidate(at) {
                    -1 => break,
                    0 => {
                        at += 1;
                        self.stats.skipped += 1;
                        continue;
                    }
                    _ => self.placed = true,
                }
            }
            let mut f = Frame::default();
            if self.buffer[at] & 1 == 0 {
                if have < 12 {
                    break;
                }
                if !Self::plausible_short(&self.buffer[at..]) {
                    self.placed = false;
                    self.stats.lost += 1;
                    self.stats.skipped += 1;
                    at += 1;
                    continue;
                }
                f.raw[..12].copy_from_slice(&self.buffer[at..at + 12]);
                f.length = u32::from(self.buffer[at + 11]);
                at += 12;
            } else {
                if have < 16 {
                    break;
                }
                let length = Self::length(&self.buffer[at..]);
                if length > MAX_LONG {
                    self.placed = false;
                    self.stats.lost += 1;
                    self.stats.skipped += 1;
                    at += 1;
                    continue;
                }
                f.raw.copy_from_slice(&self.buffer[at..at + 16]);
                f.is_long = true;
                f.length = length;
                at += 16;
                let n = (f.length as usize).min(self.have - at);
                at += n;
                self.skip = u64::from(f.length) - n as u64; // the rest is skipped as it arrives, never buffered
            }
            self.stats.frames += 1;
            frame(&f);
        }
        self.buffer.copy_within(at..self.have, 0);
        self.have -= at;
    }
}

/// What Oscairn writes to the link at its start: Local Switch off, so Roland's own sound engine does not
/// sound the keys under Oscairn (BmcLink.h's `bmcLocalOff`, traced from Roland's stock app on 2026-11-12).
pub const LOCAL_OFF: [u8; 24] =
    [0x0e, 0x00, 0xef, 0x01, 0x00, 0x00, 0x00, 0xcf, 0x00, 0x00, 0x00, 0x05, 0x10, 0x00, 0xef, 0x00, 0x01, 0x00, 0x00, 0x00, 0x0c, 0x0c, 0xff, 0x07];

/// What a cold start (Roland's app not run since power-on) sends first, before Local Switch off: the
/// panel's start word (BmcLink.h's `bmcPanelStart`, as traced on 2026-11-25).
pub const PANEL_START: [u8; 12] = [0x0c, 0x00, 0x75, 0x00, 0x80, 0x30, 0x00, 0x00, 0x01, 0x00, 0x00, 0x04];

/// What a cold start also sends, after Local Switch off (BmcLink.h's `bmcLinuxUp`): selector 2, "the Linux
/// side is up", carrying the 32-bit word at offset 16 of Roland's KY019.ADJ, low byte first.
pub fn linux_up(value: u32) -> [u8; 12] {
    [0x12, 0x00, 0xe1, 0x02, value as u8, (value >> 8) as u8, (value >> 16) as u8, (value >> 24) as u8, 0x6c, 0x00, 0xc1, 0x04]
}

/// What a cold start also sends, after Local Switch off (BmcLink.h's `bmcSelector3`): selector 3, which
/// carries nothing.
pub const SELECTOR3: [u8; 12] = [0x12, 0x00, 0xe1, 0x03, 0xff, 0xff, 0x00, 0x00, 0xe8, 0x3c, 0xe9, 0x00];

/// One panel lamp lit or off (docs/fantom-0.md, "Lamps"), as Roland's app sends it (BmcLink.h's `bmcLamp`):
/// a panel word of kind 5 in a short frame of kind 6 from 0x00 to 0x75. Lit is level 150, the app's for a
/// button.
pub fn lamp(lamp: u16, level: u8) -> [u8; 12] {
    [
        0x0c,
        0x00,
        0x75,
        0x00,
        0x85,
        (lamp & 0x7F) as u8,
        (((lamp >> 7) & 7) | if level != 0 { 1 << 3 } else { 0 } | (u16::from(level) >> 7) << 6) as u8,
        level & 0x7F,
        0,
        0,
        0,
        4,
    ]
}

/// The on/off form of `lamp` (BmcLink.h's `bmcLamp( lamp, bool )`): lit is the app's level 150, off is 0.
pub fn lamp_on(number: u16, on: bool) -> [u8; 12] {
    lamp(number, if on { 150 } else { 0 })
}

/// A lamp's last level that was sent, or `UNKNOWN` for a lamp never set here or whose last write `send`
/// failed (BmcLink.h's `BmcLamps::unknown_`).
pub const UNKNOWN: u16 = 0xFFFF;

/// The panel's lamps as last set, one whole frame per level change through `send` (BmcLink.h's
/// `BmcLamps`): a lamp set to the level it already has sends nothing; a lamp of 1024 or more is ignored;
/// the same lamp and level twice in one call sends once, the same lamp at two levels sends both; a frame
/// `send` did not write leaves its lamp unknown, so the next call sends it again. At most `per_second`
/// frames a second (a bucket as deep): a call that would need more is refused whole (-1, nothing sent).
/// One thread (the engine's control thread).
///
/// The C++ reads the steady clock itself; this takes the time as a parameter, in seconds, so its tests
/// are deterministic. The bucket starts full, as the C++ constructor's `tokens_( perSecond )`.
pub struct Lamps<F> {
    send: F,
    per_second: f64,
    tokens: f64,
    last: f64,
    level: [u16; 1024],
}

impl<F: FnMut(&[u8; 12]) -> bool> Lamps<F> {
    pub fn new(send: F, per_second: f64) -> Self {
        Lamps { send, per_second, tokens: per_second, last: 0.0, level: [UNKNOWN; 1024] }
    }

    /// The frames written; -1: refused, nothing sent. `now` is the time in seconds.
    pub fn set(&mut self, lamps: &[(u16, u8)], now: f64) -> i32 {
        let mut changed: Vec<(u16, u8)> = Vec::new();
        for &(lamp, level) in lamps {
            if (lamp as usize) < self.level.len() && self.level[lamp as usize] != u16::from(level) && !changed.contains(&(lamp, level)) {
                changed.push((lamp, level));
            }
        }
        self.tokens = (self.tokens + (now - self.last) * self.per_second).min(self.per_second);
        self.last = now;
        if changed.len() as f64 > self.tokens {
            return -1;
        }
        self.tokens -= changed.len() as f64;
        let mut sent = 0;
        for (number, level) in changed {
            let ok = (self.send)(&lamp(number, level));
            self.level[number as usize] = if ok { u16::from(level) } else { UNKNOWN };
            sent += i32::from(ok);
        }
        sent
    }
}

/// The link's MIDI sources, by sender address, in the order their inputs are listed (BmcLink.h's
/// `bmcSources`): the keys (0x02), then the addresses Roland's app takes MIDI from its MIDI ports on.
pub const SOURCES: [u8; 6] = [0x02, 0x81, 0xA1, 0xB2, 0xC8, 0xD8];

/// An input's name (BmcLink.h's `bmcInputName`): "FANTOM keys", "FANTOM MIDI 0x81", ...
pub fn input_name(input: usize) -> String {
    if input == 0 {
        return "FANTOM keys".into();
    }
    format!("FANTOM MIDI 0x{:02X}", SOURCES[input])
}

// The panel's own messages (panel_reader.h's `PanelMap`, `PanelEvent`, `decode` and
// `TurnAcceleration`), ported from devices/roland-fantom0/src/panel_reader.cpp. The C++ stays in the
// engine (DeviceReaders.cpp calls it); tests/panel.rs feeds the same map and messages to both
// (tests/panel_oracle.cpp). Nothing here touches a device: a message is four bytes.

use std::collections::HashMap;
use std::time::Duration;

/// The panel's message kinds (panel_reader.h's `PanelMap::Kind`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Unknown,
    Encoder,
    Analog,
    SwitchOn,
    SwitchOff,
}

/// One part of a field (panel_reader.h's `PanelMap::Part`): `bits` of a byte from bit `shift` up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub byte: u8,
    pub shift: u8,
    pub bits: u8,
}

/// A number from a message (panel_reader.h's `PanelMap::Field`): `bytes` (indices 0 to 3) joined most
/// significant first, `bits` of each from the low end, then shifted right by `shift` and masked; or, for
/// a number whose bits are not the low bits of each byte, `parts` joined most significant first.
/// `sign` reads the result as two's complement in the mask's width (or the parts' total width).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub bytes: Vec<u8>,
    pub bits: u32,
    pub shift: u32,
    pub mask: u32,
    pub sign: bool,
    pub parts: Vec<Part>,
}

impl Default for Field {
    fn default() -> Self {
        Field { bytes: Vec::new(), bits: 8, shift: 0, mask: 0xFFFF_FFFF, sign: false, parts: Vec::new() }
    }
}

impl Field {
    /// The number `message` holds (panel_reader.cpp's `PanelMap::Field::read`).
    pub fn read(&self, message: &[u8; 4]) -> i64 {
        let mut v: u64 = 0;
        if !self.parts.is_empty() {
            let mut width: u32 = 0;
            for p in &self.parts {
                v = (v << p.bits) | u64::from((message[p.byte as usize] >> p.shift) & ((1u32 << p.bits) - 1) as u8);
                width += u32::from(p.bits);
            }
            return if self.sign && ((v >> (width - 1)) & 1) != 0 { v as i64 - (1i64 << width) } else { v as i64 };
        }
        for &b in &self.bytes {
            v = (v << self.bits) | u64::from(message[b as usize] & ((1u32 << self.bits) - 1) as u8);
        }
        v = (v >> self.shift) & u64::from(self.mask);
        if self.sign && self.mask != 0xFFFF_FFFF && (v & ((u64::from(self.mask) + 1) >> 1)) != 0 {
            return v as i64 - (u64::from(self.mask) + 1) as i64;
        }
        if self.sign && self.mask == 0xFFFF_FFFF {
            return i64::from(v as u32 as i32);
        }
        v as i64
    }
}

/// What a control does in a list (panel_reader.h's `Navigation`, from physical_controls.h).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Move,
    Confirm,
    Cancel,
    Step,
}

/// A navigation (physical_controls.h's `Navigation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Navigation {
    pub action: Action,
    pub pane: i32,
    pub steps: i32,
}

/// What a control plays (physical_controls.h's `ControlInput`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputKind {
    Absolute,
    Relative,
    Switch,
}

/// A control's input (physical_controls.h's `ControlInput`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlInput {
    pub kind: InputKind,
    pub value: f64,
}

/// A control the map names (panel_reader.h's `PanelMap::Control`), with only what `decode` reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub kind: Kind,
    pub id: u32,
    pub control: String,
    pub max: i64,
    pub step: f64,
    pub invert: bool,
    pub navigate: Option<Navigation>,
    /// False for a lamp-only entry (no id yet): `decode` never matches it.
    pub mapped: bool,
}

/// The panel map (panel_reader.h's `PanelMap`), with only what `decode` reads: the layout's fields and
/// kind codes, and the controls. `parse` (the JSON reader) stays C++.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelMap {
    pub kind: Field,
    pub kinds: [i64; 4],
    pub analog_id: Field,
    pub id: Field,
    pub value: Field,
    pub delta: Field,
    pub analog_max: i64,
    pub encoder_step: f64,
    pub controls: Vec<Control>,
}

/// One message decoded (panel_reader.h's `PanelEvent`).
#[derive(Clone, Debug, PartialEq)]
pub struct PanelEvent {
    pub raw: [u8; 4],
    pub kind: Kind,
    pub id: u32,
    /// The value field, or for an encoder the delta field.
    pub value: i64,
    /// Empty: no entry has that kind and ID, or the kind is none of the four.
    pub control: String,
    pub input: ControlInput,
    /// Set by PanelReader, with the map's analogDeadband; never by `decode`.
    pub chatter: bool,
    /// The control's `navigate` for this message; none for a release, or a control with none.
    pub navigation: Option<Navigation>,
}

/// One panel message decoded (panel_reader.cpp's `decode`): the kind, ID and value or step the layout's
/// fields read, and with a control what it plays.
pub fn decode(map: &PanelMap, message: &[u8; 4]) -> PanelEvent {
    let mut e = PanelEvent {
        raw: *message,
        kind: Kind::Unknown,
        id: 0,
        value: 0,
        control: String::new(),
        input: ControlInput { kind: InputKind::Absolute, value: 0.0 },
        chatter: false,
        navigation: None,
    };
    let k = map.kind.read(message);
    for i in 0..map.kinds.len() {
        if map.kinds[i] == k {
            e.kind = match i {
                0 => Kind::Encoder,
                1 => Kind::Analog,
                2 => Kind::SwitchOn,
                _ => Kind::SwitchOff,
            };
        }
    }
    if e.kind == Kind::Unknown {
        return e;
    }
    let own = e.kind == Kind::Analog && !(map.analog_id.bytes.is_empty() && map.analog_id.parts.is_empty());
    e.id = (if own { map.analog_id.read(message) } else { map.id.read(message) }) as u32;
    e.value = if e.kind == Kind::Encoder { map.delta.read(message) } else { map.value.read(message) };
    let entry = if e.kind == Kind::SwitchOff { Kind::SwitchOn } else { e.kind }; // one entry for a switch's two kinds
    let Some(c) = map.controls.iter().find(|c| c.mapped && c.kind == entry && c.id == e.id) else { return e };
    e.control.clone_from(&c.control);
    match e.kind {
        Kind::Encoder => e.input = ControlInput { kind: InputKind::Relative, value: e.value as f64 * if c.step != 0.0 { c.step } else { map.encoder_step } },
        Kind::Analog => {
            let p = (e.value as f64 / (if c.max != 0 { c.max } else { map.analog_max }) as f64).clamp(0.0, 1.0);
            e.input = ControlInput { kind: InputKind::Absolute, value: if c.invert { 1.0 - p } else { p } };
        }
        Kind::SwitchOn => e.input = ControlInput { kind: InputKind::Switch, value: if c.invert { 0.0 } else { 1.0 } },
        Kind::SwitchOff => e.input = ControlInput { kind: InputKind::Switch, value: if c.invert { 1.0 } else { 0.0 } },
        Kind::Unknown => {}
    }
    if let Some(nav) = c.navigate {
        let mut nav = nav;
        if e.kind == Kind::Encoder {
            nav.steps = (((e.value > 0) as i32) - ((e.value < 0) as i32)) * if c.step < 0.0 { -1 } else { 1 };
        }
        if e.kind == Kind::SwitchOff || (e.kind == Kind::Encoder && nav.steps == 0) {
            return e;
        }
        e.navigation = Some(nav);
    }
    e
}

/// A message that follows the last of the same encoder and direction within this steps
/// `TURN_FAST_STEPS` instead of one (panel_reader.h's `kTurnFastGap`; the panel's own acceleration
/// lingers about a second, this does not).
pub const TURN_FAST_GAP: Duration = Duration::from_millis(50);
/// The steps of a message inside `TURN_FAST_GAP` (panel_reader.h's `kTurnFastSteps`).
pub const TURN_FAST_STEPS: i32 = 4;

#[derive(Clone, Copy, Debug)]
struct Last {
    at: Duration,
    direction: i32,
}

/// Our own acceleration for an encoder that moves a list (panel_reader.h's `TurnAcceleration`): one step
/// per message in its direction, and a message that follows the last of the same encoder and direction
/// within `TURN_FAST_GAP` steps `TURN_FAST_STEPS` instead of one. A slower one, a first one or a turn
/// the other way steps by one at once. One thread (the engine's control thread).
///
/// The C++ reads the steady clock itself; this takes the time as a parameter, so its tests are
/// deterministic.
#[derive(Debug, Default)]
pub struct TurnAcceleration {
    last: HashMap<u32, Last>,
}

impl TurnAcceleration {
    pub fn new() -> Self {
        Self::default()
    }

    /// The steps of this message; `now` is the time since the clock's epoch.
    pub fn steps(&mut self, id: u32, direction: i32, now: Duration) -> i32 {
        let l = self.last.entry(id).or_insert(Last { at: Duration::ZERO, direction: 0 });
        // A time before the last (a clock that went back) is inside the window, as the C++'s negative
        // duration is.
        let fast = l.direction == direction && now.checked_sub(l.at).is_none_or(|d| d < TURN_FAST_GAP);
        *l = Last { at: now, direction };
        direction.wrapping_mul(if fast { TURN_FAST_STEPS } else { 1 })
    }
}

mod link_router;
pub use link_router::LinkRouter;
