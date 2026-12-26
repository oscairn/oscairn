// SPDX-License-Identifier: AGPL-3.0-or-later
//! The FANTOM-0's message link between its Linux side and its sound chips (the BMCs) as Roland's stock
//! BMC firmware speaks it, on /dev/ttyGS0 (docs/fantom-0.md, "The message link"): the framing of its
//! frames, their parsing, and the frames Oscairn writes. Ported from devices/roland-fantom0/src/BmcLink.h,
//! since deleted; tests/differential.rs holds it to the C++'s recorded answers.
//!
//! Nothing here touches a device: a parser is fed byte slices, and the encoders return arrays.

/// A long frame's length beyond this loses the place (BmcLink.h's `BmcLinkParser::maxLong`).
pub const MAX_LONG: u32 = 1 << 20;
/// The longest frame the search can place itself on (BmcLink.h's `BmcLinkParser::lookahead`).
pub const LOOKAHEAD: usize = 4096;

/// A reader's thread. 512 KiB of stack in place of Rust's 2 MiB: the engine's memory is locked, each stack whole (RFC 0025).
fn reader_thread(run: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new().stack_size(512 << 10).spawn(run).expect("a reader's thread starts") // as thread::spawn
}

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
/// The waits before a cold start sends `PANEL_START` again, each
/// from the send before it: 1, 3 and 6 s after the open. After a power-on the panel may still be
/// starting at the open and miss the first.
pub const PANEL_START_WAITS: [std::time::Duration; 3] =
    [std::time::Duration::from_secs(1), std::time::Duration::from_secs(2), std::time::Duration::from_secs(3)];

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
/// `send` did not write leaves its lamp unknown, and each later call, an empty one too, sends the unknown
/// lamps again at the level last wanted. At most `per_second` frames a second (a bucket as deep): a call
/// that would need more is refused whole (-1, nothing sent); lamps sent again leave half the bucket to calls.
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
    /// Each lamp's level as last asked for, `UNKNOWN` for one never asked for.
    wanted: [u16; 1024],
}

impl<F: FnMut(&[u8; 12]) -> bool> Lamps<F> {
    pub fn new(send: F, per_second: f64) -> Self {
        Lamps { send, per_second, tokens: per_second, last: 0.0, level: [UNKNOWN; 1024], wanted: [UNKNOWN; 1024] }
    }

    /// The panel may have lost its lamps (its link was opened again): the next calls send every one wanted.
    pub fn forget(&mut self) {
        self.level = [UNKNOWN; 1024];
    }

    /// The frames written for `lamps`, those sent again not counted; -1: refused, nothing sent. `now` is the time in seconds.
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
        for &(number, level) in &changed {
            self.wanted[number as usize] = u16::from(level);
            let ok = (self.send)(&lamp(number, level));
            self.level[number as usize] = if ok { u16::from(level) } else { UNKNOWN };
            sent += i32::from(ok);
        }
        for number in 0..self.level.len() as u16 {
            let wanted = self.wanted[number as usize];
            if self.level[number as usize] == wanted || changed.iter().any(|&(n, _)| n == number) {
                continue;
            }
            // A link still closed or full costs nothing and ends this call's tries.
            if self.tokens < self.per_second / 2.0 || self.tokens < 1.0 || !(self.send)(&lamp(number, wanted as u8)) {
                break;
            }
            self.tokens -= 1.0;
            self.level[number as usize] = wanted;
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
// `TurnAcceleration`), ported from devices/roland-fantom0/src/panel_reader.cpp, since deleted;
// tests/panel.rs and tests/map.rs hold them to the C++'s recorded answers. Nothing here touches a
// device: a message is four bytes.

use std::collections::{BTreeMap, HashMap, HashSet};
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

/// The kind's name in the unknown log line (panel_reader.cpp's `kindName`).
pub fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Encoder => "encoder",
        Kind::Analog => "analog",
        Kind::SwitchOn => "switchOn",
        Kind::SwitchOff => "switchOff",
        Kind::Unknown => "unknown",
    }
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
    /// Opens the app switcher.
    Apps,
    Number,
    Bank,
    /// Goes to the Library, or from it back to the Performance.
    Library,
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

/// A control the map names (panel_reader.h's `PanelMap::Control`), with what `decode` reads and what
/// `parse` fills.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub kind: Kind,
    pub id: u32,
    pub control: String,
    pub max: i64,
    pub step: f64,
    pub invert: bool,
    /// Where a sprung analog control (a pedal, the lever) rests, 0 to 1 as it plays (after `invert`); `None`
    /// for one that stays where it is left.
    pub rest: Option<f64>,
    pub navigate: Option<Navigation>,
    /// A switch's lamp (panel_reader.h's `lamp`); `None` for a control with none.
    pub lamp: Option<u16>,
    /// A switch's lamps by color (panel_reader.h's `lamps`), in the C++'s sorted order.
    pub lamps: BTreeMap<String, u16>,
    /// False for a lamp-only entry (no id yet): `decode` never matches it.
    pub mapped: bool,
}

