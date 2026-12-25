// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The FANTOM-0's message link reader (BmcLink.h's `BmcLinkReader`, BmcLink.cpp's constructor,
// destructor, `stats`, `send`, `pause`, `open` and `run`), ported from
// devices/roland-fantom0/src/BmcLink.cpp, since deleted; tests/reader.rs holds it, on a pty, to
// the C++'s recorded answers.
//
// The parser, routing and release are the Rust `Parser` and `LinkRouter` above; this is the OS side:
// the reader thread, open/raw setup, Local Switch and cold-start writes, the settle window, the
// reconnect pause and `send`. The parser still allocates nothing; the routing and log lines are the
// control thread's, as in the C++.

use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{Frame, LinkRouter, Parser, LOCAL_OFF, PANEL_START, PANEL_START_WAITS, SELECTOR3};

mod sys {
    use std::os::raw::{c_char, c_int, c_ulong, c_void};

    // The layouts and constants the C++ <termios.h>, <fcntl.h>, <poll.h> and <sys/ioctl.h> give on
    // Linux (glibc) and macOS: verified against the headers (sizeof termios 60 on Linux, 72 on
    // macOS; offsets and flag values printed by the same headers' macros).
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
        pub const O_CLOEXEC: c_int = 0x80000;
        pub const TCSANOW: c_int = 0;
        pub const FIONREAD: c_ulong = 0x541b;
        pub const POLLIN: i16 = 0x1;
        pub const ECHO: Flag = 0x8;
        pub const ECHOE: Flag = 0x10;
        pub const ECHOK: Flag = 0x20;
        pub const ECHONL: Flag = 0x40;
        pub const ICANON: Flag = 0x2;
        pub const ISIG: Flag = 0x1;
        pub const IEXTEN: Flag = 0x8000;
        pub const IXON: Flag = 0x400;
        pub const IXOFF: Flag = 0x1000;
        pub const IXANY: Flag = 0x800;
        pub type Nfds = c_ulong;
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
        pub const O_CLOEXEC: c_int = 0x1000000;
        pub const TCSANOW: c_int = 0;
        pub const FIONREAD: c_ulong = 0x4004667f;
        pub const POLLIN: i16 = 0x1;
        pub const ECHO: Flag = 0x8;
        pub const ECHOE: Flag = 0x2;
        pub const ECHOK: Flag = 0x4;
        pub const ECHONL: Flag = 0x10;
        pub const ICANON: Flag = 0x100;
        pub const ISIG: Flag = 0x80;
        pub const IEXTEN: Flag = 0x400;
        pub const IXON: Flag = 0x200;
        pub const IXOFF: Flag = 0x400;
        pub const IXANY: Flag = 0x800;
        pub type Nfds = u32;
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos", target_os = "ios")))]
    compile_error!("the FANTOM-0 link reader's termios layout is only defined for Linux and macOS");

    pub use platform::*;

    #[repr(C)]
    pub struct PollFd {
        pub fd: c_int,
        pub events: i16,
        pub revents: i16,
    }

    extern "C" {
        pub fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
        pub fn close(fd: c_int) -> c_int;
        pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        pub fn poll(fds: *mut PollFd, nfds: Nfds, timeout: c_int) -> c_int;
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        pub fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
        pub fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
        pub fn cfmakeraw(termios_p: *mut Termios);
        pub fn strerror(errnum: c_int) -> *const c_char;
    }
}

use sys::*;

/// The reader's counts (BmcLink.h's `BmcLinkReader::Stats`): opens, the parser's frames and its
/// bytes outside a frame and places lost, and the routed messages, stale drops and unknown frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkReaderStats {
    pub opened: u64,
    pub frames: u64,
    pub messages: u64,
    pub stale: u64,
    pub unknown: u64,
    pub skipped: u64,
    pub lost: u64,
}

struct Shared {
    stop: AtomicBool,
    pause_lock: Mutex<()>,
    stopped: Condvar,
    write: Mutex<Writer>,
    opened: AtomicU64,
    frames: AtomicU64,
    messages: AtomicU64,
    stale: AtomicU64,
    unknown: AtomicU64,
    skipped: AtomicU64,
    lost: AtomicU64,
}

impl Shared {
    fn new() -> Self {
        Shared {
            stop: AtomicBool::new(false),
            pause_lock: Mutex::new(()),
            stopped: Condvar::new(),
            write: Mutex::new(Writer::new(-1)),
            opened: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            messages: AtomicU64::new(0),
            stale: AtomicU64::new(0),
            unknown: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            lost: AtomicU64::new(0),
        }
    }
}

