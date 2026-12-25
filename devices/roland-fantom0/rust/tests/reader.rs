// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The message link reader (BmcLink.cpp's `BmcLinkReader`) in Rust against the C++ on a pty in place of
// /dev/ttyGS0: the same streams through both readers, every message, log line and count compared, and the writes
// each makes at open (Local Switch off, a cold start's words) and through `send`. The C++'s answers are recorded
// (tests/recorded/reader.txt); nothing touches a device.

#![cfg(unix)]

use oscairn_fantom_link::{lamp, linux_up, open_keyboard, panel_lamps, LampSet, Lamps, LampsSet, LinkReader, LOCAL_OFF, PANEL_START, PANEL_START_WAITS, SELECTOR3};
use std::ffi::CStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

mod tty {
    use std::os::raw::{c_char, c_int};

    #[cfg(any(target_os = "linux", target_os = "android"))]
    mod platform {
        use super::*;
        pub type Flag = u32;
        #[repr(C)]
        pub struct Termios {
            pub c_iflag: Flag,
            pub c_oflag: Flag,
            pub c_cflag: Flag,
            pub c_lflag: Flag,
            pub c_line: u8,
            pub c_cc: [u8; 32],
            pub c_ispeed: u32,
            pub c_ospeed: u32,
        }
        pub const O_RDWR: c_int = 0x2;
        pub const O_NOCTTY: c_int = 0x100;
        pub const O_NONBLOCK: c_int = 0x800;
        pub const TCSANOW: c_int = 0;
        pub const F_SETFD: c_int = 2;
        pub const FD_CLOEXEC: c_int = 1;
        pub const F_GETFL: c_int = 3;
        pub const F_SETFL: c_int = 4;
        pub const LCHECK: Flag = 0x8 | 0x10 | 0x20 | 0x40 | 0x2; // ECHO ECHOE ECHOK ECHONL ICANON
        pub const ICHECK: Flag = 0x400 | 0x1000 | 0x800; // IXON IXOFF IXANY
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    mod platform {
        use super::*;
        pub type Flag = u64;
        #[repr(C)]
        pub struct Termios {
            pub c_iflag: Flag,
            pub c_oflag: Flag,
            pub c_cflag: Flag,
            pub c_lflag: Flag,
            pub c_cc: [u8; 20],
            pub c_ispeed: u64,
            pub c_ospeed: u64,
        }
        pub const O_RDWR: c_int = 0x2;
        pub const O_NOCTTY: c_int = 0x20000;
        pub const O_NONBLOCK: c_int = 0x4;
        pub const TCSANOW: c_int = 0;
        pub const F_SETFD: c_int = 2;
        pub const FD_CLOEXEC: c_int = 1;
        pub const F_GETFL: c_int = 3;
        pub const F_SETFL: c_int = 4;
        pub const LCHECK: Flag = 0x8 | 0x2 | 0x4 | 0x10 | 0x100; // ECHO ECHOE ECHOK ECHONL ICANON
        pub const ICHECK: Flag = 0x200 | 0x400 | 0x800; // IXON IXOFF IXANY
    }

    pub use platform::*;