/// The panel map (panel_reader.h's `PanelMap`), with what `decode` reads and what `parse` fills.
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
    /// Steps an analog control turning back by this much or less is chatter (panel_reader.h's
    /// `analogDeadband`).
    pub analog_deadband: i64,
    pub controls: Vec<Control>,
    /// The fields not yet read off a real unit (panel_reader.h's `estimated`).
    pub estimated: Vec<String>,
}

/// The panel map's JSON reader (panel_reader.cpp's `PanelMap::parse` and every helper it calls:
/// `require`, `fields`, `member`, `text`, `number`, `whole`, `each` and `field`), over the reading in
/// core/control/src/JsonInput.h (`jsonPreflight`) and sheredom's json.h, whose grammar with its default
/// flags this mirrors.
/// A map larger than this is refused (panel_reader.cpp's `parse`).
const MAX_MAP: usize = 256 * 1024;
/// The nesting `jsonPreflight` allows (panel_reader.cpp's `parse` passes 16).
const MAX_DEPTH: usize = 16;

/// One JSON value (json.h's `json_value_s`), every object member kept in the order it came, so
/// `member` returns the first of a repeated key as the C++'s does.
enum Json<'a> {
    Null,
    True,
    False,
    Number(&'a str),
    String(Vec<u8>),
    Array(Vec<Json<'a>>),
    Object(Vec<(Vec<u8>, Json<'a>)>),
}

impl<'a> Json<'a> {
    /// The value of the first member named `key` (JsonInput.h's `member`).
    fn member(&self, key: &str) -> Option<&Json<'a>> {
        match self {
            Json::Object(members) => members.iter().find(|(name, _)| name == key.as_bytes()).map(|(_, value)| value),
            _ => None,
        }
    }

    fn members(&self) -> Option<&[(Vec<u8>, Json<'a>)]> {
        match self {
            Json::Object(members) => Some(members),
            _ => None,
        }
    }

    fn items(&self) -> Option<&[Json<'a>]> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// The JSON reader (json.h's `json_parse` with its default flags): a value, an object or a list, a
/// string with its escapes, or a number as it came. `None` is any refusal, which `parse` reports as
/// "not valid JSON" as the C++ does.
struct Reader<'a> {
    text: &'a str,
    s: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        Reader { text, s: text.as_bytes(), i: 0 }
    }

    /// The whole input as one value, with only whitespace around it (json.h's `json_parse_ex`).
    fn document(mut self) -> Option<Json<'a>> {
        self.skip();
        let value = self.value()?;
        self.skip();
        if self.i != self.s.len() {
            return None;
        }
        Some(value)
    }

    fn skip(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\r' | b'\t' | b'\n') {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Option<Json<'a>> {
        match *self.s.get(self.i)? {
            b'"' => self.string().map(Json::String),
            b'{' => self.object(),
            b'[' => self.array(),
            b'-' | b'0'..=b'9' => self.number().map(Json::Number),
            b't' if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Some(Json::True)
            }
            b'f' if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Some(Json::False)
            }
            b'n' if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Some(Json::Null)
            }
            _ => None,
        }
    }

    /// A string with its escapes decoded (json.h's `json_get_string_size` and `json_parse_string`).
    fn string(&mut self) -> Option<Vec<u8>> {
        self.i += 1; // the opening quote
        let mut out = Vec::new();
        let mut high_surrogate = 0u32;
        loop {
            let c = *self.s.get(self.i)?;
            if c == b'"' {
                self.i += 1;
                return Some(out);
            }
            if c == b'\\' {
                self.i += 1;
                match *self.s.get(self.i)? {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'u' => {
                        self.i += 1;
                        // json.h's `offset + 5 < size`, with `offset` at the 'u'.
                        if self.i + 4 >= self.s.len() {
                            return None;
                        }
                        let cp = hex4(&self.s[self.i..self.i + 4])?;
                        self.i += 4;
                        if high_surrogate != 0 {
                            if !(0xDC00..=0xDFFF).contains(&cp) {
                                return None;
                            }
                            let combined = 0x10000 + ((high_surrogate - 0xD800) << 10) + (cp - 0xDC00);
                            high_surrogate = 0;
                            push_utf8(&mut out, combined);
                        } else if cp <= 0x7F {
                            out.push(cp as u8);
                        } else if cp <= 0x7FF {
                            push_utf8(&mut out, cp);
                        } else if (0xD800..=0xDBFF).contains(&cp) {
                            // The low half must follow: json.h's `offset + 11 > size` and the two bytes.
                            if self.i + 6 > self.s.len() || self.s[self.i] != b'\\' || self.s[self.i + 1] != b'u' {
                                return None;
                            }
                            high_surrogate = cp;
                        } else if (0xDC00..=0xDFFF).contains(&cp) {
                            return None; // a low half with no high one before it
                        } else {
                            push_utf8(&mut out, cp);
                        }
                        continue;
                    }
                    _ => return None,
                }
                self.i += 1;
                continue;
            }
            if matches!(c, 0 | b'\t' | b'\n' | b'\r') {
                return None;
            }
            out.push(c);
            self.i += 1;
        }
    }

    /// A number as it came (json.h's `json_get_number_size` with its default flags).
    fn number(&mut self) -> Option<&'a str> {
        let start = self.i;
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(c) if !c.is_ascii_digit()) {
                return None;
            }
        }
        if self.s.get(self.i) == Some(&b'0') {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit()) {
                return None; // a leading '0' must not be followed by a digit
            }
        }
        while matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit()) {
            self.i += 1;
        }
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            if !matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit()) {
                return None; // no leading or trailing decimal point
            }
            while matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e') | Some(b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'-') | Some(b'+')) {
                self.i += 1;
            }
            if !matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit()) {
                return None;
            }
            // json.h's do-while, which steps past the end for a number that ends with 'e'.
            self.i = (self.i + 1).min(self.s.len());
            while matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if let Some(&c) = self.s.get(self.i) {
            if !matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'}' | b',' | b']') {
                return None;
            }
        }
        Some(&self.text[start..self.i])
    }

    fn object(&mut self) -> Option<Json<'a>> {
        self.i += 1; // '{'
        let mut members = Vec::new();
        let mut allow_comma = false;
        loop {
            self.skip();
            if self.i >= self.s.len() {
                return None;
            }
            if self.s[self.i] == b'}' {
                self.i += 1;
                return Some(Json::Object(members));
            }
            if allow_comma {
                if self.s[self.i] != b',' {
                    return None;
                }
                self.i += 1;
                self.skip();
                if self.i >= self.s.len() {
                    return None;
                }
            }
            if self.s[self.i] != b'"' {
                return None;
            }
            let name = self.string()?;
            self.skip();
            if self.s.get(self.i) != Some(&b':') {
                return None;
            }
            self.i += 1;
            self.skip();
            let value = self.value()?;
            members.push((name, value));
            allow_comma = true;
            if self.i >= self.s.len() {
                return None;
            }
        }
    }

    fn array(&mut self) -> Option<Json<'a>> {
        self.i += 1; // '['
        let mut items = Vec::new();
        let mut allow_comma = false;
        loop {
            self.skip();
            if self.i >= self.s.len() {
                return None;
            }
            if self.s[self.i] == b']' {
                self.i += 1;
                return Some(Json::Array(items));
            }
            if allow_comma {
                if self.s[self.i] != b',' {
                    return None;
                }
                self.i += 1;
                self.skip();
                if self.i >= self.s.len() {
                    return None;
                }
            }
            items.push(self.value()?);
            allow_comma = true;
            if self.i >= self.s.len() {
                return None;
            }
        }
    }
}

