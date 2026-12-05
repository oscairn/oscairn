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
