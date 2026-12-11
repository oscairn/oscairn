// SPDX-License-Identifier: AGPL-3.0-or-later
//!
//! The FANTOM-0's gpio keys (WRITE, MENU, TEMPO) read from a Linux input device as `struct
//! input_event` records, ported from devices/roland-fantom0/src/InputKeys.cpp. The C++ stays in the
//! engine (DeviceReaders.cpp calls it); tests/input_keys.rs feeds the same byte stream to both
//! (tests/input_keys_oracle.cpp) and compares every control played.
//!
//! Nothing here touches a device or a thread: a reader is fed byte slices as a pipe gives them, and
//! plays each key through a callback. The record reassembly, the `EV_KEY`/value filter and the
//! key-code map are the C++ `run` loop's own, statement for statement; the OS side (the thread, the
//! `poll`/`read`, `find` scanning a folder and the `pause`) stays C++.

use std::collections::BTreeMap;

/// One `struct input_event` as the kernel lays it out on a 64-bit Linux: a 16-byte `timeval`, then
/// `type` (u16), `code` (u16) and `value` (i32), 24 bytes in all (InputKeys.cpp's `input_event`,
/// `<linux/input.h>`; `sizeof(input_event)` is 24 on the unit).
pub const EVENT_SIZE: usize = 24;
/// `EV_KEY` (`<linux/input.h>`): a key's press (1) or release (0); 2 is the key's autorepeat.
const EV_KEY: u16 = 1;

/// The bytes of one `input_event` as this reads them: its `type`, `code` and `value`, taken from the
/// last 8 bytes of the 24-byte record (the leading 16 are the `timeval`, which `run` never reads).
struct Event {
    kind: u16,
    code: u16,
    value: i32,
}

impl Event {
    /// The event in `record`, a slice of at least `EVENT_SIZE` bytes, as the C++ reads the fields of
    /// the `input_event` its `read` filled (InputKeys.cpp's `run`). The kernel gives little-endian
    /// records on the unit; the bytes are read as they lie.
    fn of(record: &[u8]) -> Event {
        Event {
            kind: u16::from_ne_bytes([record[16], record[17]]),
            code: u16::from_ne_bytes([record[18], record[19]]),
            value: i32::from_ne_bytes([record[20], record[21], record[22], record[23]]),
        }
    }
}

/// The gpio keys as they are read (InputKeys.cpp's `run`): a byte stream cut into `input_event`
/// records, a record split across two reads joined, and each key event whose `type` is `EV_KEY` and
/// whose `value` is 0 or 1 (2 is autorepeat) played by its function from `keys`. A code with no
/// function, a non-`EV_KEY` record and the sync records are passed over. No allocation: the record
/// the C++ keeps in its 16-event buffer is here a fixed array, and a partial record is moved to the
/// front as the C++'s `memmove` does.
///
/// One reader per stream, fed by one thread. `play` is called as the C++ calls its `play_`, with the
/// control's name and a `Switch` input of the value (0.0 or 1.0).
#[derive(Debug)]
pub struct Reader<F> {
    /// The bytes of a record cut by the last feed, at the front (InputKeys.cpp's `have`).
    have: usize,
    /// The record being reassembled (InputKeys.cpp's `events`).
    record: [u8; EVENT_SIZE],
    keys: BTreeMap<u16, String>,
    play: F,
}

use crate::{ControlInput, InputKind};

impl<F: FnMut(&str, ControlInput)> Reader<F> {
    /// A reader that plays each key through `play`, by the function `keys` gives its code (the C++
    /// constructor's `keys_`).
    pub fn new(keys: BTreeMap<u16, String>, play: F) -> Self {
        Reader { have: 0, record: [0; EVENT_SIZE], keys, play }
    }

    /// Feed the next bytes a read gave (InputKeys.cpp's `run` with `n > 0`): the whole records are
    /// played, and the bytes past the last whole record are kept for the next feed. A feed of an
    /// empty slice plays nothing, as a read of 0 bytes does not.
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        // A record left from the last feed, then as many whole records as these bytes complete.
        while self.have > 0 || rest.len() >= EVENT_SIZE {
            if self.have > 0 {
                let take = (EVENT_SIZE - self.have).min(rest.len());
                self.record[self.have..self.have + take].copy_from_slice(&rest[..take]);
                self.have += take;
                rest = &rest[take..];
                if self.have < EVENT_SIZE {
                    return; // the record is still cut: wait for more
                }
                self.have = 0;
                let record = self.record;
                self.event(&record);
            } else {
                self.event(&rest[..EVENT_SIZE]);
                rest = &rest[EVENT_SIZE..];
            }
        }
        // The bytes past the last whole record, kept as the C++'s `memmove` keeps them.
        if !rest.is_empty() {
            self.record[..rest.len()].copy_from_slice(rest);
            self.have = rest.len();
        }
    }

    /// One whole record: the `EV_KEY`/value filter and the key's function (InputKeys.cpp's `run`).
    fn event(&mut self, record: &[u8]) {
        let e = Event::of(record);
        if e.kind != EV_KEY || e.value > 1 {
            return; // 2 is the key's autorepeat
        }
        if let Some(control) = self.keys.get(&e.code) {
            (self.play)(control, ControlInput { kind: InputKind::Switch, value: e.value as f64 });
        }
    }
}