fn hex4(digits: &[u8]) -> Option<u32> {
    let mut code = 0u32;
    for &d in digits {
        code = (code << 4) | match d {
            b'0'..=b'9' => u32::from(d - b'0'),
            b'a'..=b'f' => u32::from(d - b'a') + 10,
            b'A'..=b'F' => u32::from(d - b'A') + 10,
            _ => return None,
        };
    }
    Some(code)
}

fn push_utf8(out: &mut Vec<u8>, code: u32) {
    if code <= 0x7F {
        out.push(code as u8);
    } else if code <= 0x7FF {
        out.push(0xC0 | (code >> 6) as u8);
        out.push(0x80 | (code & 63) as u8);
    } else if code <= 0xFFFF {
        out.push(0xE0 | (code >> 12) as u8);
        out.push(0x80 | ((code >> 6) & 63) as u8);
        out.push(0x80 | (code & 63) as u8);
    } else {
        out.push(0xF0 | (code >> 18) as u8);
        out.push(0x80 | ((code >> 12) & 63) as u8);
        out.push(0x80 | ((code >> 6) & 63) as u8);
        out.push(0x80 | (code & 63) as u8);
    }
}

/// JsonInput.h's `jsonPreflight`: the encoding and the nesting, before the recursive parser.
fn preflight(s: &[u8]) -> Result<(), &'static str> {
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < s.len() {
        let ch = s[i];
        if ch >= 128 {
            let (n, mut code, minimum) = if (0xC2..=0xDF).contains(&ch) {
                (1, u32::from(ch & 31), 0x80)
            } else if (0xE0..=0xEF).contains(&ch) {
                (2, u32::from(ch & 15), 0x800)
            } else if (0xF0..=0xF4).contains(&ch) {
                (3, u32::from(ch & 7), 0x10000)
            } else {
                return Err("Invalid UTF-8");
            };
            let mut n = n;
            while n > 0 {
                i += 1;
                if i >= s.len() || (s[i] & 0xC0) != 0x80 {
                    return Err("Invalid UTF-8");
                }
                code = (code << 6) | u32::from(s[i] & 63);
                n -= 1;
            }
            if code < minimum || code > 0x10FFFF || (0xD800..=0xDFFF).contains(&code) {
                return Err("Invalid UTF-8");
            }
            escaped = false;
            i += 1;
            continue;
        }
        if quoted {
            if ch < 32 {
                return Err("Unescaped control character");
            }
            if escaped {
                escaped = false;
            } else if ch == b'\\' {
                escaped = true;
            } else if ch == b'"' {
                quoted = false;
            }
        } else if ch == b'"' {
            quoted = true;
        } else if ch == b'[' || ch == b'{' {
            depth += 1;
            if depth > MAX_DEPTH {
                return Err("JSON nesting limit exceeded");
            }
        } else if (ch == b']' || ch == b'}') && depth > 0 {
            depth -= 1;
        }
        i += 1;
    }
    Ok(())
}

