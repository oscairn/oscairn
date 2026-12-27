// SPDX-License-Identifier: AGPL-3.0-or-later
//!
//! The FANTOM-0's panel reader and holder (panel_reader.h), ported from
//! devices/roland-fantom0/src/panel_reader.cpp, since deleted; the engine and the tools (src/bin) run this
//! one, and tests/panel_reader.rs holds every output to the C++'s recorded answers.
//!
//! The panel map, decoder, turn acceleration and byte stream are the Rust ports already in this
//! crate (lib.rs and panel_stream.rs); this module is the rest of panel_reader.cpp: the holder's
//! socket and its takeover guard, the reader's thread and its reattach lifecycle, and the holder
//! loop itself. The socket, signal and poll glue is Unix (Linux on the unit, macOS for the tests);
//! the pure message logic is all in `PanelStream`.

use std::ffi::{CStr, CString};
use std::os::raw::{c_int, c_short, c_uint, c_void};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::RawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::{PanelEvent, PanelMap, PanelStream, StreamStats};

/// The panel holder's socket on the unit (panel_reader.h's `panelHolderSocket`).
pub const PANEL_HOLDER_SOCKET: &str = "@oscairn-panel";

#[cfg(target_os = "linux")]
mod sys
{
    use std::os::raw::{c_int, c_long, c_short, c_ulong};
    pub type SigSet = [u8; 128];
    pub const SIGIO: c_int = 29;
    pub const SIGPIPE: c_int = 13;
    pub const SIG_SETMASK: c_int = 2;
    pub const F_SETOWN: c_int = 8;
    pub const O_NONBLOCK: c_int = 0o4000;
    pub const O_ASYNC: c_int = 0o20000;
    pub const O_CLOEXEC: c_int = 0o2000000;
    pub const O_NOCTTY: c_int = 0o400;
    pub const EINVAL: c_int = 22;
    pub const ENAMETOOLONG: c_int = 36;
    pub const EADDRINUSE: c_int = 98;
    pub const EFAULT: c_int = 14;
    pub const EBUSY: c_int = 16;
    pub const EAGAIN: c_int = 11;
    pub const EWOULDBLOCK: c_int = 11;
    pub const EINTR: c_int = 4;
    pub const SUN_PATH: usize = 108;
    pub const AF_UNIX: c_int = 1;
    pub const SOCK_STREAM: c_int = 1;
    pub const SIG_IGN: usize = 1;
    pub const POLLIN: c_short = 1;
    pub const SOL_SOCKET: c_int = 1;
    pub const MSG_CTRUNC: c_int = 8;
    pub type Nfds = c_ulong;
    /// msghdr's msg_iovlen, then msg_controllen and cmsghdr's cmsg_len.
    pub type IovLen = usize;
    pub type ControlLen = usize;

    #[repr(C)]
    pub struct SigAction
    {
        pub handler: usize,
        pub mask: SigSet,
        pub flags: c_int,
        pub restorer: usize,
    }

    #[repr(C)]
    pub struct SockAddrUn
    {
        pub family: u16,
        pub path: [u8; 108],
    }

    pub const CLOCK_MONOTONIC: c_int = 1;
    #[repr(C)]
    pub struct Timespec
    {
        pub tv_sec: i64,
        pub tv_nsec: c_long,
    }
}

#[cfg(target_os = "macos")]
mod sys
{
    use std::os::raw::{c_int, c_short, c_uint};
    pub type SigSet = u32;
    pub const SIGIO: c_int = 23;
    pub const SIGPIPE: c_int = 13;
    pub const SIG_SETMASK: c_int = 3;
    pub const F_SETOWN: c_int = 6;
    pub const O_NONBLOCK: c_int = 4;
    pub const O_ASYNC: c_int = 64;
    pub const O_CLOEXEC: c_int = 16777216;
    pub const O_NOCTTY: c_int = 131072;
    pub const EINVAL: c_int = 22;
    pub const ENAMETOOLONG: c_int = 63;
    pub const EADDRINUSE: c_int = 48;
    pub const EFAULT: c_int = 14;
    pub const EBUSY: c_int = 16;
    pub const EAGAIN: c_int = 35;
    pub const EWOULDBLOCK: c_int = 35;
    pub const EINTR: c_int = 4;
    pub const SUN_PATH: usize = 104;
    pub const AF_UNIX: c_int = 1;
    pub const SOCK_STREAM: c_int = 1;
    pub const SIG_IGN: usize = 1;
    pub const POLLIN: c_short = 1;
    pub const SOL_SOCKET: c_int = 0xffff;
    pub const MSG_CTRUNC: c_int = 0x20;
    pub type Nfds = c_uint;
    pub type IovLen = c_int;
    pub type ControlLen = c_uint;

    #[repr(C)]
    pub struct SigAction
    {
        pub handler: usize,
        pub mask: SigSet,
        pub flags: c_int,
    }