    extern "C" {
        pub fn posix_openpt(flags: c_int) -> c_int;
        pub fn grantpt(fd: c_int) -> c_int;
        pub fn unlockpt(fd: c_int) -> c_int;
        pub fn ptsname_r(fd: c_int, buf: *mut c_char, buflen: usize) -> c_int;
        pub fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
        pub fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
        pub fn cfmakeraw(termios_p: *mut Termios);
        pub fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    }
}

use tty::*;

/// Serializes pty creation (until FD_CLOEXEC is set) against spawning the oracle subprocess, so a
/// sibling test's oracle cannot inherit an open pty master and keep the slave open after `close`.
static FORK_LOCK: Mutex<()> = Mutex::new(());

/// A pty master and the slave's path (what the reader opens in place of /dev/ttyGS0).
struct Pty {
    master: Option<File>,
    path: String,
}

impl Pty {
    fn open() -> Pty {
        let fd = {
            let _guard = FORK_LOCK.lock().unwrap();
            let fd = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
            assert!(fd >= 0, "a pty master");
            assert_eq!(unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) }, 0, "FD_CLOEXEC");
            fd
        };
        assert_eq!(unsafe { grantpt(fd) }, 0, "grantpt");
        assert_eq!(unsafe { unlockpt(fd) }, 0, "unlockpt");
        let mut buf = [0 as std::os::raw::c_char; 128];
        assert_eq!(unsafe { ptsname_r(fd, buf.as_mut_ptr(), buf.len()) }, 0, "a pty slave's name");
        let path = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
        Pty { master: Some(unsafe { File::from_raw_fd(fd) }), path }
    }

    fn fd(&self) -> i32 {
        self.master.as_ref().expect("the master is open").as_raw_fd()
    }

    /// The raw-mode masks the C++ oracle prints (`printRaw`): what the reader left on the pty.
    fn raw_line(&self) -> String {
        let mut t: Termios = unsafe { std::mem::zeroed() };
        let ok = unsafe { tcgetattr(self.fd(), &mut t) } == 0;
        let lf: u64 = if ok { (t.c_lflag & LCHECK) as u64 } else { u64::MAX };
        let ifl: u64 = if ok { (t.c_iflag & ICHECK) as u64 } else { u64::MAX };
        format!("raw {lf:x} {ifl:x}\n")
    }

    /// Makes the master raw with echo off, as the C++ oracle does, so what is written is read at once.
    fn make_raw(&self) {
        let mut m: Termios = unsafe { std::mem::zeroed() };
        if unsafe { tcgetattr(self.fd(), &mut m) } == 0 {
            unsafe { cfmakeraw(&mut m) };
            m.c_lflag &= !LCHECK;
            unsafe { tcsetattr(self.fd(), TCSANOW, &m) };
        }
    }

    fn write_all(&mut self, bytes: &[u8]) {
        self.master.as_mut().expect("the master is open").write_all(bytes).expect("writes to the pty master");
    }

    fn drain(&mut self) -> Vec<u8> {
        let fd = self.fd();
        let flags = unsafe { fcntl(fd, F_GETFL) };
        if flags < 0 || unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) } != 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            match self.master.as_mut().expect("the master is open").read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        unsafe { fcntl(fd, F_SETFL, flags) };
        out
    }

    fn close(&mut self) {
        self.master.take();
    }
}

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered (tests/recorded/reader.txt, core/test-support/recorded.rs).
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/reader.txt"));

