// SPDX-License-Identifier: AGPL-3.0-or-later
//!
//! The FANTOM-0's gpio keys (WRITE, MENU, TEMPO) read from a Linux input device as `struct
//! input_event` records, ported from devices/roland-fantom0/src/InputKeys.cpp, since deleted;
//! tests/input_keys.rs holds every control played to the C++'s recorded answers.
//!
//! `Reader` touches no device or thread: it is fed byte slices as a pipe gives them, and plays each
//! key through a callback. The record reassembly, the `EV_KEY`/value filter and the key-code map are
//! the C++ `run` loop's own, statement for statement. `InputKeys` is the OS side: the thread, the
//! device found by name, the `poll`/`read` and the pause before it is looked for again.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::unix::io::AsRawFd;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::panel_reader::{errno, poll_fd, strerror_text};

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
    /// The codes of the keys pressed: what `release` lets go.
    down: Vec<u16>,
    play: F,
}

use crate::{ControlInput, InputKind};

impl<F: FnMut(&str, ControlInput)> Reader<F> {
    /// A reader that plays each key through `play`, by the function `keys` gives its code (the C++
    /// constructor's `keys_`).
    pub fn new(keys: BTreeMap<u16, String>, play: F) -> Self {
        Reader { have: 0, record: [0; EVENT_SIZE], keys, down: Vec::new(), play }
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

    /// The device went with keys pressed: each is let go, as its release will never come.
    fn release(&mut self) {
        for code in self.down.drain(..) {
            if let Some(control) = self.keys.get(&code) {
                (self.play)(control, ControlInput { kind: InputKind::Switch, value: 0.0 });
            }
        }
    }

    /// One whole record: the `EV_KEY`/value filter and the key's function (InputKeys.cpp's `run`).
    fn event(&mut self, record: &[u8]) {
        let e = Event::of(record);
        if e.kind != EV_KEY || e.value > 1 {
            return; // 2 is the key's autorepeat
        }
        if let Some(control) = self.keys.get(&e.code) {
            self.down.retain(|&code| code != e.code);
            if e.value == 1 {
                self.down.push(e.code);
            }
            (self.play)(control, ControlInput { kind: InputKind::Switch, value: e.value as f64 });
        }
    }
}

/// Reads a Linux input device's keys on a thread of its own (InputKeys.h's `InputKeys`): read-only
/// and never grabbed, so anything else reading the device still gets every event. Dropping it stops
/// and joins the thread.
pub struct InputKeys {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl InputKeys {
    /// The input device named `name` (EVIOCGNAME, as `gpio-keys`) among `folder`'s event* files,
    /// found again a second after it cannot be found or fails.
    pub fn open(
        name: impl Into<String>,
        keys: BTreeMap<u16, String>,
        play: impl FnMut(&str, ControlInput) + Send + 'static,
        mut log: impl FnMut(&str) + Send + 'static,
        folder: impl Into<String>,
    ) -> InputKeys {
        let (name, folder) = (name.into(), folder.into());
        Self::start(move |stop| {
            let mut reader = Reader::new(keys, play);
            let mut reported = false; // the device not found, once until it is
            while !stopped(stop, Duration::ZERO) {
                if let Some((mut file, path)) = find(&name, &folder) {
                    log(&format!("reading {path} ({name})"));
                    reported = false;
                    reader.have = 0;
                    let Some(end) = read(&mut file, &mut reader, stop) else { return };
                    log(&format!("{name}{end}; looking for it again"));
                } else if !reported {
                    log(&format!("no input device named {name} in {folder}; trying again each second"));
                    reported = true;
                }
                if stopped(stop, Duration::from_secs(1)) {
                    return;
                }
            }
        })
    }

    /// An open file of `struct input_event` records (tests: a pipe), read until it ends.
    pub fn from_file(mut file: File, keys: BTreeMap<u16, String>, play: impl FnMut(&str, ControlInput) + Send + 'static) -> InputKeys {
        Self::start(move |stop| {
            read(&mut file, &mut Reader::new(keys, play), stop);
        })
    }

    fn start(run: impl FnOnce(&Receiver<()>) + Send + 'static) -> InputKeys {
        let (stop, stopping) = channel();
        InputKeys { stop: Some(stop), thread: Some(crate::reader_thread(move || run(&stopping))) }
    }
}

impl Drop for InputKeys {
    fn drop(&mut self) {
        self.stop = None; // the thread's end of it is told at once
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Whether the reader is being dropped, waiting up to `wait` for it.
fn stopped(stop: &Receiver<()>, wait: Duration) -> bool {
    stop.recv_timeout(wait) != Err(RecvTimeoutError::Timeout)
}

/// Plays `file`'s keys until it ends or fails (how, for the log) or the reader is dropped (none), then lets go of those held.
fn read<F: FnMut(&str, ControlInput)>(file: &mut File, reader: &mut Reader<F>, stop: &Receiver<()>) -> Option<String> {
    let end = read_on(file, reader, stop);
    reader.release();
    end
}

fn read_on<F: FnMut(&str, ControlInput)>(file: &mut File, reader: &mut Reader<F>, stop: &Receiver<()>) -> Option<String> {
    let mut events = [0u8; 16 * EVENT_SIZE];
    while !stopped(stop, Duration::ZERO) {
        // The timeout bounds how long stopping waits.
        let got = match poll_fd(file.as_raw_fd(), 100) {
            0 => continue,
            ready if ready < 0 => Err(std::io::Error::from_raw_os_error(errno())),
            _ => file.read(&mut events),
        };
        match got {
            Ok(0) => return Some(" ended".into()),
            Ok(n) => reader.feed(&events[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {}
            Err(e) => return Some(format!(": {}", strerror_text(e.raw_os_error().unwrap_or(0)))),
        }
    }
    None
}

/// The input device named `name` among `folder`'s event* files, opened read-only, and its path
/// (InputKeys.cpp's `find`).
#[cfg(target_os = "linux")]
fn find(name: &str, folder: &str) -> Option<(File, String)> {
    use std::os::raw::{c_int, c_ulong};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }
    const O_NONBLOCK: c_int = 0o4000;
    const NAME: usize = 255;
    const EVIOCGNAME: c_ulong = 2 << 30 | (NAME as c_ulong) << 16 | 0x45 << 8 | 0x06; // _IOC(_IOC_READ, 'E', 0x06, NAME)
    for entry in std::fs::read_dir(folder).ok()?.flatten() {
        if !entry.file_name().as_bytes().starts_with(b"event") {
            continue;
        }
        let Ok(file) = std::fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(entry.path()) else { continue };
        let mut got = [0u8; NAME + 1];
        // SAFETY: the kernel writes at most the NAME bytes the request names, into a buffer one longer.
        if unsafe { ioctl(file.as_raw_fd(), EVIOCGNAME, got.as_mut_ptr()) } >= 0 && got.split(|&b| b == 0).next() == Some(name.as_bytes()) {
            return Some((file, entry.path().display().to_string()));
        }
    }
    None
}

/// evdev is Linux's: no input device is found elsewhere.
#[cfg(not(target_os = "linux"))]
fn find(_: &str, _: &str) -> Option<(File, String)> {
    None
}