    #[repr(C)]
    pub struct SockAddrUn
    {
        pub len: u8,
        pub family: u8,
        pub path: [u8; 104],
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("panel_reader's Unix glue is written for Linux and macOS");

const SIGTERM: c_int = 15;
const SIGINT: c_int = 2;
const F_SETFD: c_int = 2;
const F_SETFL: c_int = 4;
const FD_CLOEXEC: c_int = 1;
const O_RDWR: c_int = 2;
const SIG_IGN: usize = sys::SIG_IGN;
const POLLIN: c_short = sys::POLLIN;

#[repr(C)]
struct PollFd
{
    fd: c_int,
    events: c_short,
    revents: c_short,
}

#[repr(C)]
struct IoVec
{
    base: *mut c_void,
    len: usize,
}

#[repr(C)]
struct MsgHdr
{
    name: *mut c_void,
    name_len: c_uint,
    iov: *mut IoVec,
    iov_len: sys::IovLen,
    control: *mut c_void,
    control_len: sys::ControlLen,
    flags: c_int,
}

/// Everything a handover passes: the device, the socket and the other readers (fewer than eight).
const MOST_PASSED: usize = 2 + MOST_READERS;

/// A control message of descriptors (SCM_RIGHTS): cmsghdr with its data, which follows it unpadded here.
#[repr(C)]
struct Passed
{
    len: sys::ControlLen,
    level: c_int,
    kind: c_int,
    fds: [c_int; MOST_PASSED],
}

const PASSED_HEADER: usize = std::mem::offset_of!(Passed, fds);
const SCM_RIGHTS: c_int = 1;

mod ffi
{
    use super::sys::{SigAction, SigSet};
    use super::{MsgHdr, PollFd};
    use std::os::raw::{c_char, c_int, c_uint, c_ulong, c_void};