/// The oracle's output for `args` with `input` on stdin.
fn run_oracle(args: &[String], input: &[u8]) -> String {
    CPP.text([args.join("\0").as_bytes(), b"\0\0", input].concat())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Records as the oracle reads them: a 4-byte big-endian length and the bytes.
fn record_bytes(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for record in records {
        out.extend_from_slice(&(record.len() as u32).to_be_bytes());
        out.extend_from_slice(record);
    }
    out
}

/// A 12-byte short frame (tests/differential.rs's `short_frame`).
fn short_frame(kind: u8, from: u8, to: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![kind << 1, from, to, 0, 0, 0, 0, 0, 0, 0, 0, payload.len() as u8];
    let n = payload.len().min(7);
    f[4..4 + n].copy_from_slice(&payload[..n]);
    f
}

/// A key as the keyboard sends it (tests/differential.rs's `key_frame`).
fn key_frame(on: bool, note: u8, velocity: u8, zones: usize) -> Vec<u8> {
    let mut all = Vec::new();
    for z in 0..zones {
        let mut f = short_frame(3, 0x02, 0x61, &[if on { 0x29 } else { 0x28 }, (if on { 0x90 } else { 0x80 }) | z as u8, note, velocity]);
        f[8] = note; // a stale byte past the count, as a unit leaves there
        all.extend_from_slice(&f);
    }
    all.extend_from_slice(&short_frame(6, 0x02, 0x60, &[if on { 0x88 } else { 0x87 }, note, 0, velocity]));
    all
}

/// A long frame of `length` bytes of `fill` (tests/differential.rs's `long_frame`).
fn long_frame(length: u32, fill: u8) -> Vec<u8> {
    let mut f = vec![9 << 1 | 1, 0xE1, 0x60, 9, 0x10, 0x20, 0x30, 0x40, 0, 0, 0, 0];
    f.extend_from_slice(&length.to_le_bytes());
    f.resize(16 + length as usize, fill);
    for (i, b) in f[16..].iter_mut().enumerate() {
        *b = fill.wrapping_add((i as u8).wrapping_mul(7));
    }
    f
}

fn join(parts: &[&[u8]]) -> Vec<u8> {
    let mut all = Vec::new();
    for part in parts {
        all.extend_from_slice(part);
    }
    all
}

fn sleep_ms(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

fn wait_open(reader: &LinkReader) {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if reader.stats().opened == 1 {
            return;
        }
        sleep_ms(5);
    }
    panic!("the reader does not open the pty");
}

fn wait_quiet(reader: &LinkReader) {
    let quiet = || {
        let s = reader.stats();
        s.frames + s.messages + s.stale + s.unknown
    };
    let until = Instant::now() + Duration::from_secs(5);
    let mut last = quiet();
    let mut quiet_since = Instant::now();
    while Instant::now() < until {
        sleep_ms(5);
        let n = quiet();
        if n == last {
            if quiet_since.elapsed() >= Duration::from_millis(150) {
                return;
            }
        } else {
            last = n;
            quiet_since = Instant::now();
        }
    }
}

fn normalize(line: &str, path: &str) -> String {
    line.replace(path, "<pty>")
}

fn readerx_args(settle_ms: u64, local_off: bool, cold: Option<u32>, open_delay_ms: u64, between_ms: u64) -> Vec<String> {
    vec![
        "readerx".into(),
        settle_ms.to_string(),
        if local_off { "1".into() } else { "0".into() },
        cold.map_or_else(|| "none".into(), |value| value.to_string()),
        open_delay_ms.to_string(),
        between_ms.to_string(),
    ]
}

/// What the Rust reader prints for the same scenario, in the oracle's format, and what it wrote after the open ("later").
fn readerx_rust(settle_ms: u64, local_off: bool, cold: Option<u32>, open_delay_ms: u64, between_ms: u64, records: &[Vec<u8>]) -> String {
    let mut pty = Pty::open();
    let path = pty.path.clone();
    let messages = Arc::new(Mutex::new(Vec::<(usize, Vec<u8>)>::new()));
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let reader = {
        let messages = Arc::clone(&messages);
        let logs = Arc::clone(&logs);
        LinkReader::new(
            path.clone(),
            move |input, bytes| messages.lock().unwrap().push((input, bytes.to_vec())),
            move |line| logs.lock().unwrap().push(line.to_string()),
            Duration::from_millis(settle_ms),
            local_off,
            cold,
        )
    };
    wait_open(&reader);
    let mut out = String::new();
    out.push_str(&pty.raw_line());
    let wrote = pty.drain();
    out.push_str(&format!("wrote {}\n", hex(&wrote)));
    pty.make_raw();
    sleep_ms(open_delay_ms);
    if let Some(first) = records.first() {
        pty.write_all(first);
    }
    sleep_ms(between_ms);
    if !records.is_empty() {
        for record in &records[1..] {
            pty.write_all(record);
        }
    }
    wait_quiet(&reader);
    let lines: Vec<String> = logs.lock().unwrap().clone();
    out.push_str(&format!("later {}\n", hex(&pty.drain())));
    pty.close();
    wait_quiet(&reader);
    let heard = messages.lock().unwrap().clone();
    for (input, bytes) in heard {
        out.push_str(&format!("message {input} {}\n", hex(&bytes)));
    }
    for line in lines {
        out.push_str(&format!("log {}\n", normalize(&line, &path)));
    }
    let s = reader.stats();
    out.push_str(&format!("counts {} {} {} {} {} {} {}\n", s.opened, s.frames, s.messages, s.stale, s.unknown, s.skipped, s.lost));
    drop(reader);
    out
}

fn readerx_differential(name: &str, settle_ms: u64, local_off: bool, cold: Option<u32>, open_delay_ms: u64, between_ms: u64, records: &[Vec<u8>]) -> String {
    let args = readerx_args(settle_ms, local_off, cold, open_delay_ms, between_ms);
    let expected = run_oracle(&args, &record_bytes(records));
    // The records are from before the start word was sent again: nothing may be written after the open here.
    let want = readerx_rust(settle_ms, local_off, cold, open_delay_ms, between_ms, records).replace("later \n", "");
    assert!(expected == want, "{name}:\n--- C++\n{expected}\n--- Rust\n{want}");
    expected
}

/// The C++ test's parser cases and the edges through the real reader on a pty: valid keys and MIDI
/// words, a bad code index, truncated and implausible frames, an absurd long length, long frames of
/// the lookahead and one byte past it, garbage resync, an empty record and the held notes ended when
/// the device ends.
#[test]
fn the_reader_routes_the_same_streams_as_the_cpp() {
    let mut garbage = vec![0u8; 40];
    garbage.extend_from_slice(&short_frame(6, 0x02, 0x60, &[0x88, 64, 0, 1]));
    let mut absurd = long_frame(0, 0);
    absurd[12..16].copy_from_slice(&[0xFF; 4]);
    let mut truncated = short_frame(6, 0x02, 0x60, &[0x88, 65, 0, 1]);
    truncated.truncate(6);
    let records = vec![
        key_frame(true, 60, 100, 3),
        key_frame(false, 60, 40, 3),
        short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 64, 127]),
        garbage,
        join(&[
            &short_frame(3, 0xA1, 0x61, &[0x0C, 0xC0, 5, 0]),
            &short_frame(3, 0xB2, 0x61, &[0x0D, 0xD0, 7, 0]),
            &short_frame(3, 0xC8, 0x61, &[0x08, 0x80, 66, 0]),
        ]),
        join(&[&truncated, &short_frame(6, 0x02, 0x60, &[0x87, 64, 0, 0])]),
        join(&[&absurd, &key_frame(false, 65, 0, 0)]),
        join(&[&long_frame(4096, 0x55), &key_frame(true, 65, 80, 0)]),
        join(&[&long_frame(4097, 0x66), &key_frame(false, 65, 30, 0)]),
        long_frame(0, 0),
        short_frame(5, 0x02, 0x60, &[1, 2]),
        short_frame(5, 0x02, 0x60, &[3, 4]),
        join(&[&short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 7, 99, 0, 0, 0, 0]), &key_frame(true, 67, 90, 0)]),
        Vec::new(),
        short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 64, 127]),
    ];
    let out = readerx_differential("the reader's streams", 0, false, None, 200, 0, &records);
    for line in [
        "raw 0 0\n",
        "wrote \n",
        "message 0 903c64\n",
        "message 0 803c28\n",
        "message 1 b0407f\n",
        "message 2 c005\n",
        "message 3 d007\n",
        "message 0 904150\n",
        "message 0 804300\n",
        "message 1 b04000\n",
        "log unknown frame: 0a 02 60 00 01 02 00 00 00 00 00 02\n",
        "log unknown frame: 0a 02 60 00 03 04 00 00 00 00 00 02\n",
    ] {
        assert!(out.contains(line), "the C++ reader did not produce {line:?}:\n{out}");
    }
    assert!(out.starts_with("raw 0 0\nwrote \n"), "the reader left the link raw and wrote nothing:\n{out}");
    assert!(out.ends_with("counts 1 23 15 0 2 86 3\n"), "the counts:\n{out}");
}

