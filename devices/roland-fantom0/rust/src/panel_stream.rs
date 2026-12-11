// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The panel's byte stream cut into messages (panel_reader.cpp's `PanelReader::bytes`), ported from
// devices/roland-fantom0/src/panel_reader.cpp. The C++ stays in the engine (DeviceReaders.cpp calls
// it); tests/stream.rs feeds the same map and byte streams to both (tests/panel_stream_oracle.cpp).
// Nothing here touches a device: a message is four bytes and the clock is the caller's.

use std::collections::HashMap;
use std::time::Duration;

use crate::{decode, Kind, PanelEvent, PanelMap, TurnAcceleration};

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
        for &b in data {
            if b & 0x80 != 0 {
                self.skipped += self.have as u64; // a new message: one cut short before it is dropped
                self.have = 0;
            } else if self.have == 0 {
                self.skipped += 1; // not in a message: wait for its start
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
                let second = now.as_secs() as i64;
                if second != self.window {
                    self.window = second;
                    self.logged = 0;
                }
                if self.logged < 10 {
                    self.logged += 1;
                    let suffix = if self.hidden > 0 { format!(" after {} not shown", self.hidden) } else { String::new() };
                    self.hidden = 0;
                    self.log.push(format!(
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

    /// The counts (panel_reader.h's `PanelReader::Stats`).
    pub fn stats(&self) -> StreamStats {
        StreamStats { messages: self.messages, skipped: self.skipped, unknown: self.unknown }
    }

    /// The unknown-message log lines, in order (panel_reader.cpp's `log_` calls).
    pub fn log(&self) -> &[String] {
        &self.log
    }
}

/// The kind's name in the unknown log line (panel_reader.cpp's `kindName`).
fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Encoder => "encoder",
        Kind::Analog => "analog",
        Kind::SwitchOn => "switchOn",
        Kind::SwitchOff => "switchOff",
        Kind::Unknown => "unknown",
    }
}
