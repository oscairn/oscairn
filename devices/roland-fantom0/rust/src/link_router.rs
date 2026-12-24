// SPDX-License-Identifier: AGPL-3.0-or-later
//
// BmcLinkReader's routing: what comes in on the link is dropped while the reader settles, the
// engine's status and Roland's zone notes are dropped, a key or a source's MIDI is delivered, and
// anything else is counted unknown and logged at most ten a second (BmcLink.cpp's
// `BmcLinkReader::frame`). The notes and pedal passed on are ended when the device ends
// (`BmcLinkReader::release`). The C++ is deleted; tests/router.rs holds this to its
// recorded answers.
// Nothing here touches a device: the clock is the caller's.

use std::time::Duration;

use crate::{key, midi, Frame, SOURCES};

/// The reader's counts (BmcLink.h's `BmcLinkReader::Stats`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RouterStats {
    pub messages: u64,
    pub stale: u64,
    pub unknown: u64,
}

/// The link reader's routing (BmcLink.cpp's `BmcLinkReader::frame`, `deliver` and `release`): the
/// held keys per input and channel, the sustain pedal per input and channel, and the counts. One
/// reader; the clock is the caller's, so the tests are deterministic.
#[derive(Debug)]
pub struct LinkRouter {
    /// Keys passed on and not ended, per input and channel (BmcLink.h's `held_`).
    held: [[[bool; 128]; 16]; SOURCES.len()],
    /// The sustain pedal passed on and not ended, per input and channel (BmcLink.h's `sustained_`).
    sustained: [[bool; 16]; SOURCES.len()],
    window: i64,
    logged: u32,
    hidden: u64,
    messages: u64,
    stale: u64,
    unknown: u64,
    log: Vec<String>,
}

impl Default for LinkRouter {
    fn default() -> Self {
        Self {
            held: [[[false; 128]; 16]; SOURCES.len()],
            sustained: [[false; 16]; SOURCES.len()],
            window: 0,
            logged: 0,
            hidden: 0,
            messages: 0,
            stale: 0,
            unknown: 0,
            log: Vec::new(),
        }
    }
}

impl LinkRouter {
    pub fn new() -> Self {
        Self::default()
    }

    /// One frame from the link (BmcLink.cpp's `BmcLinkReader::frame`): the sound engine's status and
    /// Roland's zone notes are dropped, a key or a source's MIDI is delivered (counted stale and
    /// dropped while `settling`), anything else is counted unknown and logged at most ten a second
    /// with the C++'s text. `now` is the caller's monotonic clock, used for the log's per-second
    /// window. Every message is passed to `message` by input (an index into `SOURCES`).
    pub fn frame(&mut self, f: &Frame, settling: bool, now: Duration, mut message: impl FnMut(usize, &[u8])) {
        if let Some(line) = self.route(f, settling, now, &mut message) {
            self.log.push(line);
        }
    }

    /// The same as `frame`, with the unknown-frame log line passed to `log` as the C++ calls its
    /// `log_` (BmcLink.cpp's `BmcLinkReader::frame`) instead of kept in `log()`.
    pub fn frame_logged(&mut self, f: &Frame, settling: bool, now: Duration, mut message: impl FnMut(usize, &[u8]), mut log: impl FnMut(&str)) {
        if let Some(line) = self.route(f, settling, now, &mut message) {
            log(&line);
        }
    }

    fn route(&mut self, f: &Frame, settling: bool, now: Duration, message: &mut impl FnMut(usize, &[u8])) -> Option<String> {
        let source = SOURCES.iter().position(|&s| s == f.from());
        // `BmcLinkReader::frame` drops the long frame of kind 9 from 0xE1 (the sound engine's status);
        // any other long frame that reaches it is counted unknown and logged with its length below.
        if f.is_long && f.kind() == 9 && f.from() == 0xE1 {
            return None; // the sound engine's status
        }
        if !f.is_long && f.kind() == 3 && f.from() == 0x02 {
            return None; // Roland's zones' notes for a key, not the key
        }
        let mut midi_bytes = [0u8; 3];
        let mut size = key(f, &mut midi_bytes);
        if size == 0 && source.is_some() && f.from() != 0x02 {
            size = midi(f, &mut midi_bytes);
        }
        if size > 0 {
            if settling {
                self.stale += 1;
                return None;
            }
            // The C++ passes `source - bmcSources.begin()`, which is `SOURCES.len()` when the source
            // was not found; a key or a MIDI word only decodes for a source the list holds.
            let input = source.unwrap_or(SOURCES.len());
            self.deliver(input, &midi_bytes[..size], message);
            return None;
        }
        self.unknown += 1;
        // The C++ reads the steady clock itself (`steady_clock::now().time_since_epoch()`); this takes
        // the time as a parameter, so its tests are deterministic.
        let second = now.as_secs() as i64;
        if second != self.window {
            self.window = second;
            self.logged = 0;
        }
        if self.logged >= 10 {
            self.hidden += 1;
            return None;
        }
        self.logged += 1;
        let mut line = if f.is_long { format!("unknown long frame, {} bytes:", f.length) } else { "unknown frame:".to_string() };
        for i in 0..if f.is_long { 16 } else { 12 } {
            line.push_str(&format!(" {:02x}", f.raw[i]));
        }
        if self.hidden > 0 {
            line.push_str(&format!(" (after {} not shown)", self.hidden));
        }
        self.hidden = 0;
        Some(line)
    }

    /// One message passed on (BmcLink.cpp's `BmcLinkReader::deliver`): the held keys and the sustain
    /// pedal are kept per input and channel, the message counted, and the message passed on.
    fn deliver(&mut self, input: usize, bytes: &[u8], message: &mut impl FnMut(usize, &[u8])) {
        let kind = bytes[0] & 0xF0;
        let channel = (bytes[0] & 0x0F) as usize;
        if kind == 0x90 || kind == 0x80 {
            self.held[input][channel][bytes[1] as usize] = kind == 0x90 && bytes[2] > 0;
        }
        if kind == 0xB0 && bytes[1] == 64 {
            self.sustained[input][channel] = bytes[2] >= 64;
        }
        self.messages += 1;
        message(input, bytes);
    }

    /// The notes and the pedal passed on and not ended (BmcLink.cpp's `BmcLinkReader::release`): a
    /// note off for every held key, then the pedal up, per input and channel in the C++'s order.
    pub fn release(&mut self, mut message: impl FnMut(usize, &[u8])) {
        for input in 0..self.held.len() {
            for channel in 0..16 {
                for key in 0..128 {
                    if self.held[input][channel][key] {
                        let off = [0x80 | channel as u8, key as u8, 0];
                        self.deliver(input, &off, &mut message);
                    }
                }
                if self.sustained[input][channel] {
                    let off = [0xB0 | channel as u8, 64, 0];
                    self.deliver(input, &off, &mut message);
                }
            }
        }
    }

    /// The counts (BmcLink.h's `BmcLinkReader::Stats`).
    pub fn stats(&self) -> RouterStats {
        RouterStats { messages: self.messages, stale: self.stale, unknown: self.unknown }
    }

    /// The unknown-frame log lines, in order (BmcLink.cpp's `log_` calls).
    pub fn log(&self) -> &[String] {
        &self.log
    }
}