/// `std::strtod` on a number the reader accepted: the longest valid prefix, or 0 when there is none.
fn strtod(text: &str) -> f64 {
    for end in (0..=text.len()).rev() {
        if let Ok(v) = text[..end].parse::<f64>() {
            return v;
        }
    }
    0.0
}

fn require(ok: bool, why: String) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(format!("panel map: {why}"))
    }
}

/// panel_reader.cpp's `fields`.
fn fields(v: Option<&Json>, allowed: &[&str], what: &str) -> Result<(), String> {
    let Some(members) = v.and_then(Json::members) else {
        return Err(format!("panel map: {what} must be an object"));
    };
    for (name, _) in members {
        let name = String::from_utf8_lossy(name);
        require(allowed.contains(&name.as_ref()), format!("unknown field {name} in {what}"))?;
    }
    Ok(())
}

/// panel_reader.cpp's `text`.
fn text(v: Option<&Json>, what: &str) -> Result<String, String> {
    let Some(Json::String(s)) = v else {
        return Err(format!("panel map: {what} must be a string"));
    };
    require(!s.is_empty() && s.len() <= 256, format!("{what} must be a short string"))?;
    Ok(String::from_utf8_lossy(s).into_owned())
}

/// panel_reader.cpp's `number`.
fn number(v: Option<&Json>, what: &str, low: f64, high: f64) -> Result<f64, String> {
    let Some(Json::Number(n)) = v else {
        return Err(format!("panel map: {what} must be a number"));
    };
    let d = strtod(n);
    require(d.is_finite() && d >= low && d <= high, format!("{what} must be from {low:.6} to {high:.6}"))?;
    Ok(d)
}

