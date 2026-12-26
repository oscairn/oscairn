// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The panel's byte stream cut into messages (panel_reader.cpp's `PanelReader::bytes`), ported from
// devices/roland-fantom0/src/panel_reader.cpp, since deleted; tests/stream.rs holds it to the
// C++'s recorded answers.
// Nothing here touches a device: a message is four bytes and the clock is the caller's.

use std::collections::HashMap;
use std::time::Duration;

use crate::{decode, kind_name, InputKind, Kind, PanelEvent, PanelMap, TurnAcceleration};

/// The last value passed on for an analog control, and which way it moved (panel_reader.h's
/// `PanelReader::Analog`).
#[derive(Debug)]
struct Analog {
    value: i64,
    direction: i32,
}

/// The panel reader's counts (panel_reader.h's `PanelReader::Stats`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamStats {
    pub messages: u64,
    /// Bytes outside any message.
    pub skipped: u64,
    pub unknown: u64,
}

/// The panel's byte stream (panel_reader.cpp's `PanelReader::bytes`): a byte with bit 7 set starts a
/// message (one cut short before it is dropped), anything else before it is skipped, four bytes are
/// decoded, and the analog dead band's chatter rule, the unknown log and the encoder's turn
/// acceleration are applied. One stream per reader thread; the clock is the caller's, so the tests
/// are deterministic.
#[derive(Debug, Default)]
pub struct PanelStream {
    frame: [u8; 4],
    have: usize,
    turns: TurnAcceleration,
    analog: HashMap<u32, Analog>,
    held: Vec<PanelEvent>, // what lets go of each switch pressed and sprung control off its rest: `release` plays it
    window: i64,
    logged: u32,
    hidden: u64,
    messages: u64,
    skipped: u64,
    unknown: u64,
    log: Vec<String>,
}

impl PanelStream {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed `data`; `now` is the caller's monotonic clock (used for the turn acceleration and the
    /// per-second log window). Every decoded event is passed to `sink`; the unknown-message log lines
    /// are kept and read with `log`.
    pub fn bytes(&mut self, map: &PanelMap, data: &[u8], now: Duration, mut sink: impl FnMut(PanelEvent)) {
        let mut log = std::mem::take(&mut self.log);
        self.feed(map, data, now, &mut sink, &mut |line| log.push(line), &mut |_| {});
        self.log = log;
    }

    /// Feed `data` with the unknown-message log lines and the counts as they change passed to
    /// callbacks instead of kept (panel_reader.cpp's `PanelReader::bytes`, whose `log_` and atomics
    /// the thread updates as it goes). `now` is the caller's monotonic clock.
    pub(crate) fn bytes_reporting(
        &mut self,
        map: &PanelMap,
        data: &[u8],
        now: Duration,
        mut sink: impl FnMut(PanelEvent),
        mut log: impl FnMut(&str),
        mut stats: impl FnMut(&StreamStats),
    ) {
        self.feed(map, data, now, &mut sink, &mut |line| log(&line), &mut |s| stats(s));
    }

    /// Drop a message cut short, without counting its bytes (panel_reader.cpp's `PanelReader::run`
    /// sets `have_ = 0` when it reattaches to the holder).
    pub fn reset_partial(&mut self) {
        self.have = 0;
    }

    /// The stream ended (the holder went) with switches pressed or sprung controls (the map's `rest`: a pedal, the
    /// lever) away from rest: each is let go through `sink`, as its release would have said had it come. Else a pad's
    /// note, the sustain or a bend hangs until that control moves again. The controls that stay where they are left keep
    /// their value; wherever each one is next heard is played, never taken for chatter.
    pub fn release(&mut self, sink: impl FnMut(PanelEvent)) {
        self.held.drain(..).for_each(sink);
        self.analog.clear();
    }