/// Empty input through both readers: no frames, no messages, no logs, still open and raw.
#[test]
fn the_reader_handles_empty_input_as_the_cpp() {
    let out = readerx_differential("empty input", 0, false, None, 200, 0, &[]);
    assert!(out.contains("raw 0 0\nwrote \n"), "the empty reader left the link raw:\n{out}");
    assert!(out.ends_with("counts 1 0 0 0 0 0 0\n"), "nothing read or routed:\n{out}");
}

/// A key queued before the settle window is dropped (counted stale and logged once); after the
/// window and a poll timeout, the next key and MIDI word are delivered, and the device's end ends
/// the held note and sustain.
#[test]
fn the_reader_settles_and_ends_held_notes_as_the_cpp() {
    let records = vec![
        join(&[&key_frame(true, 60, 100, 0), &short_frame(3, 0x02, 0x61, &[0x29, 0x90, 60, 100])]),
        join(&[&key_frame(true, 65, 80, 0), &short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 64, 127])]),
    ];
    let out = readerx_differential("the settle window", 300, false, None, 0, 400, &records);
    for line in
        ["message 0 904150\n", "message 1 b0407f\n", "message 0 804100\n", "message 1 b04000\n", "log dropped 1 MIDI messages queued before <pty> was opened\n"]
    {
        assert!(out.contains(line), "the C++ reader did not produce {line:?}:\n{out}");
    }
    assert!(out.ends_with("counts 1 4 4 1 0 0 0\n"), "the counts:\n{out}");
}

/// Local Switch off and a cold start's words: the panel's start word, Local Switch off, selector 2
/// with the value low byte first, then selector 3, exactly and once, with the C++'s log lines; the
/// link is read after them.
#[test]
fn the_reader_writes_local_off_and_cold_start_as_the_cpp() {
    let value = 0x0403_0201u32;
    let records = vec![key_frame(true, 60, 100, 0), key_frame(false, 60, 40, 0)];
    let out = readerx_differential("Local Switch off and cold start", 0, true, Some(value), 200, 0, &records);
    let wrote = format!("wrote {}{}{}{}\n", hex(&PANEL_START), hex(&LOCAL_OFF), hex(&linux_up(value)), hex(&SELECTOR3));
    for line in [
        wrote.as_str(),
        "log cold start: the panel's start word sent\n",
        "log Local Switch off sent\n",
        "log cold start: the sound engine told the Linux side is up (selector 2, value 67305985, then selector 3)\n",
        "message 0 903c64\n",
        "message 0 803c28\n",
    ] {
        assert!(out.contains(line), "the C++ reader did not produce {line:?}:\n{out}");
    }
    assert!(out.ends_with("counts 1 2 2 0 0 0 0\n"), "the counts:\n{out}");
}