/// panel_reader.cpp's `whole`.
fn whole(v: Option<&Json>, what: &str, low: f64, high: f64) -> Result<i64, String> {
    let d = number(v, what, low, high)?;
    require(d == d.floor(), format!("{what} must be a whole number"))?;
    Ok(d as i64)
}

/// panel_reader.cpp's `each`.
fn each(v: Option<&Json>, what: &str, most: usize, mut f: impl FnMut(&Json) -> Result<(), String>) -> Result<(), String> {
    let Some(items) = v.and_then(Json::items) else {
        return Err(format!("panel map: {what} must be a list"));
    };
    require(items.len() <= most, format!("{what} is too long"))?;
    for item in items {
        f(item)?;
    }
    Ok(())
}

/// panel_reader.cpp's `field`.
fn field(v: Option<&Json>, what: &str) -> Result<Field, String> {
    fields(v, &["bytes", "bits", "shift", "mask", "signed", "parts"], what)?;
    let v = v.expect("fields required an object");
    let mut f = Field::default();
    if let Some(parts) = v.member("parts") {
        require(
            v.member("bytes").is_none() && v.member("bits").is_none() && v.member("shift").is_none() && v.member("mask").is_none(),
            format!("{what} has parts, or bytes with bits, shift and mask"),
        )?;
        each(Some(parts), &format!("{what}.parts"), 4, |p| {
            fields(Some(p), &["byte", "shift", "bits"], &format!("{what}'s part"))?;
            let mut part = Part { byte: whole(p.member("byte"), &format!("{what}'s part's byte"), 0.0, 3.0)? as u8, ..Part::default() };
            if let Some(s) = p.member("shift") {
                part.shift = whole(Some(s), &format!("{what}'s part's shift"), 0.0, 7.0)? as u8;
            }
            part.bits = whole(p.member("bits"), &format!("{what}'s part's bits"), 1.0, 8.0)? as u8;
            require(part.shift + part.bits <= 8, format!("{what}'s part ends within its byte"))?;
            f.parts.push(part);
            Ok(())
        })?;
        require(!f.parts.is_empty(), format!("{what} has at least one part"))?;
        if let Some(s) = v.member("signed") {
            require(matches!(s, Json::True | Json::False), format!("{what}.signed must be true or false"))?;
            f.sign = matches!(s, Json::True);
        }
        return Ok(f);
    }
    each(v.member("bytes"), &format!("{what}.bytes"), 4, |b| {
        f.bytes.push(whole(Some(b), &format!("{what}.bytes"), 0.0, 3.0)? as u8);
        Ok(())
    })?;
    require(!f.bytes.is_empty(), format!("{what} names at least one byte"))?;
    if let Some(b) = v.member("bits") {
        f.bits = whole(Some(b), &format!("{what}.bits"), 1.0, 8.0)? as u32;
    }
    if let Some(s) = v.member("shift") {
        f.shift = whole(Some(s), &format!("{what}.shift"), 0.0, 31.0)? as u32;
    }
    if let Some(m) = v.member("mask") {
        f.mask = whole(Some(m), &format!("{what}.mask"), 1.0, 4294967295.0)? as u32;
    }
    if let Some(s) = v.member("signed") {
        require(matches!(s, Json::True | Json::False), format!("{what}.signed must be true or false"))?;
        f.sign = matches!(s, Json::True);
    }
    require(!f.sign || (u64::from(f.mask) & (u64::from(f.mask) + 1)) == 0, format!("{what}: a signed field's mask is a run of low bits"))?;
    Ok(f)
}

/// The message kinds, in the map's order (panel_reader.cpp's `kindNames`).
const KIND_NAMES: [&str; 4] = ["encoder", "analog", "switchOn", "switchOff"];