    fn feed(
        &mut self,
        map: &PanelMap,
        data: &[u8],
        now: Duration,
        sink: &mut dyn FnMut(PanelEvent),
        log: &mut dyn FnMut(String),
        stats: &mut dyn FnMut(&StreamStats),
    ) {
        for &b in data {
            if b & 0x80 != 0 {
                if self.have > 0 {
                    self.skipped += self.have as u64; // a new message: one cut short before it is dropped
                    self.have = 0;
                    stats(&self.stats());
                }
            } else if self.have == 0 {
                self.skipped += 1; // not in a message: wait for its start
                stats(&self.stats());
                continue;
            }
            self.frame[self.have] = b;
            self.have += 1;
            if self.have < self.frame.len() {
                continue;
            }
            self.have = 0;
            self.messages += 1;
            let mut e = decode(map, &self.frame);
            if e.kind == Kind::Analog && !e.control.is_empty() && map.analog_deadband > 0 {
                let last = self.analog.entry(e.id).or_insert(Analog { value: -1, direction: 0 });
                let d = e.value - last.value;
                let end = e.input.value <= 0.0 || e.input.value >= 1.0; // the ends are always reached
                let back = last.direction == 0 || (d > 0) != (last.direction > 0);
                e.chatter = last.value >= 0 && (d == 0 || (!end && back && d.abs() <= map.analog_deadband));
                if !e.chatter {
                    if last.value >= 0 {
                        last.direction = if d > 0 { 1 } else { -1 };
                    }
                    last.value = e.value;
                }
            }
            if e.control.is_empty() {
                self.unknown += 1;
                stats(&self.stats());
                let second = now.as_secs() as i64;
                if second != self.window {
                    self.window = second;
                    self.logged = 0;
                }
                if self.logged < 10 {
                    self.logged += 1;
                    let suffix = if self.hidden > 0 { format!(" after {} not shown", self.hidden) } else { String::new() };
                    self.hidden = 0;
                    log(format!(
                        "unknown message {:02x} {:02x} {:02x} {:02x} ({}, id {}, value {}){}",
                        e.raw[0],
                        e.raw[1],
                        e.raw[2],
                        e.raw[3],
                        kind_name(e.kind),
                        e.id,
                        e.value,
                        suffix
                    ));
                } else {
                    self.hidden += 1;
                }
            } else {
                stats(&self.stats());
            }
            if !e.control.is_empty() && !e.chatter {
                self.hold(map, &e);
            }
            if e.kind == Kind::Encoder {
                if let Some(nav) = e.navigation.as_mut() {
                    if nav.steps != 0 {
                        nav.steps = self.turns.steps(e.id, if nav.steps > 0 { 1 } else { -1 }, now);
                    }
                }
            }
            sink(e);
        }
    }

    /// Remember what lets go of the control `e` moved, or that nothing need.
    fn hold(&mut self, map: &PanelMap, e: &PanelEvent) {
        let mut off = PanelEvent { navigation: None, ..e.clone() };
        let held = match e.input.kind {
            InputKind::Switch => {
                (off.kind, off.value, off.input.value) = (Kind::SwitchOff, 0, 0.0);
                e.input.value >= 0.5
            }
            InputKind::Absolute => {
                let control = map.controls.iter().find(|c| c.mapped && c.kind == Kind::Analog && c.id == e.id);
                let Some((c, rest)) = control.and_then(|c| Some((c, c.rest?))) else { return };
                let max = if c.max != 0 { c.max } else { map.analog_max };
                off.value = ((if c.invert { 1.0 - rest } else { rest }) * max as f64).round() as i64;
                off.input.value = rest;
                (e.input.value - rest).abs() > 0.01 // the lever rests a step off its middle
            }
            InputKind::Relative => return,
        };
        self.held.retain(|h| h.control != e.control);
        if held {
            self.held.push(off);
        }
    }

    /// The counts (panel_reader.h's `PanelReader::Stats`).
    pub fn stats(&self) -> StreamStats {
        StreamStats { messages: self.messages, skipped: self.skipped, unknown: self.unknown }
    }

    /// The unknown-message log lines, in order (panel_reader.cpp's `log_` calls).
    pub fn log(&self) -> &[String] {
        &self.log
    }
}