/// A cold start without Local Switch off and with the zero value: the panel's start word, then
/// selector 2 with value 0 and selector 3, and no Local Switch frame.
#[test]
fn the_reader_writes_a_cold_start_without_local_off_as_the_cpp() {
    let records = vec![key_frame(true, 60, 100, 0), key_frame(false, 60, 40, 0)];
    let out = readerx_differential("cold start without Local Switch", 0, false, Some(0), 200, 0, &records);
    let wrote = format!("wrote {}{}{}\n", hex(&PANEL_START), hex(&linux_up(0)), hex(&SELECTOR3));
    for line in [
        wrote.as_str(),
        "log cold start: the panel's start word sent\n",
        "log cold start: the sound engine told the Linux side is up (selector 2, value 0, then selector 3)\n",
        "message 0 903c64\n",
    ] {
        assert!(out.contains(line), "the C++ reader did not produce {line:?}:\n{out}");
    }
    assert!(!out.contains("Local Switch"), "no Local Switch frame or log:\n{out}");
}

/// The panel's start word again after each wait, alone, while the link is read; no more after the
/// last. Without a cold start it is never written.
#[test]
fn a_cold_start_sends_the_panels_start_word_again() {
    let records = vec![key_frame(true, 60, 100, 0), key_frame(false, 60, 40, 0)];
    let out = readerx_rust(0, true, Some(1), 200, 7500, &records);
    assert!(out.contains(&format!("\nlater {}\n", hex(&PANEL_START.repeat(PANEL_START_WAITS.len())))), "the start word again:\n{out}");
    assert_eq!(out.matches("log cold start: the panel's start word sent again\n").count(), PANEL_START_WAITS.len(), "a line each:\n{out}");
    assert!(out.contains("message 0 903c64\nmessage 0 803c28\n"), "the keys are heard:\n{out}");
}

#[test]
fn a_warm_start_never_sends_the_panels_start_word() {
    let records = vec![key_frame(true, 60, 100, 0), key_frame(false, 60, 40, 0)];
    let out = readerx_rust(0, true, None, 200, 1500, &records);
    assert!(out.contains(&format!("wrote {}\nlater \n", hex(&LOCAL_OFF))), "Local Switch off and nothing else:\n{out}");
}

/// The Rust reader's own timing: the start word 1, 3 and 6 s after the open, a key heard at once
/// after each, and a prompt stop while one is still to come.
#[test]
fn the_start_word_again_blocks_neither_keys_nor_stopping() {
    let mut pty = Pty::open();
    let (heard, keys) = std::sync::mpsc::channel();
    let start = Instant::now();
    let reader = LinkReader::new(pty.path.clone(), move |_, bytes| heard.send(bytes.to_vec()).unwrap(), |_| {}, Duration::ZERO, false, Some(1));
    wait_open(&reader);
    pty.drain();
    pty.make_raw();
    let mut due = Duration::ZERO;
    for wait in PANEL_START_WAITS {
        due += wait;
        let mut got = Vec::new();
        while got.len() < PANEL_START.len() && start.elapsed() < due + Duration::from_secs(2) {
            sleep_ms(5);
            got.extend(pty.drain());
        }
        assert!(start.elapsed() >= due, "the start word came {:?} after the open, not {due:?}", start.elapsed());
        assert_eq!(hex(&got), hex(&PANEL_START), "the start word alone, {due:?} after the open");
        // A status frame after the key: the parser takes its place only once it sees the next header.
        pty.write_all(&join(&[&key_frame(true, 60, 100, 0), &long_frame(0, 0)]));
        assert_eq!(keys.recv_timeout(Duration::from_millis(500)), Ok(vec![0x90, 60, 100]), "a key is heard at once");
    }
    drop(reader);

    let reader = LinkReader::new(pty.path.clone(), |_, _| {}, |_| {}, Duration::ZERO, false, Some(1));
    wait_open(&reader);
    let stopping = Instant::now();
    drop(reader);
    assert!(stopping.elapsed() < Duration::from_millis(300), "stopping took {:?}", stopping.elapsed());
}

/// Local Switch off alone: one write, its log line, and nothing else.
#[test]
fn the_reader_writes_local_off_alone_as_the_cpp() {
    let out = readerx_differential("Local Switch off alone", 0, true, None, 200, 0, &[]);
    for line in [format!("wrote {}\n", hex(&LOCAL_OFF)).as_str(), "log Local Switch off sent\n"] {
        assert!(out.contains(line), "the C++ reader did not produce {line:?}:\n{out}");
    }
    assert!(out.ends_with("counts 1 0 0 0 0 0 0\n"), "the counts:\n{out}");
}