impl PanelMap {
    /// The map as the JSON reads it (panel_reader.cpp's `PanelMap::parse`): the same limits, the same
    /// refusal texts, every field the C++ fills. `Err` is the C++'s `std::invalid_argument::what()`.
    pub fn parse(json: &str) -> Result<PanelMap, String> {
        require(json.len() <= MAX_MAP, "larger than 256 KiB".into())?;
        preflight(json.as_bytes()).map_err(|bad| format!("panel map: {bad}"))?;
        let root = Reader::new(json).document().ok_or_else(|| "panel map: not valid JSON".to_string())?;
        fields(Some(&root), &["format", "version", "protocol", "estimated", "layout", "controls"], "the map")?;
        require(text(root.member("format"), "format")? == "oscairn.panel-map", "format must be oscairn.panel-map".into())?;
        require(whole(root.member("version"), "version", 1.0, 1.0)? == 1, "version must be 1".into())?;
        require(text(root.member("protocol"), "protocol")? == "roland-i2c-slave", "protocol must be roland-i2c-slave".into())?;
        let mut p = PanelMap {
            kind: Field::default(),
            kinds: [0, 1, 2, 3],
            analog_id: Field::default(),
            id: Field::default(),
            value: Field::default(),
            delta: Field::default(),
            analog_max: 1023,
            encoder_step: 1.0 / 127.0,
            analog_deadband: 0,
            controls: Vec::new(),
            estimated: Vec::new(),
        };
        if let Some(e) = root.member("estimated") {
            each(Some(e), "estimated", 2, |v| {
                let text = text(Some(v), "estimated")?;
                require(text == "layout" || text == "controls", "estimated names layout or controls".into())?;
                p.estimated.push(text);
                Ok(())
            })?;
        }
        let layout = root.member("layout");
        fields(layout, &["kind", "kinds", "id", "analogId", "value", "delta", "analogMax", "encoderStep", "analogDeadband"], "layout")?;
        p.kind = field(layout.and_then(|v| v.member("kind")), "layout.kind")?;
        p.id = field(layout.and_then(|v| v.member("id")), "layout.id")?;
        if let Some(a) = layout.and_then(|v| v.member("analogId")) {
            p.analog_id = field(Some(a), "layout.analogId")?;
        }
        p.value = field(layout.and_then(|v| v.member("value")), "layout.value")?;
        p.delta = field(layout.and_then(|v| v.member("delta")), "layout.delta")?;
        let kinds = layout.and_then(|v| v.member("kinds"));
        fields(kinds, &["encoder", "analog", "switchOn", "switchOff"], "layout.kinds")?;
        let mut codes = HashSet::new();
        for (k, name) in KIND_NAMES.iter().enumerate() {
            p.kinds[k] = whole(kinds.and_then(|v| v.member(name)), &format!("layout.kinds.{name}"), 0.0, 4294967295.0)?;
            require(codes.insert(p.kinds[k]), "two kinds share a value".into())?;
        }
        if let Some(m) = layout.and_then(|v| v.member("analogMax")) {
            p.analog_max = whole(Some(m), "layout.analogMax", 1.0, 4294967295.0)?;
        }
        if let Some(s) = layout.and_then(|v| v.member("encoderStep")) {
            p.encoder_step = number(Some(s), "layout.encoderStep", 1e-6, 1.0)?;
        }
        if let Some(d) = layout.and_then(|v| v.member("analogDeadband")) {
            p.analog_deadband = whole(Some(d), "layout.analogDeadband", 0.0, 4095.0)?;
        }
        let mut seen = HashSet::new();
        each(root.member("controls"), "controls", 1024, |v| {
            fields(Some(v), &["kind", "id", "control", "max", "step", "invert", "rest", "navigate", "lamp", "lamps"], "a control")?;
            let mut c = Control {
                kind: Kind::Unknown,
                id: 0,
                control: String::new(),
                max: 0,
                step: 0.0,
                invert: false,
                rest: None,
                navigate: None,
                lamp: None,
                lamps: BTreeMap::new(),
                mapped: true,
            };
            let kind = text(v.member("kind"), "a control's kind")?;
            c.kind = if kind == "encoder" {
                Kind::Encoder
            } else if kind == "analog" {
                Kind::Analog
            } else if kind == "switch" {
                Kind::SwitchOn
            } else {
                Kind::Unknown
            };
            require(c.kind != Kind::Unknown, "a control's kind is encoder, analog or switch".into())?;
            c.control = text(v.member("control"), "a control's control")?;
            if let Some(m) = v.member("max") {
                require(c.kind == Kind::Analog, "only an analog control has a max".into())?;
                c.max = whole(Some(m), "a control's max", 1.0, 4294967295.0)?;
            }
            if let Some(s) = v.member("step") {
                require(c.kind == Kind::Encoder, "only an encoder has a step".into())?;
                c.step = number(Some(s), "a control's step", -1.0, 1.0)?;
                require(c.step != 0.0, "a step is not 0".into())?;
            }
            if let Some(i) = v.member("invert") {
                require(c.kind != Kind::Encoder, "an encoder is not inverted (give it a negative step)".into())?;
                require(matches!(i, Json::True | Json::False), "a control's invert is true or false".into())?;
                c.invert = matches!(i, Json::True);
            }
            if let Some(r) = v.member("rest") {
                require(c.kind == Kind::Analog, "only an analog control has a rest".into())?;
                c.rest = Some(number(Some(r), "a control's rest", 0.0, 1.0)?);
            }
            if let Some(n) = v.member("navigate") {
                require(!c.invert, "an inverted control does not navigate".into())?;
                require(c.kind != Kind::Analog, "an analog control cannot navigate: an absolute position has no steps".into())?;
                fields(Some(n), &["action", "pane", "steps", "number"], "a control's navigate")?;
                // physical_controls.h's `Navigation`: a move or step steps one, a pane is unset.
                let mut nav = Navigation { action: Action::Move, pane: -1, steps: 1 };
                let action = text(n.member("action"), "a navigate's action")?;
                require(
                    action == "move" || action == "confirm" || action == "cancel" || action == "step" || action == "apps" || action == "number" || action == "bank" || action == "library",
                    "a navigate's action is move, confirm, cancel, step, apps, number, bank or library".into(),
                )?;
                nav.action = if action == "move" {
                    Action::Move
                } else if action == "confirm" {
                    Action::Confirm
                } else if action == "step" {
                    Action::Step
                } else if action == "apps" {
                    Action::Apps
                } else if action == "number" {
                    Action::Number
                } else if action == "bank" {
                    Action::Bank
                } else if action == "library" {
                    Action::Library
                } else {
                    Action::Cancel
                };
                require(c.kind != Kind::Encoder || nav.action == Action::Move, "an encoder's navigate is move".into())?;
                if nav.action == Action::Number {
                    nav.pane = whole(n.member("number"), "a navigate's number", 1.0, 16.0)? as i32;
                } else {
                    require(n.member("number").is_none(), "only a navigate that is number has a number".into())?;
                }
                if let Some(pane) = n.member("pane") {
                    require(nav.action != Action::Number && nav.action != Action::Bank, "a number or bank has no pane".into())?;
                    nav.pane = whole(Some(pane), "a navigate's pane", 0.0, 15.0)? as i32;
                }
                if let Some(s) = n.member("steps") {
                    require(
                        c.kind == Kind::SwitchOn && (nav.action == Action::Move || nav.action == Action::Step),
                        "only a switch that moves or steps has steps".into(),
                    )?;
                    nav.steps = number(Some(s), "a navigate's steps", -64.0, 64.0)? as i32;
                    require(nav.steps != 0, "a navigate's steps is not 0".into())?;
                }
                c.navigate = Some(nav);
            }
            if let Some(l) = v.member("lamp") {
                require(c.kind == Kind::SwitchOn, "only a switch has a lamp".into())?;
                c.lamp = Some(whole(Some(l), "a control's lamp", 0.0, 1023.0)? as u16);
            }
            if let Some(ls) = v.member("lamps") {
                require(c.kind == Kind::SwitchOn, "only a switch has lamps".into())?;
                let Some(members) = ls.members() else {
                    return Err("panel map: a control's lamps must be an object of colors".into());
                };
                for (name, value) in members {
                    let color = String::from_utf8_lossy(name);
                    require(
                        color == "red" || color == "green" || color == "blue",
                        format!("a control's lamp color must be red, green or blue, not {color}"),
                    )?;
                    require(
                        c.lamps.insert(color.to_string(), whole(Some(value), "a control's lamp", 0.0, 1023.0)? as u16).is_none(),
                        format!("a control's lamp color {color} is given twice"),
                    )?;
                }
                require(!c.lamps.is_empty(), "a control's lamps has at least one color".into())?;
            }
            if let Some(id) = v.member("id") {
                c.id = whole(Some(id), "a control's id", 0.0, 4294967295.0)? as u32;
                require(seen.insert((c.kind as i32, c.id)), format!("two controls of one kind share id {}", c.id))?;
            } else if c.lamp.is_none() && c.lamps.is_empty() {
                return Ok(()); // neither mapped nor a lamp to carry: nothing needed, skipped
            } else {
                c.mapped = false;
            }
            p.controls.push(c);
            Ok(())
        })?;
        Ok(p)
    }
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

mod link_reader;
pub use link_reader::{LinkReader, LinkReaderStats};

mod panel_stream;
pub use panel_stream::{PanelStream, StreamStats};

mod panel_reader;
pub use panel_reader::{connect_panel_holder, hold_panel, processes_holding, PanelDevice, PanelReader, PANEL_HOLDER_SOCKET};

// The gpio keys' reader (InputKeys.h's `InputKeys`), ported from devices/roland-fantom0/src/
// InputKeys.cpp, since deleted; tests/input_keys.rs holds it to the C++'s recorded answers.
mod input_keys;
pub use input_keys::{InputKeys, Reader as KeyReader, EVENT_SIZE as KEY_EVENT_SIZE};

mod device_readers;
#[cfg(target_os = "linux")]
pub use device_readers::open_input_keys;
pub use device_readers::{open_keyboard, open_panel, panel_lamps, LampsSet};

// The engine's device readers (devices/roland-fantom0/src/DeviceReaders.cpp, since deleted): the
// keyboard's inputs and the panel lamps' resolution. device_readers.rs opens the readers around them;
// tests/device_readers.rs holds them to the C++'s recorded answers. Nothing here touches a device.

/// The keyboard's MIDI inputs, in order (DeviceReaders.cpp's `keyboardInputs`): each one's name
/// (`input_name`) and the key its source number is kept by, "bmc:%x" as the C++'s `snprintf`.
pub fn keyboard_inputs() -> Vec<(String, String)> {
    (0..SOURCES.len()).map(|i| (input_name(i), format!("bmc:{:x}", SOURCES[i]))).collect()
}

/// One lamp a control set asks for (control.h's `Control::Lamp`): a control by name, or a lamp by
/// number; on/off, a level 0-255, or a color's three levels.
#[derive(Clone, Debug, Default)]
pub struct LampSet {
    pub control: String,
    pub number: Option<u16>,
    pub on: bool,
    pub level: Option<u8>,
    pub color: Option<[u8; 3]>,
}

/// A control set resolved against the panel map (DeviceReaders.cpp's `panelLamps`): the lamp numbers and
/// levels to send, and the controls the map has no lamp for. A control's `lamp` is named; its `lamps` by
/// color (red, green, blue) turn a color into those components' levels; a control with no colored lamp of
/// a color leaves it alone and, if none of the three is set, is unknown. A level is the lamp's own, else
/// on/off is 150 and 0; a lamp by number is sent as it is, a control by name needs the map's `lamp`.
pub fn resolve_lamps(map: &PanelMap, set: &[LampSet]) -> (Vec<(u16, u8)>, Vec<String>) {
    let mut named: HashMap<&str, u16> = HashMap::new();
    let mut colors: HashMap<&str, [u16; 3]> = HashMap::new();
    for c in &map.controls {
        if let Some(lamp) = c.lamp {
            named.insert(&c.control, lamp);
        }
        let mut rgb = [UNKNOWN, UNKNOWN, UNKNOWN];
        if let Some(r) = c.lamps.get("red") {
            rgb[0] = *r;
        }
        if let Some(g) = c.lamps.get("green") {
            rgb[1] = *g;
        }
        if let Some(b) = c.lamps.get("blue") {
            rgb[2] = *b;
        }
        colors.insert(&c.control, rgb);
    }
    let mut numbers = Vec::new();
    let mut unknown = Vec::new();
    for l in set {
        if let Some(color) = l.color {
            match colors.get(l.control.as_str()) {
                None => unknown.push(l.control.clone()),
                Some(rgb) => {
                    let mut any = false;
                    for i in 0..3 {
                        if rgb[i] != UNKNOWN {
                            any = true;
                            numbers.push((rgb[i], color[i]));
                        }
                    }
                    if !any {
                        unknown.push(l.control.clone());
                    }
                }
            }
            continue;
        }
        let level = l.level.unwrap_or(if l.on { 150 } else { 0 });
        if let Some(n) = l.number {
            numbers.push((n, level));
        } else if let Some(&n) = named.get(l.control.as_str()) {
            numbers.push((n, level));
        } else {
            unknown.push(l.control.clone());
        }
    }
    (numbers, unknown)
}