    extern "C" {
        pub fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
        pub fn bind(fd: c_int, addr: *const c_void, len: c_uint) -> c_int;
        pub fn connect(fd: c_int, addr: *const c_void, len: c_uint) -> c_int;
        pub fn listen(fd: c_int, backlog: c_int) -> c_int;
        pub fn accept(fd: c_int, addr: *mut c_void, len: *mut c_uint) -> c_int;
        pub fn send(fd: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
        pub fn recv(fd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
        pub fn sendmsg(fd: c_int, msg: *const MsgHdr, flags: c_int) -> isize;
        pub fn recvmsg(fd: c_int, msg: *mut MsgHdr, flags: c_int) -> isize;
        pub fn geteuid() -> c_uint;
        #[cfg(target_os = "linux")]
        pub fn getsockopt(fd: c_int, level: c_int, name: c_int, value: *mut c_void, len: *mut c_uint) -> c_int;
        #[cfg(target_os = "macos")]
        pub fn getpeereid(fd: c_int, uid: *mut c_uint, gid: *mut c_uint) -> c_int;
        pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        pub fn close(fd: c_int) -> c_int;
        pub fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        pub fn open(path: *const c_char, flags: c_int, ...) -> c_int;
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        pub fn poll(fds: *mut PollFd, nfds: super::sys::Nfds, timeout: c_int) -> c_int;
        pub fn usleep(usec: c_uint) -> c_int;
        pub fn strerror(errnum: c_int) -> *const c_char;
        pub fn sigaction(signum: c_int, act: *const SigAction, old: *mut SigAction) -> c_int;
        pub fn sigprocmask(how: c_int, set: *const SigSet, old: *mut SigSet) -> c_int;
        #[cfg(target_os = "linux")]
        pub fn clock_gettime(clk_id: c_int, tp: *mut super::sys::Timespec) -> c_int;
        #[cfg(target_os = "linux")]
        pub fn __errno_location() -> *mut c_int;
        #[cfg(target_os = "macos")]
        pub fn __error() -> *mut c_int;
    }
}

pub(crate) fn errno() -> c_int
{
    unsafe {
        #[cfg(target_os = "linux")]
        {
            *ffi::__errno_location()
        }
        #[cfg(target_os = "macos")]
        {
            *ffi::__error()
        }
    }
}

fn set_errno(e: c_int)
{
    unsafe {
        #[cfg(target_os = "linux")]
        {
            *ffi::__errno_location() = e;
        }
        #[cfg(target_os = "macos")]
        {
            *ffi::__error() = e;
        }
    }
}

/// `std::strerror` as the C++ logs it.
pub(crate) fn strerror_text(e: c_int) -> String
{
    unsafe {
        let p = ffi::strerror(e);
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// The C++'s `steady_clock::now().time_since_epoch()` seconds: the unknown log's window is the
/// clock's own second, not one since this reader started (panel_reader.cpp's `PanelReader::bytes`
/// reads `steady_clock::now().time_since_epoch()` directly). Linux's steady_clock is
/// CLOCK_MONOTONIC; Apple's is mach_absolute_time.
#[cfg(target_os = "linux")]
fn steady_now() -> Duration
{
    let mut ts = sys::Timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe {
        ffi::clock_gettime(sys::CLOCK_MONOTONIC, &mut ts);
    }
    if ts.tv_sec < 0 || ts.tv_nsec < 0 {
        Duration::ZERO
    } else {
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    }
}

#[cfg(target_os = "macos")]
fn steady_now() -> Duration
{
    #[repr(C)]
    struct TimebaseInfo
    {
        numer: u32,
        denom: u32,
    }
    extern "C" {
        fn mach_absolute_time() -> u64;
        fn mach_timebase_info(info: *mut TimebaseInfo) -> c_int;
    }
    let mut tb = TimebaseInfo { numer: 0, denom: 0 };
    unsafe {
        mach_timebase_info(&mut tb);
    }
    let ticks = unsafe { mach_absolute_time() };
    let ns = (u128::from(ticks) * u128::from(tb.numer)) / u128::from(tb.denom.max(1));
    Duration::new((ns / 1_000_000_000) as u64, (ns % 1_000_000_000) as u32)
}

fn zero_sigset() -> sys::SigSet
{
    #[cfg(target_os = "linux")]
    {
        [0u8; 128]
    }
    #[cfg(target_os = "macos")]
    {
        0
    }
}

fn sig_action(handler: usize) -> sys::SigAction
{
    #[cfg(target_os = "linux")]
    {
        sys::SigAction { handler, mask: zero_sigset(), flags: 0, restorer: 0 }
    }
    #[cfg(target_os = "macos")]
    {
        sys::SigAction { handler, mask: zero_sigset(), flags: 0 }
    }
}

fn close_fd(fd: RawFd)
{
    if fd >= 0 {
        unsafe {
            ffi::close(fd);
        }
    }
}

fn set_cloexec(fd: RawFd)
{
    unsafe {
        ffi::fcntl(fd, F_SETFD, FD_CLOEXEC);
    }
}

fn set_owner(fd: RawFd)
{
    unsafe {
        ffi::fcntl(fd, sys::F_SETOWN, std::process::id() as c_int);
    }
}

fn set_nonblock_async(fd: RawFd)
{
    unsafe {
        ffi::fcntl(fd, F_SETFL, sys::O_NONBLOCK | sys::O_ASYNC);
    }
}

pub(crate) fn poll_fd(fd: RawFd, timeout_ms: c_int) -> c_int
{
    let mut p = PollFd { fd, events: POLLIN, revents: 0 };
    unsafe { ffi::poll(&mut p, 1, timeout_ms) }
}

fn read_fd(fd: RawFd, buf: &mut [u8]) -> isize
{
    unsafe { ffi::read(fd, buf.as_mut_ptr().cast(), buf.len()) }
}

/// A socket's address (panel_reader.cpp's `address`): "@name" an abstract one (Linux), otherwise a
/// path; `Err(errno)` when it does not fit.
fn socket_address(name: &str) -> Result<sys::SockAddrUn, c_int>
{
    if name.is_empty() || name.len() >= sys::SUN_PATH {
        return Err(sys::ENAMETOOLONG);
    }
    #[cfg(target_os = "linux")]
    let mut a = sys::SockAddrUn { family: sys::AF_UNIX as u16, path: [0; 108] };
    #[cfg(target_os = "macos")]
    let mut a = sys::SockAddrUn { len: 0, family: sys::AF_UNIX as u8, path: [0; 104] };
    a.path[..name.len()].copy_from_slice(name.as_bytes());
    if name.as_bytes()[0] == b'@' {
        a.path[0] = 0;
    }
    Ok(a)
}

fn address_len(name: &str) -> c_uint
{
    if name.as_bytes()[0] == b'@' {
        (std::mem::size_of::<sys::SockAddrUn>() - sys::SUN_PATH + name.len()) as c_uint
    } else {
        std::mem::size_of::<sys::SockAddrUn>() as c_uint
    }
}

/// Attach to the panel holder at `socket` (panel_reader.cpp's `connectPanelHolder`): the open
/// descriptor, or the `errno` it failed with.
pub fn connect_panel_holder(socket: &str) -> Result<RawFd, c_int>
{
    let a = socket_address(socket)?;
    let fd = unsafe { ffi::socket(sys::AF_UNIX, sys::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(errno());
    }
    set_cloexec(fd);
    if unsafe { ffi::connect(fd, (&a as *const sys::SockAddrUn).cast(), address_len(socket)) } != 0 {
        let error = errno();
        close_fd(fd);
        set_errno(error);
        return Err(error);
    }
    Ok(fd)
}

/// `std::atoi` on a directory entry's name: the leading integer, 0 when there is none.
pub(crate) fn atoi(name: &str) -> i32
{
    let b = name.as_bytes();
    let mut i = 0;
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let mut negative = false;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        negative = b[i] == b'-';
        i += 1;
    }
    let mut value: i64 = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        value = value.wrapping_mul(10).wrapping_add(i64::from(b[i] - b'0'));
        i += 1;
    }
    if negative {
        value = value.wrapping_neg();
    }
    value as i32
}

/// The processes other than this one with `path` open (panel_reader.cpp's `processesHolding`, by
/// /proc; empty where there is no /proc).
pub fn processes_holding(path: &str) -> Vec<i32>
{
    let mut pids = Vec::new();
    let Ok(target) = std::fs::metadata(path) else {
        return pids;
    };
    let Ok(proc) = std::fs::read_dir("/proc") else {
        return pids;
    };
    let me = std::process::id() as i32;
    for entry in proc.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let pid = atoi(name);
        if pid <= 0 || pid == me {
            continue;
        }
        let fds = format!("/proc/{name}/fd");
        let Ok(dir) = std::fs::read_dir(&fds) else {
            continue;
        };
        for f in dir.flatten() {
            let fname = f.file_name();
            if fname.as_bytes().first() == Some(&b'.') {
                continue;
            }
            let Ok(s) = std::fs::metadata(format!("{fds}/{}", fname.to_string_lossy())) else {
                continue;
            };
            if s.dev() == target.dev() && s.ino() == target.ino() {
                pids.push(pid);
                break;
            }
        }
    }
    pids
}

/// The holder's device seam (panel_reader.h's `PanelDevice`): how the holder opens the device and
/// waits on it; `None` is `::open` and `ioctl(fd, 0, 0)`. A callback returns the `errno` on failure.
pub type OpenDevice = Box<dyn FnMut(&str, c_int) -> Result<RawFd, c_int> + Send>;
pub type WaitDevice = Box<dyn FnMut(RawFd) -> Result<c_int, c_int> + Send>;

pub struct PanelDevice
{
    pub open: Option<OpenDevice>,
    pub wait: Option<WaitDevice>,
    /// Milliseconds to wait for another holder of the device to let go.
    pub patience: i32,
    /// Take the panel over from the holder that runs, if one does, instead of refusing beside it.
    pub take_over: bool,
}

impl Default for PanelDevice
{
    fn default() -> Self
    {
        PanelDevice { open: None, wait: None, patience: 2000, take_over: false }
    }
}

fn default_open(path: &str, flags: c_int) -> Result<RawFd, c_int>
{
    let bytes = path.as_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let Ok(c) = CString::new(&bytes[..end]) else {
        return Err(sys::EINVAL);
    };
    let fd = unsafe { ffi::open(c.as_ptr(), flags) };
    if fd < 0 {
        Err(errno())
    } else {
        Ok(fd)
    }
}

fn default_wait(fd: RawFd) -> Result<c_int, c_int>
{
    let r = unsafe { ffi::ioctl(fd, 0, 0i32) };
    if r < 0 {
        Err(errno())
    } else {
        Ok(r)
    }
}

static HOLDER_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop_holder(_: c_int)
{
    HOLDER_STOP.store(true, Ordering::SeqCst);
}

extern "C" fn wake_holder(_: c_int) {}

fn unbind(listener: RawFd, socket: &str)
{
    close_fd(listener);
    if !socket.starts_with('@') {
        let _ = std::fs::remove_file(socket);
    }
}

/// The readers a holder keeps at once.
const MOST_READERS: usize = 8;
/// The bytes kept for a reader that is behind, minutes of playing. Past them it is detached: its end lets go of what is
/// pressed and attaches again, where a message left out could hold a note for good.
const MOST_BEHIND: usize = 1 << 18;

/// A reader's connection, and what its socket had no room for yet.
struct Reader
{
    fd: RawFd,
    waiting: Vec<u8>,
}

impl Reader
{
    /// `bytes` after what already waits, as far as the socket takes it: false where the reader is gone or too far behind.
    fn send(&mut self, bytes: &[u8]) -> bool
    {
        self.waiting.extend_from_slice(bytes);
        while !self.waiting.is_empty() {
            let n = unsafe { ffi::send(self.fd, self.waiting.as_ptr().cast(), self.waiting.len(), 0) };
            if n <= 0 {
                let error = if n < 0 { errno() } else { 0 };
                return (error == sys::EAGAIN || error == sys::EWOULDBLOCK || error == sys::EINTR) && self.waiting.len() <= MOST_BEHIND;
            }
            self.waiting.drain(..n as usize);
        }
        true
    }
}

/// `bytes` to each reader; one that cannot take them is detached.
fn send_to_readers(readers: &mut Vec<Reader>, bytes: &[u8], say: &mut dyn FnMut(&str))
{
    let mut i = 0;
    while i < readers.len() {
        if readers[i].send(bytes) {
            i += 1;
            continue;
        }
        let gone = readers.remove(i);
        close_fd(gone.fd);
        let why = if gone.waiting.len() > MOST_BEHIND { ", too far behind" } else { "" };
        say(&format!("a reader detached{why} ({} left)", readers.len()));
    }
}

// The handover (docs/fantom-0.md, "The panel holder"), over a reader's connection: the new holder sends HANDOVER, the
// running one answers OK with its descriptors, the new one says TAKEN once it has them, and the running one says DONE and
// ends. Until DONE is sent the running one holds the panel, whatever becomes of the other; from then on the new one does.
const HANDOVER: &[u8] = b"OSCAIRN-PANEL-HANDOVER\n";
const OK: &[u8] = b"OK\n";
const TAKEN: &[u8] = b"TAKEN\n";
const DONE: &[u8] = b"DONE\n";

fn send_all(fd: RawFd, bytes: &[u8]) -> bool
{
    unsafe { ffi::send(fd, bytes.as_ptr().cast(), bytes.len(), 0) == bytes.len() as isize }
}

/// CMSG_SPACE for `n` descriptors: the control message padded to the alignment of its header's length.
fn control_space(n: usize) -> usize
{
    (PASSED_HEADER + n * std::mem::size_of::<c_int>()).next_multiple_of(std::mem::align_of::<sys::ControlLen>())
}

/// `word`, with the descriptors `fds` in the same message: the receiver gets its own for the same open files.
fn send_with_fds(conn: RawFd, word: &[u8], fds: &[RawFd]) -> bool
{
    let mut passed = Passed { len: 0, level: sys::SOL_SOCKET, kind: SCM_RIGHTS, fds: [-1; MOST_PASSED] };
    let Some(place) = passed.fds.get_mut(..fds.len()) else {
        return false;
    };
    place.copy_from_slice(fds);
    passed.len = (PASSED_HEADER + std::mem::size_of_val(fds)) as sys::ControlLen;
    let mut iov = IoVec { base: word.as_ptr().cast_mut().cast(), len: word.len() };
    let control_len = control_space(fds.len()) as sys::ControlLen;
    let message =
        MsgHdr { name: std::ptr::null_mut(), name_len: 0, iov: &mut iov, iov_len: 1, control: (&mut passed as *mut Passed).cast(), control_len, flags: 0 };
    // SAFETY: the message, its one buffer and its control data outlive the call, which only reads them.
    unsafe { ffi::sendmsg(conn, &message, 0) == word.len() as isize }
}

/// The descriptors that came with `word`, close-on-exec; none for what came without any (a panel message: the holder
/// at `conn` still counts this end a reader); `None`, with any that came closed, for anything else.
fn receive_with_fds(conn: RawFd, word: &[u8]) -> Option<Vec<RawFd>>
{
    let mut text = [0u8; 64];
    let mut passed = Passed { len: 0, level: 0, kind: 0, fds: [-1; MOST_PASSED] };
    let mut iov = IoVec { base: text.as_mut_ptr().cast(), len: text.len() };
    let mut message = MsgHdr {
        name: std::ptr::null_mut(),
        name_len: 0,
        iov: &mut iov,
        iov_len: 1,
        control: (&mut passed as *mut Passed).cast(),
        control_len: std::mem::size_of::<Passed>() as sys::ControlLen,
        flags: 0,
    };
    // SAFETY: the message's buffers outlive the call and are written within the lengths given.
    let n = unsafe { ffi::recvmsg(conn, &mut message, 0) };
    if n <= 0 {
        return None;
    }
    let mut fds = Vec::new();
    if passed.level == sys::SOL_SOCKET && passed.kind == SCM_RIGHTS {
        fds.extend(passed.fds.iter().take_while(|&&f| f >= 0)); // the rest are still -1
    }
    fds.iter().for_each(|&f| set_cloexec(f));
    let whole = message.flags & sys::MSG_CTRUNC == 0;
    if whole && fds.is_empty() {
        return Some(fds);
    }
    if !whole || fds.len() < 2 || !text[..n as usize].ends_with(word) {
        fds.into_iter().for_each(close_fd);
        return None;
    }
    Some(fds)
}

/// Whether the other end says `word` within five seconds.
fn hears(conn: RawFd, word: &[u8]) -> bool
{
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if poll_fd(conn, 100) != 1 {
            continue;
        }
        let mut said = [0u8; 64];
        let n = unsafe { ffi::recv(conn, said.as_mut_ptr().cast(), said.len(), 0) };
        if n > 0 && said[..n as usize].ends_with(word) {
            return true;
        }
        if n == 0 || (n < 0 && !matches!(errno(), sys::EAGAIN | sys::EINTR)) {
            return false;
        }
    }
    false
}

/// Whether the process at the other end runs as this one's user: an abstract socket has no permissions of its own.
fn same_user(conn: RawFd) -> bool
{
    let me = unsafe { ffi::geteuid() };
    #[cfg(target_os = "linux")]
    {
        const SO_PEERCRED: c_int = 17;
        let mut peer: [c_uint; 3] = [0; 3]; // struct ucred: pid, uid, gid
        let mut size = std::mem::size_of_val(&peer) as c_uint;
        // SAFETY: writes at most `size` bytes into `peer`.
        let got = unsafe { ffi::getsockopt(conn, sys::SOL_SOCKET, SO_PEERCRED, peer.as_mut_ptr().cast(), &mut size) };
        got == 0 && peer[1] == me
    }
    #[cfg(target_os = "macos")]
    {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: writes the two integers.
        unsafe { ffi::getpeereid(conn, &mut uid, &mut gid) == 0 && uid == me }
    }
}

/// The running holder's side of the handover: true once the new holder has everything, and this one is to end.
/// A reader still behind is not handed over: its connection ends with this holder, and it attaches to the new one.
fn hand_over(conn: RawFd, device: RawFd, listener: RawFd, readers: &[Reader]) -> bool
{
    let fds: Vec<RawFd> = [device, listener].into_iter().chain(readers.iter().filter(|r| r.waiting.is_empty()).map(|r| r.fd)).collect();
    same_user(conn) && send_with_fds(conn, OK, &fds) && hears(conn, TAKEN) && send_all(conn, DONE)
}

/// The new holder's side: the device, the socket and the readers of the holder at `conn`; `None` when it keeps them.
fn take_over(conn: RawFd) -> Option<Vec<RawFd>>
{
    let mut sent = send_all(conn, HANDOVER);
    // Asked again (an empty line) five times a second for three: a signal that comes just before the running holder's
    // wait begins does not end it. A holder older than the handover never answers.
    for _ in 0..15 {
        if !sent {
            return None;
        }
        if poll_fd(conn, 200) == 1 {
            let fds = receive_with_fds(conn, OK)?;
            if fds.is_empty() {
                continue;
            }
            if send_all(conn, TAKEN) && hears(conn, DONE) {
                return Some(fds);
            }
            fds.into_iter().for_each(close_fd);
            return None;
        }
        sent = send_all(conn, b"\n");
    }
    None
}

/// Drop the readers that have gone: their end of the socket closed. Readers send nothing; anything they do send is read
/// and dropped, but for a new holder's request, whose connection is left in `asked`.
fn reap(readers: &mut Vec<Reader>, asked: &mut Option<RawFd>, say: &mut dyn FnMut(&str))
{
    let mut i = 0;
    while i < readers.len() {
        let mut junk = [0u8; 64];
        let n = if poll_fd(readers[i].fd, 0) == 1 { unsafe { ffi::recv(readers[i].fd, junk.as_mut_ptr().cast(), junk.len(), 0) } } else { 1 };
        let error = if n < 0 { errno() } else { 0 };
        if n == 0 || (n < 0 && error != sys::EAGAIN && error != sys::EWOULDBLOCK && error != sys::EINTR) {
            if *asked == Some(readers[i].fd) {
                *asked = None; // its number may be the next reader's
            }
            close_fd(readers.remove(i).fd);
            say(&format!("a reader detached ({} left)", readers.len()));
            continue;
        }
        if junk.starts_with(HANDOVER) {
            *asked = Some(readers[i].fd);
        }
        i += 1;
    }
}

/// Hold the panel device `path` and pass each 4-byte message to the readers at `socket`
/// (panel_reader.cpp's `holdPanel`). Returns 0 when stopped, 1 when refused or failed; logs each
/// step through `log`. With `take_over` it first asks the holder that runs for the panel, and returns 1 when that one keeps
/// it; a holder that handed its panel over returns 0.
pub fn hold_panel(path: &str, socket: &str, mut log: impl FnMut(&str), mut device: PanelDevice) -> i32
{
    if device.open.is_none() {
        device.open = Some(Box::new(default_open));
    }
    if device.wait.is_none() {
        device.wait = Some(Box::new(default_wait));
    }
    let mut say = |line: &str| log(line);
    // A handled signal ends the driver's wait (it then returns 0): SIGTERM and SIGINT to stop,
    // SIGIO for a reader attaching. No SA_RESTART, and every signal unblocked, so nothing inherited
    // decides whether the wait can be woken. One thread, so the signal reaches it.
    HOLDER_STOP.store(false, Ordering::SeqCst);
    let stop = sig_action(stop_holder as *const () as usize);
    let wake = sig_action(wake_holder as *const () as usize);
    let ignore = sig_action(SIG_IGN);
    let none = zero_sigset();
    unsafe {
        ffi::sigaction(SIGTERM, &stop, std::ptr::null_mut());
        ffi::sigaction(SIGINT, &stop, std::ptr::null_mut());
        ffi::sigaction(sys::SIGIO, &wake, std::ptr::null_mut());
        ffi::sigaction(sys::SIGPIPE, &ignore, std::ptr::null_mut());
        ffi::sigprocmask(sys::SIG_SETMASK, &none, std::ptr::null_mut());
    }

    let mut readers: Vec<Reader> = Vec::new();
    let running = if device.take_over { connect_panel_holder(socket).ok() } else { None };
    let (listener, fd) = if let Some(conn) = running {
        let taken = take_over(conn);
        close_fd(conn);
        let Some(fds) = taken else {
            say(&format!("the panel holder that runs did not hand the panel over (one from before the handover cannot); it keeps {path}"));
            return 1;
        };
        for &fd in &fds[2..] {
            set_owner(fd);
            readers.push(Reader { fd, waiting: Vec::new() });
        }
        say(&format!("took the panel over from the holder that ran, never closed, with {} readers", readers.len()));
        (fds[1], fds[0])
    } else {
        match open_panel(path, socket, &mut device, &mut say) {
            Ok(opened) => opened,
            Err(status) => return status,
        }
    };
    set_owner(listener);
    set_nonblock_async(listener);
    say(&format!("holding {path}; readers attach at {socket}"));

    let mut turned_away = false; // said once, until a reader attaches
    let mut asked: Option<RawFd> = None;
    let mut attach = |listeners: RawFd, readers: &mut Vec<Reader>, asked: &mut Option<RawFd>, say: &mut dyn FnMut(&str)| {
        loop {
            let c = unsafe { ffi::accept(listeners, std::ptr::null_mut(), std::ptr::null_mut()) };
            if c < 0 {
                break;
            }
            if !same_user(c) {
                close_fd(c); // the abstract socket lets any user connect
                continue;
            }
            if readers.len() >= MOST_READERS {
                reap(readers, asked, say); // those that have gone do not count
            }
            if readers.len() >= MOST_READERS {
                close_fd(c);
                if !turned_away {
                    say("a ninth reader turned away");
                }
                turned_away = true;
                continue;
            }
            turned_away = false;
            set_cloexec(c);
            set_owner(c);
            set_nonblock_async(c); // its hang-up raises SIGIO, as an attach does
            readers.push(Reader { fd: c, waiting: Vec::new() });
            say(&format!("a reader attached ({} now)", readers.len()));
        }
    };
    let mut status = 0;
    let mut handed_over = false;
    while !HOLDER_STOP.load(Ordering::SeqCst) {
        attach(listener, &mut readers, &mut asked, &mut say);
        reap(&mut readers, &mut asked, &mut say);
        if let Some(conn) = asked.take() {
            if let Some(at) = readers.iter().position(|r| r.fd == conn) {
                readers.remove(at);
                handed_over = hand_over(conn, fd, listener, &readers);
                close_fd(conn);
                if handed_over {
                    break;
                }
                say("a handover was asked for and not completed; this holder keeps the panel");
            }
            continue;
        }
        send_to_readers(&mut readers, &[], &mut say);
        let waited = match device.wait.as_mut() {
            // The driver's wait is for the panel alone: a reader that is behind is looked at again soon.
            _ if readers.iter().any(|r| !r.waiting.is_empty()) => {
                unsafe { ffi::usleep(5000) };
                Ok(0)
            }
            Some(wait) => wait(fd),
            None => default_wait(fd),
        };
        if let Err(e) = waited {
            if e != sys::EINTR {
                say(&format!("waiting on {path}: {}", strerror_text(e)));
                status = 1;
                break;
            }
        }
        if HOLDER_STOP.load(Ordering::SeqCst) {
            break;
        }
        attach(listener, &mut readers, &mut asked, &mut say);
        reap(&mut readers, &mut asked, &mut say);
        let mut message = [0u8; 4];
        // The driver copies 4 bytes whatever the count asks.
        while read_fd(fd, &mut message) == 4 {
            // One message a read; 0 once none is queued.
            send_to_readers(&mut readers, &message, &mut say);
        }
    }
    for r in readers {
        close_fd(r.fd);
    }
    close_fd(fd);
    if handed_over {
        // The new holder has the same open device and socket, so closing these releases neither.
        close_fd(listener);
        say("handed the panel over to a newer holder");
        return 0;
    }
    unbind(listener, socket);
    say(&format!("released {path}"));
    status
}

/// Bind `socket`, then open `path`: the listener and the device, or the status to end with.
fn open_panel(path: &str, socket: &str, device: &mut PanelDevice, say: &mut dyn FnMut(&str)) -> Result<(RawFd, RawFd), i32>
{
    // The lock, before the device is touched: one holder per socket, so the device is never opened
    // twice.
    let addr = match socket_address(socket) {
        Ok(a) => a,
        Err(e) => {
            say(&format!("cannot make the socket {socket}: {}", strerror_text(e)));
            return Err(1);
        }
    };
    let listener = unsafe { ffi::socket(sys::AF_UNIX, sys::SOCK_STREAM, 0) };
    if listener < 0 {
        say(&format!("cannot make the socket {socket}: {}", strerror_text(errno())));
        return Err(1);
    }
    set_cloexec(listener);
    let mut bind_error = 0;
    let mut bound = unsafe { ffi::bind(listener, (&addr as *const sys::SockAddrUn).cast(), address_len(socket)) } == 0;
    if !bound {
        bind_error = errno();
    }
    if !bound && bind_error == sys::EADDRINUSE && !socket.starts_with('@') {
        // A path's socket left by a holder that died is taken over, and two holders starting at the
        // same moment could both do it; paths are for tests: the unit's abstract name is freed by
        // the kernel with its holder.
        match connect_panel_holder(socket) {
            Ok(other) => {
                close_fd(other);
                bind_error = sys::EADDRINUSE;
            }
            Err(_) => {
                let unlinked = std::fs::remove_file(socket);
                if let Err(e) = unlinked {
                    bind_error = e.raw_os_error().unwrap_or(sys::EINVAL);
                } else if unsafe { ffi::bind(listener, (&addr as *const sys::SockAddrUn).cast(), address_len(socket)) } == 0 {
                    bound = true;
                } else {
                    bind_error = errno();
                }
            }
        }
    }
    if !bound {
        if bind_error == sys::EADDRINUSE {
            say(&format!("another panel holder runs ({socket} is taken); not opening {path}"));
        } else {
            say(&format!("cannot bind {socket}: {}", strerror_text(bind_error)));
        }
        close_fd(listener);
        return Err(1);
    }

    // Opened only while no other process has it: a second open while another holds it fails and, by
    // Roland's driver, leaves the panel's next byte to crash the kernel.
    let patience = if device.patience > 0 { device.patience as u64 } else { 0 };
    let until = Instant::now() + Duration::from_millis(patience);
    let fd: RawFd = loop {
        let late = Instant::now() >= until;
        let others = processes_holding(path);
        if !others.is_empty() {
            if late {
                let pids = others.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ");
                say(&format!("process {pids} holds {path}; not opening it (a second open can crash the kernel)"));
                unbind(listener, socket);
                return Err(1);
            }
        } else {
            let flags = O_RDWR | sys::O_NOCTTY | sys::O_CLOEXEC;
            let opened = match device.open.as_mut() {
                Some(open) => open(path, flags),
                None => default_open(path, flags),
            };
            match opened {
                Ok(f) => break f,
                Err(e) => {
                    if (e != sys::EFAULT && e != sys::EBUSY) || late {
                        say(&format!("cannot open {path}: {}", strerror_text(e)));
                        unbind(listener, socket);
                        return Err(1);
                    }
                }
            }
        }
        if HOLDER_STOP.load(Ordering::SeqCst) {
            unbind(listener, socket);
            return Err(0);
        }
        unsafe {
            ffi::usleep(50_000);
        }
    };
    unsafe {
        ffi::listen(listener, 8);
    }
    Ok((listener, fd))
}

struct Shared
{
    stop: Mutex<bool>,
    wake: Condvar,
    map: Mutex<Arc<PanelMap>>,
    fd: AtomicI32,
    messages: AtomicU64,
    skipped: AtomicU64,
    unknown: AtomicU64,
}

/// The reader's counts (panel_reader.h's `PanelReader::Stats`).
pub type Stats = StreamStats;

/// Reads a panel on a thread of its own, so it never blocks anything else; frames its bytes into
/// messages (a byte with bit 7 set starts one; anything else before it is skipped, so it
/// resynchronizes after garbage or a lost byte), decodes each through the map and hands it to
/// `sink` on that thread, unknown ones too (panel_reader.h's `PanelReader`).
pub struct PanelReader
{
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    owned: bool,
}

impl PanelReader
{
    /// The panel holder's log sink on stderr (panel_reader.h's `PanelReader::standardError`).
    pub fn standard_error(line: &str)
    {
        use std::io::Write;
        let _ = writeln!(std::io::stderr().lock(), "oscairn: panel: {line}");
    }