/// What the Rust reader prints for `readerfail` on `path`.
fn readerfail_rust(path: &str) -> String {
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let stats;
    {
        let logs = Arc::clone(&logs);
        let reader = LinkReader::new(path.to_string(), |_, _| {}, move |line| logs.lock().unwrap().push(line.to_string()), Duration::ZERO, true, Some(7));
        sleep_ms(300);
        stats = reader.stats();
    }
    let mut out = String::new();
    for line in logs.lock().unwrap().iter() {
        out.push_str(&format!("log {line}\n"));
    }
    out.push_str(&format!("counts {}\n", stats.opened));
    out
}

fn temp_path(label: &str) -> PathBuf {
    recorded::folder(&format!("bmc-reader-{label}"))
}

/// A path that cannot be opened and a plain file that cannot be made raw: the C++'s log line, once,
/// no Local Switch or cold-start bytes written, and nothing opened.
#[test]
fn the_reader_logs_open_and_raw_failures_as_the_cpp() {
    let missing = temp_path("missing");
    let _ = std::fs::remove_file(&missing);
    let missing_text = missing.to_string_lossy().into_owned();
    let expected = run_oracle(&["readerfail".into(), missing_text.clone()], &[]);
    let want = readerfail_rust(&missing_text);
    assert!(expected == want, "a missing device:\n--- C++\n{expected}\n--- Rust\n{want}");
    assert!(expected.contains("log cannot open "), "the missing device is logged:\n{expected}");
    assert!(expected.ends_with("counts 0\n"), "nothing opened:\n{expected}");

    let plain = temp_path("plain");
    std::fs::write(&plain, b"").expect("creates a plain file");
    let plain_text = plain.to_string_lossy().into_owned();
    let expected = run_oracle(&["readerfail".into(), plain_text.clone()], &[]);
    let want = readerfail_rust(&plain_text);
    let contents = std::fs::read(&plain).expect("reads the plain file");
    let _ = std::fs::remove_file(&plain);
    assert!(expected == want, "a device not made raw:\n--- C++\n{expected}\n--- Rust\n{want}");
    assert!(expected.contains("cannot be made raw with echo off; not reading it, so nothing read is sent back"), "the raw failure is logged:\n{expected}");
    assert!(expected.ends_with("counts 0\n"), "nothing opened:\n{expected}");
    assert!(contents.is_empty(), "the plain file received nothing: {}", hex(&contents));
}

/// `send` through the open reader writes one whole frame to the device, as the C++ does.
#[test]
fn the_reader_sends_the_same_frame_as_the_cpp() {
    let frame = lamp(55, 150);
    let expected = run_oracle(&["readersend".into()], &record_bytes(&[frame.to_vec()]));
    let mut pty = Pty::open();
    let reader = LinkReader::new(pty.path.clone(), |_, _| {}, |_| {}, Duration::ZERO, false, None);
    wait_open(&reader);
    pty.make_raw();
    let ok = reader.send(&frame);
    let mut out = format!("ok {}\n", i32::from(ok));
    let mut got = Vec::new();
    let until = Instant::now() + Duration::from_secs(1);
    while got.len() < frame.len() && Instant::now() < until {
        got.extend_from_slice(&pty.drain());
        if got.len() < frame.len() {
            sleep_ms(5);
        }
    }
    out.push_str(&format!("sent {}\n", hex(&got)));
    drop(reader);
    pty.close();
    assert!(expected == out, "send:\n--- C++\n{expected}\n--- Rust\n{out}");
    assert_eq!(expected, format!("ok 1\nsent {}\n", hex(&frame)), "the frame reached the device whole");
}

/// A frame the device takes only a part of is finished before anything else is written (#888), with no other send to push it;
/// one refused leaves nothing on the link.
#[test]
fn a_frame_cut_short_is_finished_before_the_next() {
    let mut pty = Pty::open();
    let reader = LinkReader::new(pty.path.clone(), |_, _| {}, |_| {}, Duration::ZERO, false, None);
    wait_open(&reader);
    pty.make_raw();
    let long: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect(); // more than the link holds
    assert!(reader.send(&long), "begun: the rest follows");
    let mut wanted = long.clone();
    let mut got = Vec::new();
    let until = Instant::now() + Duration::from_secs(60);
    for number in 0.. {
        assert!(Instant::now() < until, "{} of {} bytes came", got.len(), wanted.len());
        if number < 200 {
            if reader.send(&lamp(number, 150)) {
                wanted.extend(lamp(number, 150));
            }
        } else if got.len() >= wanted.len() {
            break;
        }
        got.extend(pty.drain());
        sleep_ms(1);
    }
    assert!(wanted.len() > long.len(), "a lamp sent after it");
    assert!(got == wanted, "whole frames, in order");
}