/// The FANTOM-0's message link reader (BmcLink.h's `BmcLinkReader`): opens `path` read-write,
/// makes it raw with echo and flow control off (checked by reading the settings back), writes
/// Local Switch off once with `local_off`, and with `cold` writes the panel's start word before it
/// and selector 2 with `cold`'s value then selector 3 right after, and the start word again after
/// each of `PANEL_START_WAITS`; reads frames on a thread of its
/// own, routing them through the parser and `LinkRouter`; drops MIDI words in the first `settle`
/// after an open and until the device has nothing more waiting (counted stale, logged once); ends
/// held notes and sustain when the device fails or ends; and opens a failed or ended device again
/// a second later. `send` writes one whole frame under the lock the reader also holds while it
/// changes the device.
pub struct LinkReader {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl LinkReader {
    /// Starts the reader thread (BmcLink.cpp's `BmcLinkReader` constructor and `run`). `message`
    /// is called on the reader thread for each MIDI message by input (an index into `SOURCES`);
    /// `log` receives the C++'s log lines on that thread.
    pub fn new<M, L>(path: impl Into<String>, message: M, log: L, settle: Duration, local_off: bool, cold: Option<u32>) -> Self
    where
        M: FnMut(usize, &[u8]) + Send + 'static,
        L: FnMut(&str) + Send + 'static,
    {
        let shared = Arc::new(Shared::new());
        let thread_shared = Arc::clone(&shared);
        let path = path.into();
        let thread = thread::spawn(move || run(path, message, log, settle, local_off, cold, thread_shared));
        LinkReader { shared, thread: Some(thread) }
    }

    /// The counts (BmcLink.cpp's `BmcLinkReader::stats`).
    pub fn stats(&self) -> LinkReaderStats {
        LinkReaderStats {
            opened: self.shared.opened.load(Ordering::SeqCst),
            frames: self.shared.frames.load(Ordering::SeqCst),
            messages: self.shared.messages.load(Ordering::SeqCst),
            stale: self.shared.stale.load(Ordering::SeqCst),
            unknown: self.shared.unknown.load(Ordering::SeqCst),
            skipped: self.shared.skipped.load(Ordering::SeqCst),
            lost: self.shared.lost.load(Ordering::SeqCst),
        }
    }