    /// Attached to the panel holder at `socket` (panel_reader.h's socket constructor):
    /// `attached` is a connection already made, owned from here; `None` for none yet.
    pub fn from_socket(
        socket: impl Into<String>,
        map: PanelMap,
        sink: impl FnMut(PanelEvent) + Send + 'static,
        log: impl FnMut(&str) + Send + 'static,
        attached: Option<RawFd>,
    ) -> Self
    {
        let path: String = socket.into();
        let shared = Arc::new(Shared {
            stop: Mutex::new(false),
            wake: Condvar::new(),
            map: Mutex::new(Arc::new(map)),
            fd: AtomicI32::new(attached.unwrap_or(-1)),
            messages: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            unknown: AtomicU64::new(0),
        });
        let run_shared = Arc::clone(&shared);
        let thread = crate::reader_thread(move || run(path, true, run_shared, Box::new(sink), Box::new(log)));
        PanelReader { shared, thread: Some(thread), owned: true }
    }

    /// An open descriptor, not owned (tests: a pipe or a pty): read until it ends
    /// (panel_reader.h's descriptor constructor).
    pub fn from_fd(
        fd: RawFd,
        map: PanelMap,
        sink: impl FnMut(PanelEvent) + Send + 'static,
        log: impl FnMut(&str) + Send + 'static,
    ) -> Self
    {
        let shared = Arc::new(Shared {
            stop: Mutex::new(false),
            wake: Condvar::new(),
            map: Mutex::new(Arc::new(map)),
            fd: AtomicI32::new(fd),
            messages: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            unknown: AtomicU64::new(0),
        });
        let run_shared = Arc::clone(&shared);
        let thread = crate::reader_thread(move || run(String::new(), false, run_shared, Box::new(sink), Box::new(log)));
        PanelReader { shared, thread: Some(thread), owned: false }
    }