/// `send` before the device is open returns false, as the C++ does.
#[test]
fn the_reader_send_fails_before_open_as_the_cpp() {
    let missing = temp_path("send-missing");
    let _ = std::fs::remove_file(&missing);
    let missing_text = missing.to_string_lossy().into_owned();
    let frame = lamp(1, 150);
    let expected = run_oracle(&["readersendfail".into(), missing_text.clone()], &record_bytes(&[frame.to_vec()]));
    let reader = LinkReader::new(missing_text, |_, _| {}, |_| {}, Duration::ZERO, false, None);
    let ok = reader.send(&frame);
    let out = format!("ok {}\n", i32::from(ok));
    drop(reader);
    assert!(expected == out, "send before open:\n--- C++\n{expected}\n--- Rust\n{out}");
    assert_eq!(expected, "ok 0\n", "the C++ send failed before open");
}

/// The Rust reader stops promptly while it is in its one-second reconnect pause, as the C++ does.
#[test]
fn the_reader_stops_promptly_in_its_pause() {
    let mut pty = Pty::open();
    let reader = LinkReader::new(pty.path.clone(), |_, _| {}, |_| {}, Duration::ZERO, false, None);
    wait_open(&reader);
    pty.close();
    // The device ended: the reader closes it and pauses a second before opening it again.
    sleep_ms(50);
    let started = Instant::now();
    drop(reader);
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(300), "stopping took {elapsed:?}, not woken from its pause");
}

/// CPU seconds this process has used.
fn cpu_seconds() -> f64 {
    #[repr(C)]
    struct Usage {
        user: [i64; 2],
        system: [i64; 2],
        rest: [i64; 14],
    }
    extern "C" {
        fn getrusage(who: i32, usage: *mut Usage) -> i32;
    }
    let mut usage = Usage { user: [0; 2], system: [0; 2], rest: [0; 14] };
    assert_eq!(unsafe { getrusage(0, &mut usage) }, 0, "getrusage");
    let seconds = |t: [i64; 2]| t[0] as f64 + t[1] as f64 / 1e6;
    seconds(usage.user) + seconds(usage.system)
}

/// The reader does not spin while the device is gone (the C++ test's CPU check). It is measured in a process of its own, as
/// the other tests' threads would count in this one's CPU.
#[test]
fn the_reader_does_not_spin_while_the_device_is_gone() {
    if std::env::var_os("OSCAIRN_NO_SPIN_CHILD").is_none() {
        let me = std::env::current_exe().expect("this test program");
        let out = Command::new(me)
            .args(["--exact", "the_reader_does_not_spin_while_the_device_is_gone", "--nocapture"])
            .env("OSCAIRN_NO_SPIN_CHILD", "1")
            .output()
            .expect("runs itself");
        assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        return;
    }
    let mut pty = Pty::open();
    let reader = LinkReader::new(pty.path.clone(), |_, _| {}, |_| {}, Duration::ZERO, false, None);
    wait_open(&reader);
    pty.close();
    sleep_ms(100);
    let before = cpu_seconds();
    sleep_ms(1500);
    let used = cpu_seconds() - before;
    assert!(used < 0.2, "the reader used {used} s of CPU in 1.5 s with the device gone");
    drop(reader);
}

/// The panel's lamps over the keyboard's link, as an engine host opens both: the cases of
/// tests/panel_lamp_test.cpp, and a call for more changes than a second allows, refused whole.
#[test]
fn the_panels_lamps_go_over_the_opened_keyboard() {
    let mut pty = Pty::open();
    pty.make_raw();
    let keyboard = Arc::new(open_keyboard(&pty.path, |_, _| {}, false));
    wait_open(&keyboard);
    let map = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../panels/fantom-07.json");
    let mut set = panel_lamps(&map, Arc::clone(&keyboard)).expect("the shipped map");
    let button = |on, level| LampSet { control: "button:1".into(), on, level, ..Default::default() };
    let pad = LampSet { control: "pad:1".into(), color: Some([10, 20, 30]), ..Default::default() };
    let nope = LampSet { control: "nope".into(), on: true, ..Default::default() };
    let too_many: Vec<LampSet> = (0..201).map(|n| LampSet { number: Some(n), level: Some(99), ..Default::default() }).collect();
    let cases: [(Vec<LampSet>, LampsSet, Vec<u8>); 7] = [
        (vec![button(true, None)], Ok((1, vec![])), lamp(82, 150).to_vec()),
        (vec![button(false, None)], Ok((1, vec![])), lamp(82, 0).to_vec()),
        (vec![button(false, Some(60))], Ok((1, vec![])), lamp(82, 60).to_vec()),
        (vec![button(false, Some(60))], Ok((0, vec![])), vec![]),
        (vec![pad.clone()], Ok((3, vec![])), [lamp(84, 10), lamp(100, 20), lamp(116, 30)].concat()),
        (vec![nope], Ok((0, vec!["nope".into()])), vec![]),
        (too_many, Err("Too many lamp changes at once; none set".into()), vec![]),
    ];
    for (lamps, answer, frames) in cases {
        assert_eq!(set(&lamps), answer, "{:?}", lamps.first());
        assert_eq!(hex(&pty.drain()), hex(&frames), "{:?}", lamps.first());
    }
    assert!(panel_lamps(&PathBuf::from("/no/such/map"), keyboard).is_err());
}