    /// One whole frame to the device (BmcLink.cpp's `BmcLinkReader::send`): false when the device is not
    /// open or takes nothing now. What it takes only a part of counts as sent: the rest goes before
    /// anything else, at the latest within the reader's next wait. Takes the write lock, as the C++ does.
    pub fn send(&self, frame: &[u8]) -> bool {
        lock(&self.shared.write).put(frame).is_ok()
    }
}

impl Drop for LinkReader {
    fn drop(&mut self) {
        {
            let _guard = lock(&self.shared.pause_lock);
            self.shared.stop.store(true, Ordering::SeqCst);
        }
        self.shared.stopped.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let mut writer = lock(&self.shared.write);
        if writer.fd >= 0 {
            let _ = writer.flush(); // else the next to open the link writes into the middle of a frame
            unsafe { close(writer.fd) };
            *writer = Writer::new(-1);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn strerror(err: i32) -> String {
    unsafe {
        let text = strerror_raw(err);
        if text.is_null() {
            format!("Unknown error {err}")
        } else {
            CStr::from_ptr(text).to_string_lossy().into_owned()
        }
    }
}

fn strerror_raw(err: i32) -> *const std::os::raw::c_char {
    unsafe { sys::strerror(err) }
}

fn is_interrupted(err: i32) -> bool {
    std::io::Error::from_raw_os_error(err).kind() == std::io::ErrorKind::Interrupted
}

fn is_would_block_or_interrupted(err: i32) -> bool {
    let kind = std::io::Error::from_raw_os_error(err).kind();
    kind == std::io::ErrorKind::WouldBlock || kind == std::io::ErrorKind::Interrupted
}

/// BmcLink.cpp's `BmcLinkReader::pause`: a second, or until stopped; false when stopped.
fn pause(shared: &Shared) -> bool {
    let guard = lock(&shared.pause_lock);
    let _ = shared.stopped.wait_timeout_while(guard, Duration::from_secs(1), |_| !shared.stop.load(Ordering::SeqCst));
    !shared.stop.load(Ordering::SeqCst)
}

/// The link's writing side: the device (-1: not open) and the rest of a frame it took only a part of.
struct Writer {
    fd: i32,
    rest: Vec<u8>, // less than one frame: nothing is begun before it has gone
}

impl Writer {
    fn new(fd: i32) -> Self {
        Writer { fd, rest: Vec::new() }
    }

    /// The part of `bytes` the device took, or the errno.
    fn write(&self, bytes: &[u8]) -> Result<usize, i32> {
        let n = unsafe { write(self.fd, bytes.as_ptr() as *const std::os::raw::c_void, bytes.len()) };
        usize::try_from(n).map_err(|_| errno())
    }

    /// The rest of a frame begun written, as far as the device takes it: whether all of it has gone.
    fn flush(&mut self) -> Result<bool, i32> {
        if !self.rest.is_empty() {
            let n = self.write(&self.rest)?;
            self.rest.drain(..n);
        }
        Ok(self.rest.is_empty())
    }

    /// A whole frame, or an errno and none of it.
    fn put(&mut self, frame: &[u8]) -> Result<(), i32> {
        const EAGAIN: i32 = if cfg!(any(target_os = "macos", target_os = "ios")) { 35 } else { 11 };
        if !self.flush()? {
            return Err(EAGAIN);
        }
        let n = self.write(frame)?;
        self.rest.extend_from_slice(&frame[n..]);
        Ok(())
    }
}

/// The raw-mode settings BmcLink.cpp clears and checks back (the ECHO/ICANON group and flow control).
fn raw_clear_mask() -> Flag {
    ECHO | ECHOE | ECHOK | ECHONL | ICANON | ISIG | IEXTEN
}
fn raw_check_mask() -> Flag {
    ECHO | ECHOE | ECHOK | ECHONL | ICANON
}
fn flow_clear_mask() -> Flag {
    IXON | IXOFF | IXANY
}

/// Writes the panel's start word and logs `sent`, or why not.
fn panel_start(put: Result<(), i32>, sent: &str, log: &mut impl FnMut(&str)) {
    match put {
        Ok(()) => log(sent),
        Err(e) => log(&format!("cold start: the panel's start word not sent: {}", strerror(e))),
    }
}

/// BmcLink.cpp's `BmcLinkReader::open`: false when the device could not be opened or made raw
/// with echo off; `fd` stays -1. The device is not changed when it is not raw.
fn open_device(path: &str, report: bool, log: &mut impl FnMut(&str), local_off: &mut bool, cold: &mut Option<u32>, shared: &Shared) -> i32 {
    let bytes = path.as_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let cpath = match CString::new(&bytes[..end]) {
        Ok(path) => path,
        Err(_) => return -1,
    };
    let fd = unsafe { open(cpath.as_ptr(), O_RDWR | O_NOCTTY | O_NONBLOCK | O_CLOEXEC) };
    if fd < 0 {
        let err = errno();
        if report {
            log(&format!("cannot open {path}: {}", strerror(err)));
        }
        return -1;
    }
    // Echo off before any read: with it on, the tty layer would send each byte received back to
    // the sound chips.
    let mut t: Termios = unsafe { std::mem::zeroed() };
    let mut raw = unsafe { tcgetattr(fd, &mut t) } == 0;
    if raw {
        unsafe { cfmakeraw(&mut t) };
        t.c_lflag &= !raw_clear_mask();
        t.c_iflag &= !flow_clear_mask();
        let mut back: Termios = unsafe { std::mem::zeroed() };
        raw = unsafe { tcsetattr(fd, TCSANOW, &t) } == 0
            && unsafe { tcgetattr(fd, &mut back) } == 0
            && (back.c_lflag & raw_check_mask()) == 0
            && (back.c_iflag & flow_clear_mask()) == 0;
    }
    if !raw {
        if report {
            log(&format!("{path} cannot be made raw with echo off; not reading it, so nothing read is sent back"));
        }
        unsafe { close(fd) };
        return -1;
    }
    let mut writer = Writer::new(fd);
    if cold.is_some() {
        panel_start(writer.put(&PANEL_START), "cold start: the panel's start word sent", log);
    }
    if *local_off {
        *local_off = false;
        match writer.put(&LOCAL_OFF) {
            Ok(()) => log("Local Switch off sent"),
            Err(e) => log(&format!("Local Switch off not sent: {}", strerror(e))),
        }
    }
    if let Some(value) = *cold {
        let up = crate::linux_up(value);
        let value_text = value.to_string();
        *cold = None;
        match writer.put(&up).and_then(|()| writer.put(&SELECTOR3)) {
            Ok(()) => log(&format!("cold start: the sound engine told the Linux side is up (selector 2, value {value_text}, then selector 3)")),
            Err(e) => log(&format!("cold start: the Linux side's start not sent: {}", strerror(e))),
        }
    }
    *lock(&shared.write) = writer;
    fd
}

fn sync_stats(router: &LinkRouter, shared: &Shared) {
    let s = router.stats();
    shared.messages.store(s.messages, Ordering::SeqCst);
    shared.stale.store(s.stale, Ordering::SeqCst);
    shared.unknown.store(s.unknown, Ordering::SeqCst);
}

/// BmcLink.cpp's `BmcLinkReader::run`: open, poll and read until stopped, reconnecting a second
/// after a failure or end.
fn run<M, L>(path: String, mut message: M, mut log: L, settle: Duration, mut local_off: bool, mut cold: Option<u32>, shared: Arc<Shared>)
where
    M: FnMut(usize, &[u8]),
    L: FnMut(&str),
{
    let mut fd = -1;
    let mut reported = false; // a failure to open, once until it opens
    let mut parser = Parser::new();
    let mut router = LinkRouter::new();
    let mut settling = false;
    let mut drained = false;
    let mut opened_at = Instant::now();
    let mut stale_since_open = 0u64;
    let clock_origin = Instant::now();
    let mut buffer = [0u8; 4096];
    let mut resend_waits = PANEL_START_WAITS.iter();
    let mut resend_at: Option<Instant> = None; // the panel's start word again; only after a cold start
    while !shared.stop.load(Ordering::SeqCst) {
        if fd < 0 {
            let starting_cold = cold.is_some();
            let opened = open_device(&path, !reported, &mut log, &mut local_off, &mut cold, &shared);
            if opened < 0 {
                reported = true;
                if !pause(&shared) {
                    return;
                }
                continue;
            }
            fd = opened;
            reported = false;
            if starting_cold {
                resend_at = resend_waits.next().map(|&wait| Instant::now() + wait);
            }
            parser.reset();
            settling = true;
            drained = false;
            opened_at = Instant::now();
            stale_since_open = 0;
            shared.opened.fetch_add(1, Ordering::SeqCst);
        }
        if resend_at.is_some_and(|at| Instant::now() >= at) {
            let put = lock(&shared.write).put(&PANEL_START);
            panel_start(put, "cold start: the panel's start word sent again", &mut log);
            resend_at = resend_waits.next().map(|&wait| Instant::now() + wait);
        }
        let _ = lock(&shared.write).flush(); // a link that fails is found by the read
        let mut p = PollFd { fd, events: POLLIN, revents: 0 };
        let ready = unsafe { poll(&mut p, 1, 100) }; // the timeout bounds how long stopping waits
        let poll_err = if ready < 0 { errno() } else { 0 };
        if ready == 0 {
            drained = true;
            continue;
        }
        if ready < 0 && is_interrupted(poll_err) {
            continue;
        }
        let (n, err) = if ready > 0 {
            let n = unsafe { read(fd, buffer.as_mut_ptr() as *mut std::os::raw::c_void, buffer.len()) };
            if n < 0 {
                (n, errno())
            } else {
                (n, 0)
            }
        } else {
            (-1, poll_err)
        };
        if n > 0 {
            // Settled: the window has passed and the last read left nothing waiting, so these
            // bytes are new.
            if settling && drained && opened_at.elapsed() >= settle {
                settling = false;
                if stale_since_open != 0 {
                    log(&format!("dropped {stale_since_open} MIDI messages queued before {path} was opened"));
                }
            }
            parser.feed(&buffer[..n as usize], |f: &Frame| {
                let before_stale = router.stats().stale;
                let mut deliver = |input: usize, bytes: &[u8]| {
                    shared.messages.fetch_add(1, Ordering::SeqCst);
                    message(input, bytes);
                };
                router.frame_logged(f, settling, clock_origin.elapsed(), &mut deliver, |line| log(line));
                let after = router.stats();
                if after.stale > before_stale {
                    stale_since_open += after.stale - before_stale;
                }
                sync_stats(&router, &shared);
            });
            let s = parser.stats();
            shared.frames.store(s.frames, Ordering::SeqCst);
            shared.skipped.store(s.skipped, Ordering::SeqCst);
            shared.lost.store(s.lost, Ordering::SeqCst);
            let mut waiting: std::os::raw::c_int = 0;
            drained = unsafe { ioctl(fd, FIONREAD, &mut waiting) } == 0 && waiting == 0;
            continue;
        }
        if n < 0 && is_would_block_or_interrupted(err) {
            continue;
        }
        if n == 0 {
            log(&format!("{path} ended; opening it again"));
        } else {
            log(&format!("{path}: {}; opening it again", strerror(err)));
        }
        {
            let mut current = lock(&shared.write);
            unsafe { close(fd) };
            *current = Writer::new(-1);
        }
        fd = -1;
        let mut deliver = |input: usize, bytes: &[u8]| {
            shared.messages.fetch_add(1, Ordering::SeqCst);
            message(input, bytes);
        };
        router.release(&mut deliver);
        sync_stats(&router, &shared);
        if !pause(&shared) {
            return;
        }
    }
}