    /// Replace the map; the next message decodes through it (any thread).
    pub fn set_map(&self, map: PanelMap)
    {
        let next = Arc::new(map);
        let mut guard = self.shared.map.lock().unwrap_or_else(|p| p.into_inner());
        *guard = next;
    }

    /// The counts (panel_reader.h's `PanelReader::stats`).
    pub fn stats(&self) -> Stats
    {
        Stats {
            messages: self.shared.messages.load(Ordering::SeqCst),
            skipped: self.shared.skipped.load(Ordering::SeqCst),
            unknown: self.shared.unknown.load(Ordering::SeqCst),
        }
    }
}

impl Drop for PanelReader
{
    fn drop(&mut self)
    {
        {
            let mut stop = self.shared.stop.lock().unwrap_or_else(|p| p.into_inner());
            *stop = true;
        }
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if self.owned {
            let fd = self.shared.fd.load(Ordering::SeqCst);
            if fd >= 0 {
                close_fd(fd);
            }
        }
    }
}

/// A second, or until stopped; false when stopped (panel_reader.cpp's `PanelReader::pause`).
fn pause(shared: &Shared) -> bool
{
    let guard = shared.stop.lock().unwrap_or_else(|p| p.into_inner());
    let (guard, _) = shared.wake.wait_timeout_while(guard, Duration::from_secs(1), |stop| !*stop).unwrap_or_else(|p| p.into_inner());
    !*guard
}

fn holds(path: &str, refused: &mut bool, held: &mut bool, log: &mut dyn FnMut(&str))
{
    if *held {
        return;
    }
    *held = true;
    if *refused {
        log(&format!("attached to the panel holder at {path}"));
    }
    *refused = false;
}

fn update_stats(shared: &Shared, stats: &StreamStats)
{
    shared.messages.store(stats.messages, Ordering::SeqCst);
    shared.skipped.store(stats.skipped, Ordering::SeqCst);
    shared.unknown.store(stats.unknown, Ordering::SeqCst);
}

fn run(path: String, owned: bool, shared: Arc<Shared>, mut sink: Box<dyn FnMut(PanelEvent) + Send>, mut log: Box<dyn FnMut(&str) + Send>)
{
    let mut reported = false; // the holder not reached, once until it is
    // A holder that ends each connection at once (one that turns a ninth reader away; an older
    // holder kept readers that had gone until the panel next sent): said once, then quiet until a
    // connection holds (a second, or a message), so the log is not a line a second.
    let mut refused = false;
    let mut held = false;
    let mut since = Instant::now();
    let mut stream = PanelStream::new();
    let mut fd = shared.fd.load(Ordering::SeqCst);
    loop {
        {
            let stop = shared.stop.lock().unwrap_or_else(|p| p.into_inner());
            if *stop {
                break;
            }
        }
        if fd < 0 {
            match connect_panel_holder(&path) {
                Err(e) => {
                    if !reported {
                        log(&format!("no panel holder at {path} ({}); trying again each second", strerror_text(e)));
                    }
                    reported = true;
                    if !pause(&shared) {
                        return;
                    }
                    continue;
                }
                Ok(next) => {
                    fd = next;
                    shared.fd.store(fd, Ordering::SeqCst);
                    if !refused {
                        log(&format!("attached to the panel holder at {path}"));
                    }
                    reported = false;
                    held = false;
                    since = Instant::now();
                    stream.reset_partial(); // a message cut by the reattach is not joined to the next
                }
            }
        }
        let ready = poll_fd(fd, 100); // the timeout bounds how long stopping waits
        let mut poll_errno = 0;
        if ready < 0 {
            poll_errno = errno();
        }
        if !held && since.elapsed() >= Duration::from_secs(1) {
            holds(&path, &mut refused, &mut held, &mut log);
        }
        if ready == 0 || (ready < 0 && poll_errno == sys::EINTR) {
            continue;
        }
        let mut buffer = [0u8; 256];
        let mut read_errno = poll_errno;
        let n = if ready > 0 {
            let r = read_fd(fd, &mut buffer);
            if r < 0 {
                read_errno = errno();
            }
            r
        } else {
            -1
        };
        if n > 0 {
            holds(&path, &mut refused, &mut held, &mut log);
            let map = {
                let guard = shared.map.lock().unwrap_or_else(|p| p.into_inner());
                Arc::clone(&guard)
            };
            let now = steady_now();
            stream.bytes_reporting(
                &map,
                &buffer[..n as usize],
                now,
                &mut sink,
                &mut log,
                |s| update_stats(&shared, s),
            );
            continue;
        }
        if n < 0 && (read_errno == sys::EAGAIN || read_errno == sys::EINTR) {
            continue;
        }
        if !owned {
            return; // a descriptor given: its end is the end
        }
        let error = read_errno;
        close_fd(fd);
        fd = -1;
        shared.fd.store(fd, Ordering::SeqCst);
        stream.release(&mut sink); // what was held when the holder went is let go: its release may never come
        if held {
            let reason = if n == 0 { " ended".to_string() } else { format!(": {}", strerror_text(error)) };
            log(&format!("the panel holder at {path}{reason}; attaching again"));
        } else if !refused {
            refused = true;
            log(&format!(
                "the panel holder at {path} ends this reader's connection at once (it turns readers away: one with eight readers already, or an older holder keeping readers that went); trying again each second, logged once attached"
            ));
        }
        if !pause(&shared) {
            return;
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    /// The control length is CMSG_SPACE: an odd count of descriptors is padded, and every count fits the buffer.
    #[test]
    fn control_space_is_padded_and_fits()
    {
        let align = std::mem::align_of::<sys::ControlLen>();
        for n in 0..=MOST_PASSED {
            let space = control_space(n);
            assert_eq!(space % align, 0, "{n} descriptors");
            assert!(space >= PASSED_HEADER + n * 4 && space < PASSED_HEADER + n * 4 + align && space <= std::mem::size_of::<Passed>(), "{n}");
        }
        if align == 8 {
            assert_eq!(control_space(1), 24, "glibc's CMSG_SPACE(4) on a 64-bit system");
        }
    }
}