/// The link drops with a lamp lit and another changed while it is down: once it is open again, a call that names none (the
/// host's tick) sends both as they are wanted now, and the next sends nothing.
#[test]
fn the_lamps_are_sent_again_when_the_link_reopens() {
    let mut first = Pty::open();
    first.make_raw();
    let mut second = Pty::open();
    second.make_raw();
    let path = temp_path("lamps-link"); // the device's name, which stays while the pty behind it changes
    let _ = std::fs::remove_file(&path);
    std::os::unix::fs::symlink(&first.path, &path).expect("links the first pty");
    let keyboard = Arc::new(open_keyboard(path.to_str().expect("UTF-8"), |_, _| {}, false));
    wait_open(&keyboard);
    let map = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../panels/fantom-07.json");
    let mut set = panel_lamps(&map, Arc::clone(&keyboard)).expect("the shipped map");
    let number = |number, level| LampSet { number: Some(number), level: Some(level), ..Default::default() };
    assert_eq!(set(&[number(82, 150), number(84, 10)]), Ok((2, vec![])));
    assert_eq!(hex(&first.drain()), hex(&[lamp(82, 150), lamp(84, 10)].concat()));

    std::fs::remove_file(&path).expect("unlinks the first pty");
    first.close();
    let until = Instant::now() + Duration::from_secs(5);
    while keyboard.send(&[]) && Instant::now() < until {
        sleep_ms(5); // the reader has not yet seen the end
    }
    assert_eq!(set(&[number(82, 0)]), Ok((0, vec![])), "nothing is written while the link is down");
    assert_eq!(set(&[]), Ok((0, vec![])));

    std::os::unix::fs::symlink(&second.path, &path).expect("links the second pty");
    while keyboard.stats().opened < 2 && Instant::now() < until {
        sleep_ms(5);
    }
    assert_eq!(set(&[]), Ok((0, vec![])), "those sent again are not the call's");
    assert_eq!(hex(&second.drain()), hex(&[lamp(82, 0), lamp(84, 10)].concat()));
    assert_eq!(set(&[]), Ok((0, vec![])));
    assert_eq!(hex(&second.drain()), "", "sent once");
    drop(set);
    drop(keyboard);
    let _ = std::fs::remove_file(&path);
}

/// Every lamp sent again leaves room for what a screen asks at that moment, and the rest follow as the seconds allow.
#[test]
fn lamps_sent_again_leave_room_for_a_call() {
    let sent = std::cell::RefCell::new(Vec::new());
    let mut lamps = Lamps::new(
        |frame: &[u8; 12]| {
            sent.borrow_mut().push(*frame);
            true
        },
        200.0,
    );
    let all: Vec<(u16, u8)> = (0..150).map(|n| (n, 90)).collect();
    assert_eq!(lamps.set(&all, 0.0), 150);
    lamps.forget();
    sent.borrow_mut().clear();
    assert_eq!(lamps.set(&[], 1.0), 0);
    let first = sent.borrow().len();
    assert!((100..=101).contains(&first), "half the bucket: {first}");
    let screen: Vec<(u16, u8)> = (200..290).map(|n| (n, 90)).collect();
    assert_eq!(lamps.set(&screen, 1.0), 90, "a screen's call is not refused");
    for tick in 1..=200 {
        lamps.set(&[], 1.0 + f64::from(tick) * 0.005);
    }
    let sent = sent.borrow();
    let mut again: Vec<_> = sent.iter().collect();
    again.sort();
    again.dedup();
    assert_eq!((sent.len(), again.len()), (240, 240), "each once, within a second");
}
