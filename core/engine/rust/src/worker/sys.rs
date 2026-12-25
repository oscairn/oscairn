// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the plugin worker asks of the system (Worker.cpp's and worker_main.cpp's calls), POSIX: the socket and the
//! descriptors it carries, shared memory, the cross-process wait, the audio thread's scheduling, clocks, signals and the
//! process's memory policy. Declared here by hand, as the CLAP host declares its own (no libc crate is vendored).
//! sys_windows.rs is the same on Windows.
#![allow(non_camel_case_types)]
#[cfg(target_os = "linux")]
use std::ffi::c_long;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::time::Duration;

pub type Socket = c_int;
/// A descriptor received from the engine.
pub type Fd = c_int;
/// What a cross-process word's waits and wakes go through on Windows (an event); nothing here (the futex, the address wait).
pub type Event = usize;

#[repr(C)]
struct Timespec {
    sec: i64,
    nsec: i64, // a long: LP64 on every target the worker builds for
}
#[repr(C)]
struct Iovec {
    base: *mut c_void,
    len: usize,
}
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}
#[cfg(target_os = "linux")]
#[repr(C)]
struct Msghdr {
    name: *mut c_void,
    namelen: u32,
    iov: *mut Iovec,
    iovlen: usize,
    control: *mut c_void,
    controllen: usize,
    flags: c_int,
}
#[cfg(target_os = "macos")]
#[repr(C)]
struct Msghdr {
    name: *mut c_void,
    namelen: u32,
    iov: *mut Iovec,
    iovlen: c_int,
    control: *mut c_void,
    controllen: u32,
    flags: c_int,
}
// The control message for one descriptor: its header, then the descriptor (CMSG_SPACE(sizeof(int)), CMSG_DATA's offset).
#[cfg(target_os = "linux")]
const CMSG: (usize, usize, c_int) = (16, 24, 1);
#[cfg(target_os = "macos")]
const CMSG: (usize, usize, c_int) = (12, 16, 0xffff);
const CMSG_HEADER: usize = CMSG.0;
const CMSG_SPACE: usize = CMSG.1;
const SOL_SOCKET: c_int = CMSG.2;
const SCM_RIGHTS: c_int = 1;
#[cfg(target_os = "linux")]
const MSG_NOSIGNAL: c_int = 0x4000;
#[cfg(target_os = "macos")]
const MSG_NOSIGNAL: c_int = 0; // SO_NOSIGPIPE is set on the socket, and SIGPIPE ignored
#[cfg(target_os = "linux")]
const MSG_DONTWAIT: c_int = 0x40;
#[cfg(target_os = "macos")]
const MSG_DONTWAIT: c_int = 0x80;
const EINTR: i32 = 4;
const POLLOUT: i16 = 4;
#[cfg(target_os = "linux")]
const EAGAIN: i32 = 11;
#[cfg(target_os = "macos")]
const EAGAIN: i32 = 35;
#[cfg(target_os = "linux")]
const CLOCKS: (c_int, c_int) = (1, 3); // libstdc++'s steady_clock: CLOCK_MONOTONIC; CLOCK_THREAD_CPUTIME_ID
#[cfg(target_os = "macos")]
const CLOCKS: (c_int, c_int) = (4, 16); // libc++'s steady_clock: CLOCK_MONOTONIC_RAW; CLOCK_THREAD_CPUTIME_ID
const CLOCK_STEADY: c_int = CLOCKS.0;
const CLOCK_THREAD_CPUTIME_ID: c_int = CLOCKS.1;
pub const SIGABRT: c_int = 6;
pub const SIGILL: c_int = 4;
pub const SIGFPE: c_int = 8;
pub const SIGSEGV: c_int = 11;
#[cfg(target_os = "linux")]
pub const SIGBUS: c_int = 7;
#[cfg(target_os = "macos")]
pub const SIGBUS: c_int = 10;
const SIGPIPE: c_int = 13;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;

extern "C" {
    fn send(fd: c_int, buffer: *const c_void, length: usize, flags: c_int) -> isize;
    fn recv(fd: c_int, buffer: *mut c_void, length: usize, flags: c_int) -> isize;
    fn sendmsg(fd: c_int, message: *const Msghdr, flags: c_int) -> isize;
    fn recvmsg(fd: c_int, message: *mut Msghdr, flags: c_int) -> isize;
    fn poll(fds: *mut PollFd, count: PollCount, milliseconds: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn mmap(address: *mut c_void, length: usize, protection: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> c_int;
    fn getpagesize() -> c_int;
    fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    fn signal(number: c_int, handler: usize) -> usize;
    fn raise(number: c_int) -> c_int;
    #[cfg(target_os = "linux")]
    fn pthread_self() -> usize;
    #[cfg(target_os = "linux")]
    fn pthread_setschedparam(thread: usize, policy: c_int, param: *const c_int) -> c_int;
    #[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
    fn strerror(n: c_int) -> *const c_char;
}
#[cfg(target_os = "linux")]
type PollCount = std::ffi::c_ulong;
#[cfg(target_os = "macos")]
type PollCount = u32;

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
pub fn error_text(n: i32) -> String {
    // SAFETY: strerror's string, copied at once.
    unsafe { std::ffi::CStr::from_ptr(strerror(n)) }.to_string_lossy().into_owned()
}

pub fn write_all(socket: Socket, mut data: &[u8]) -> Result<(), String> {
    while !data.is_empty() {
        // SAFETY: the bytes are ours to read.
        let n = unsafe { send(socket, data.as_ptr().cast(), data.len(), MSG_NOSIGNAL) };
        if n < 0 && errno() == EINTR {
            continue;
        }
        if n <= 0 {
            return Err("Plugin worker connection lost".into());
        }
        data = &data[n as usize..];
    }
    Ok(())
}
/// As write_all, never blocking past `deadline` (steady_ns): a peer that stops reading is "did not answer in time".
pub fn write_by(socket: Socket, mut data: &[u8], deadline: i64) -> Result<(), String> {
    while !data.is_empty() {
        // SAFETY: the bytes are ours to read.
        let n = unsafe { send(socket, data.as_ptr().cast(), data.len(), MSG_NOSIGNAL | MSG_DONTWAIT) };
        if n < 0 && errno() == EINTR {
            continue;
        }
        if n < 0 && errno() == EAGAIN {
            let left = (deadline - steady_ns() + 999_999) / 1_000_000;
            let mut p = PollFd { fd: socket, events: POLLOUT, revents: 0 };
            // SAFETY: one pollfd, ours.
            if left <= 0 || unsafe { poll(&mut p, 1, left.min(i64::from(i32::MAX)) as c_int) } == 0 {
                return Err("Plugin worker did not answer in time".into());
            }
            continue;
        }
        if n <= 0 {
            return Err("Plugin worker connection lost".into());
        }
        data = &data[n as usize..];
    }
    Ok(())
}
pub fn read_all(socket: Socket, mut data: &mut [u8]) -> Result<(), String> {
    while !data.is_empty() {
        let n = read_some(socket, data)?;
        data = &mut data[n..];
    }
    Ok(())
}
/// One receive: at least a byte, at most data's length; errors as read_all's.
pub fn read_some(socket: Socket, data: &mut [u8]) -> Result<usize, String> {
    loop {
        // SAFETY: the bytes are ours to write.
        let n = unsafe { recv(socket, data.as_mut_ptr().cast(), data.len(), 0) };
        if n < 0 && errno() == EINTR {
            continue;
        }
        if n < 0 && errno() == EAGAIN {
            return Err("Plugin worker did not answer in time".into());
        }
        if n <= 0 {
            return Err(if n == 0 { "Plugin worker connection closed" } else { "Plugin worker connection lost" }.into());
        }
        return Ok(n as usize);
    }
}
/// A descriptor passed over the socket (SCM_RIGHTS), with one byte (the replay's, as the engine passes one).
pub fn send_descriptor(socket: Socket, fd: c_int) -> Result<(), String> {
    let mut byte = 0u8;
    let mut io = Iovec { base: (&mut byte as *mut u8).cast(), len: 1 };
    let mut control = [0u64; 4];
    let c = control.as_mut_ptr().cast::<u8>();
    // SAFETY: the header and the descriptor written into our buffer, as CMSG_FIRSTHDR and CMSG_DATA place them.
    unsafe {
        if cfg!(target_os = "linux") {
            c.cast::<usize>().write(CMSG_HEADER + 4);
        } else {
            c.cast::<u32>().write((CMSG_HEADER + 4) as u32);
        }
        c.add(CMSG_HEADER - 8).cast::<c_int>().write(SOL_SOCKET);
        c.add(CMSG_HEADER - 4).cast::<c_int>().write(SCM_RIGHTS);
        c.add(CMSG_HEADER).cast::<c_int>().write_unaligned(fd);
    }
    // SAFETY: zeros are a valid msghdr; the fields set point at ours.
    let mut m: Msghdr = unsafe { std::mem::zeroed() };
    m.iov = &mut io;
    m.iovlen = 1;
    m.control = c.cast();
    m.controllen = CMSG_SPACE as _;
    // SAFETY: as above.
    if unsafe { sendmsg(socket, &m, MSG_NOSIGNAL) } != 1 {
        return Err("Cannot pass shared memory to the plugin worker".into());
    }
    Ok(())
}
pub fn receive_descriptor(socket: Socket) -> Result<Fd, String> {
    let none = || "No shared memory from the engine".to_string();
    let mut byte = 0u8;
    let mut io = Iovec { base: (&mut byte as *mut u8).cast(), len: 1 };
    let mut control = [0u64; 4];
    // SAFETY: zeros are a valid msghdr; the fields set point at ours.
    let mut m: Msghdr = unsafe { std::mem::zeroed() };
    m.iov = &mut io;
    m.iovlen = 1;
    m.control = control.as_mut_ptr().cast();
    m.controllen = CMSG_SPACE as _;
    // SAFETY: as above.
    if unsafe { recvmsg(socket, &mut m, 0) } != 1 || (m.controllen as usize) < CMSG_HEADER + 4 {
        return Err(none());
    }
    let c = control.as_ptr().cast::<u8>();
    // SAFETY: the control message the system wrote into our buffer, at least a header and one descriptor long.
    unsafe {
        if c.add(CMSG_HEADER - 4).cast::<c_int>().read() != SCM_RIGHTS {
            return Err(none());
        }
        Ok(c.add(CMSG_HEADER).cast::<c_int>().read_unaligned())
    }
}
/// The event the engine sends after a shared mapping on Windows: none here.
pub fn receive_event(_: Socket) -> Result<Event, String> {
    Ok(0)
}
pub fn close_event(_: Event) {}
/// poll() for input on one socket, as poll returns; Err(EINTR) apart.
pub fn poll_in(socket: Socket, milliseconds: c_int) -> Result<c_int, bool> {
    let mut p = PollFd { fd: socket, events: 1, revents: 0 };
    // SAFETY: one pollfd, ours.
    let n = unsafe { poll(&mut p, 1, milliseconds) };
    if n < 0 {
        return Err(errno() == EINTR);
    }
    Ok(n)
}
/// A connected pair of stream sockets, both close-on-exec (the engine's side of a worker; the replay's).
#[cfg(test)]
pub fn socket_pair() -> Result<(Socket, Socket), String> {
    extern "C" {
        fn socketpair(domain: c_int, kind: c_int, protocol: c_int, pair: *mut [c_int; 2]) -> c_int;
        fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    }
    let mut pair = [-1; 2];
    // SAFETY: AF_UNIX, SOCK_STREAM, our pair; F_SETFD FD_CLOEXEC on each.
    unsafe {
        if socketpair(1, 1, 0, &mut pair) != 0 {
            return Err(error_text(errno()));
        }
        for fd in pair {
            fcntl(fd, 2, 1 as c_int);
        }
    }
    Ok((pair[0], pair[1]))
}
/// A worker program started with `socket` as its descriptor 3 and "3" its argument, as WorkerHost starts one.
#[cfg(test)]
pub fn spawn_with_socket(program: &str, socket: Socket) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    extern "C" {
        fn dup2(from: c_int, to: c_int) -> c_int;
        fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    }
    let mut command = std::process::Command::new(program);
    command.arg("3");
    // SAFETY: async-signal-safe calls between fork and exec: descriptor 3 the socket, kept open across exec.
    unsafe {
        command.pre_exec(move || {
            if socket == 3 {
                fcntl(3, 2, 0 as c_int)
            } else {
                dup2(socket, 3)
            };
            Ok(())
        })
    };
    command.spawn()
}
pub fn close_socket(socket: Socket) {
    // SAFETY: ours to close.
    unsafe { close(socket) };
}
/// A worker program started on a socket pair, as WorkerHost starts one (the replay's): it, and the engine's end.
#[cfg(test)]
pub fn start_worker(program: &str) -> std::io::Result<(std::process::Child, Socket)> {
    let (mine, theirs) = socket_pair().map_err(std::io::Error::other)?;
    let child = spawn_with_socket(program, theirs);
    close_socket(theirs);
    Ok((child?, mine))
}
/// A mapping of a file of ours, shared with a worker (the replay's).
#[cfg(test)]
pub struct Mapping {
    pub memory: *mut u8,
    pub bytes: usize,
    pub event: Event,
    file: std::fs::File,
}
#[cfg(test)]
impl Mapping {
    pub fn new(bytes: usize) -> Mapping {
        use std::os::fd::AsRawFd;
        static MADE: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!("oscairn-replay-{}-{}", std::process::id(), MADE.fetch_add(1, Relaxed)));
        let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).expect("a shared file");
        let _ = std::fs::remove_file(&path);
        file.set_len(bytes as u64).expect("its size");
        let dup = file.try_clone().expect("a descriptor to map");
        let (memory, bytes) = map_shared(dup.as_raw_fd(), bytes, "too small").expect("mapped");
        std::mem::forget(dup); // map_shared closed it
        Mapping { memory, bytes, event: 0, file }
    }
    /// The mapping passed to the worker, as the engine passes it.
    pub fn send(&self, socket: Socket) -> Result<(), String> {
        use std::os::fd::AsRawFd;
        send_descriptor(socket, self.file.as_raw_fd())
    }
}
#[cfg(test)]
impl Drop for Mapping {
    fn drop(&mut self) {
        unmap(self.memory, self.bytes);
    }
}

/// A shared mapping of a descriptor received, the whole of it, and its size; the descriptor closed. `least` the size it
/// must have, else `small` is the failure.
pub fn map_shared(fd: Fd, least: usize, small: &str) -> Result<(*mut u8, usize), String> {
    use std::os::fd::FromRawFd;
    // SAFETY: the descriptor received is ours, closed when the file is dropped.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let size = file.metadata().map(|m| m.len() as usize).unwrap_or(0);
    if size < least {
        return Err(small.into());
    }
    map_file(&file, size)
}
/// As map_shared, mapping only `bytes` of it (the doorbell).
pub fn map_part(fd: Fd, bytes: usize, failed: &str) -> Result<*mut u8, String> {
    use std::os::fd::FromRawFd;
    // SAFETY: as map_shared.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    if file.metadata().map(|m| (m.len() as usize) < bytes).unwrap_or(true) {
        return Err(failed.into());
    }
    map_file(&file, bytes).map(|m| m.0).map_err(|_| failed.into())
}
fn map_file(file: &std::fs::File, size: usize) -> Result<(*mut u8, usize), String> {
    use std::os::fd::AsRawFd;
    // SAFETY: a new shared mapping of the file, read and write.
    let memory = unsafe { mmap(std::ptr::null_mut(), size, 3, 1, file.as_raw_fd(), 0) };
    if memory as isize == -1 {
        return Err("Cannot map shared memory".into());
    }
    Ok((memory.cast(), size))
}
pub fn unmap(memory: *mut u8, bytes: usize) {
    // SAFETY: a mapping of ours, of that size.
    unsafe { munmap(memory.cast(), bytes) };
}
pub fn page_size() -> usize {
    // SAFETY: no arguments.
    unsafe { getpagesize() as usize }
}

/// Waits while word holds value, up to timeout, for another process's wake (the futex, or the address wait); false when
/// the time ran out. The clock and wait are separate arguments so the deadline loop can be tested with a delayed wake.
fn wait_shared_with(
    word: &AtomicU32,
    value: u32,
    timeout: Duration,
    mut now: impl FnMut() -> i64,
    mut wait: impl FnMut(&AtomicU32, u32, u64),
) -> bool {
    let until = now().saturating_add(timeout.as_nanos().min(i64::MAX as u128) as i64);
    while word.load(Acquire) == value {
        let left = until - now();
        if left <= 0 {
            return false;
        }
        wait(word, value, left as u64);
    }
    true
}

pub fn wait_shared(word: &AtomicU32, value: u32, timeout: Duration, _: Event) -> bool {
    wait_shared_with(word, value, timeout, steady_ns, wait_on)
}

/// As wait_shared, but with the short real-time deadline bound on macOS. Control waits use wait_shared's longer bound.
pub fn wait_shared_realtime(word: &AtomicU32, value: u32, timeout: Duration, _: Event) -> bool {
    wait_shared_with(word, value, timeout, steady_ns, wait_on_realtime)
}
#[cfg(target_os = "linux")]
fn wait_on(word: &AtomicU32, value: u32, ns: u64) {
    extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }
    #[cfg(target_arch = "aarch64")]
    const SYS_FUTEX: c_long = 98;
    #[cfg(target_arch = "x86_64")]
    const SYS_FUTEX: c_long = 202;
    let t = Timespec { sec: (ns / 1_000_000_000) as i64, nsec: (ns % 1_000_000_000) as i64 };
    // SAFETY: FUTEX_WAIT (shared) on our word, with our timeout.
    unsafe { syscall(SYS_FUTEX, word.as_ptr(), 0 as c_int, value, &t as *const Timespec, std::ptr::null::<u32>(), 0 as c_int) };
}

#[cfg(target_os = "linux")]
fn wait_on_realtime(word: &AtomicU32, value: u32, ns: u64) {
    wait_on(word, value, ns);
}
#[cfg(target_os = "linux")]
pub fn wake(word: &AtomicU32, _: Event) {
    extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }
    #[cfg(target_arch = "aarch64")]
    const SYS_FUTEX: c_long = 98;
    #[cfg(target_arch = "x86_64")]
    const SYS_FUTEX: c_long = 202;
    // SAFETY: FUTEX_WAKE (shared) of every waiter on our word.
    unsafe { syscall(SYS_FUTEX, word.as_ptr(), 1 as c_int, c_int::MAX, std::ptr::null::<Timespec>(), std::ptr::null::<u32>(), 0 as c_int) };
}
#[cfg(target_os = "macos")]
const OS_SYNC_WAIT_ON_ADDRESS_SHARED: u32 = 1; // os/os_sync_wait_on_address.h
#[cfg(target_os = "macos")]
const OS_CLOCK_MACH_ABSOLUTE_TIME: u32 = 32; // os/clock.h
#[cfg(target_os = "macos")]
extern "C" {
    fn os_sync_wait_on_address_with_timeout(address: *mut c_void, value: u64, size: usize, flags: u32, clock: u32, timeout: u64) -> c_int;
    fn os_sync_wake_by_address_all(address: *mut c_void, size: usize, flags: u32) -> c_int;
    fn mach_timebase_info(info: *mut [u32; 2]) -> c_int;
    fn mach_thread_self() -> u32;
    fn thread_policy_set(thread: u32, flavor: u32, policy: *const u32, count: u32) -> c_int;
}
#[cfg(target_os = "macos")]
pub fn timebase() -> (u64, u64) {
    let mut base = [0u32; 2];
    // SAFETY: our two words.
    unsafe { mach_timebase_info(&mut base) };
    (u64::from(base[0]), u64::from(base[1].max(1)))
}
#[cfg(target_os = "macos")]
const MACOS_WAIT_SLICE_NS: u64 = 200_000; // RFC 0045's default 200 us spin quantum
#[cfg(target_os = "macos")]
const MACOS_LONG_WAIT_NS: u64 = 50_000_000; // replay.rs:522's existing 50 ms control-wait quantum
#[cfg(target_os = "macos")]
fn wait_on_bounded(word: &AtomicU32, value: u32, ns: u64, bound: u64) {
    wait_on_with(ns, bound, |timeout| {
        // SAFETY: a shared wait on our word (OS_SYNC_WAIT_ON_ADDRESS_SHARED, OS_CLOCK_MACH_ABSOLUTE_TIME).
        unsafe { os_sync_wait_on_address_with_timeout(word.as_ptr().cast(), u64::from(value), std::mem::size_of::<u32>(), OS_SYNC_WAIT_ON_ADDRESS_SHARED, OS_CLOCK_MACH_ABSOLUTE_TIME, timeout) };
    });
}
#[cfg(target_os = "macos")]
fn wait_on(word: &AtomicU32, value: u32, ns: u64) {
    wait_on_bounded(word, value, ns, MACOS_LONG_WAIT_NS);
}
#[cfg(target_os = "macos")]
fn wait_on_realtime(word: &AtomicU32, value: u32, ns: u64) {
    wait_on_bounded(word, value, ns, MACOS_WAIT_SLICE_NS);
}
#[cfg(target_os = "macos")]
fn wait_on_with(ns: u64, bound: u64, wait: impl FnOnce(u64)) {
    // Both bounds make the Mach-absolute kernel wait sleep-aware: the continuous user clock advances during sleep,
    // and every wake returns to the user-space deadline check. The long bound avoids a syscall storm on idle sleeps.
    wait(ns.clamp(1, bound));
}
#[cfg(target_os = "macos")]
pub fn wake(word: &AtomicU32, _: Event) {
    // SAFETY: a shared wake of every waiter on our word.
    unsafe { os_sync_wake_by_address_all(word.as_ptr().cast(), 4, 1) };
}

/// make_realtime's slot for the engine's own audio threads: their cores and priority in place of a worker's, whose slots are -1
/// (none given) and up.
pub const ENGINE_AUDIO: i32 = -2;
/// The audio thread's real-time scheduling, its period in microseconds (Worker.cpp's makeRealtime at workerAudio, 70).
#[cfg(target_os = "macos")]
pub fn make_realtime(period_us: f64, _slot: i32) -> bool {
    let (numer, denom) = timebase();
    let ticks = |us: f64| (us * 1000.0 * denom as f64 / numer as f64) as u32;
    let policy = [ticks(period_us), ticks(period_us * 0.5), ticks(period_us * 0.9), 1];
    // SAFETY: THREAD_TIME_CONSTRAINT_POLICY (2) for this thread, its four words.
    unsafe { thread_policy_set(mach_thread_self(), 2, policy.as_ptr(), 4) == 0 }
}
/// The worker's audio thread's SCHED_FIFO priority, and the most a plugin of an unprivileged worker may ask for.
#[cfg(target_os = "linux")]
pub const AUDIO_PRIORITY: c_int = 70;
#[cfg(target_os = "linux")]
pub fn make_realtime(_period_us: f64, slot: i32) -> bool {
    if let Some(mask) = audio_cores(slot) {
        let e = keep_to_cores(mask);
        if e != 0 {
            let env = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
            let cores = env(own_cores(slot)).or_else(|| env("OSCAIRN_AUDIO_THREAD_CORES")).unwrap_or_default();
            eprintln!("oscairn: audio cores {cores} not applied to an audio thread: {}", error_text(e));
        }
    }
    set_fifo(if slot > ENGINE_AUDIO { AUDIO_PRIORITY } else { 80 }) == 0 // realtime.h's workerAudio and engineAudio
}
#[cfg(target_os = "linux")]
fn own_cores(slot: i32) -> &'static str {
    if slot > ENGINE_AUDIO {
        "OSCAIRN_WORKER_AUDIO_CORES"
    } else {
        "OSCAIRN_ENGINE_AUDIO_CORES"
    }
}
/// The cores an audio thread keeps to, a bit each (0: a malformed list); none: any.
#[cfg(target_os = "linux")]
pub fn audio_cores(slot: i32) -> Option<u64> {
    let env = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    let (shared, own) = (env("OSCAIRN_AUDIO_THREAD_CORES"), env(own_cores(slot)));
    (shared.is_some() || own.is_some()).then(|| super::audio_thread_mask(shared.as_deref(), own.as_deref(), slot))
}
/// This thread on those cores alone; the error's number, 0 if none.
#[cfg(target_os = "linux")]
pub fn keep_to_cores(mask: u64) -> c_int {
    extern "C" {
        fn pthread_setaffinity_np(thread: usize, size: usize, set: *const u64) -> c_int;
    }
    if mask == 0 {
        return 22; // EINVAL
    }
    let set = [mask, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]; // a cpu_set_t's 1024 bits
                                                                   // SAFETY: this thread, our set.
    unsafe { pthread_setaffinity_np(pthread_self(), 128, set.as_ptr()) }
}
/// This process's memory is locked (apply_memory_policy), so an audio thread's stack must be too.
#[cfg(target_os = "linux")]
static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// An audio thread's stack locked and faulted in below this frame: glibc may have given it the stack of an ended thread that
/// unlocked its own. 256 KiB: the deepest stack measured is 96 (RFC 0025), and every audio thread's is 512 or more.
#[cfg(target_os = "linux")]
fn lock_stack() {
    extern "C" {
        fn mlock(address: *const c_void, length: usize) -> c_int;
    }
    const BELOW: usize = 256 << 10;
    const ABOVE: usize = 16 << 10; // the thread's first frames; apart, as the stack may end sooner, which fails the whole call
    let mark = 0u8;
    let here = std::ptr::from_ref(std::hint::black_box(&mark)) as usize;
    // SAFETY: mlock only pins pages, and refuses those that are not there.
    unsafe {
        mlock((here - BELOW) as *const c_void, BELOW);
        mlock(here as *const c_void, ABOVE);
    }
}
/// A thread off the audio path, as it starts: its stack unlocked, and what lies below this frame given back, so it costs the
/// pages it touches and not its whole size (RFC 0025, "Locking"). Never on a thread that renders or carries notes.
pub fn unlock_stack() {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn munlock(address: *const c_void, length: usize) -> c_int;
            fn madvise(address: *mut c_void, length: usize, advice: c_int) -> c_int;
            fn pthread_getattr_np(thread: usize, attributes: *mut [u64; 16]) -> c_int;
            fn pthread_attr_getstack(attributes: *const [u64; 16], lowest: *mut *mut c_void, size: *mut usize) -> c_int;
            fn pthread_attr_destroy(attributes: *mut [u64; 16]) -> c_int;
        }
        let (mut attributes, mut lowest, mut size) = ([0u64; 16], std::ptr::null_mut(), 0usize); // a pthread_attr_t's room, and more
        // SAFETY: this thread's own attributes and stack; only pages 32 KiB and more below this frame, which hold nothing, are
        // given back (MADV_DONTNEED, 4), and the kernel refuses that for pages still locked.
        unsafe {
            if pthread_getattr_np(pthread_self(), &mut attributes) != 0 {
                return;
            }
            let known = pthread_attr_getstack(&attributes, &mut lowest, &mut size) == 0;
            pthread_attr_destroy(&mut attributes);
            let page = getpagesize() as usize;
            let unused = (std::ptr::from_ref(&attributes) as usize).saturating_sub(32 << 10) & !(page - 1);
            if known && unused > lowest as usize {
                munlock(lowest, size);
                madvise(lowest, unused - lowest as usize, 4);
            }
        }
    }
}
/// This thread at SCHED_FIFO's `priority`, its stack locked where the process's memory is; the error's number, 0 if none.
#[cfg(target_os = "linux")]
pub fn set_fifo(priority: c_int) -> c_int {
    if LOCKED.load(Relaxed) {
        lock_stack();
    }
    // SAFETY: SCHED_FIFO (1) for this thread, a sched_param of one int.
    unsafe { pthread_setschedparam(pthread_self(), 1, &priority) }
}

pub(crate) fn clock(id: c_int) -> i64 {
    let mut t = Timespec { sec: 0, nsec: 0 };
    // SAFETY: our timespec.
    if unsafe { clock_gettime(id, &mut t) } != 0 {
        return 0;
    }
    t.sec * 1_000_000_000 + t.nsec
}
/// steady_clock's time, nanoseconds: the same clock in the engine's process and this one.
pub fn steady_ns() -> i64 {
    clock(CLOCK_STEADY)
}
/// The calling thread's CPU time in nanoseconds (0 if the clock fails).
pub fn thread_cpu_ns() -> i64 {
    clock(CLOCK_THREAD_CPUTIME_ID)
}
/// This thread's page faults (minor, major) and involuntary switches so far, where the system counts them per thread.
#[cfg(target_os = "linux")]
pub fn thread_usage() -> Option<[u64; 3]> {
    extern "C" {
        fn getrusage(who: c_int, usage: *mut [i64; 18]) -> c_int;
    }
    let mut u = [0i64; 18]; // two timevals, then fourteen longs
                            // SAFETY: RUSAGE_THREAD (1), our struct.
    (unsafe { getrusage(1, &mut u) } == 0).then(|| [u[8] as u64, u[9] as u64, u[17] as u64])
}
#[cfg(not(target_os = "linux"))]
pub fn thread_usage() -> Option<[u64; 3]> {
    None
}

/// A spinning thread's pause between polls.
#[inline]
pub fn relax() {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: a hint, no effect on memory.
    unsafe {
        std::arch::asm!("yield", options(nomem, nostack, preserves_flags))
    };
    #[cfg(not(target_arch = "aarch64"))]
    std::hint::spin_loop();
}

/// The crash handler on every signal a crash raises (`mark` is Windows's, for an exception no signal reports).
pub fn on_crash(handler: extern "C" fn(c_int), _mark: extern "C" fn(c_int)) {
    for number in [SIGABRT, SIGSEGV, SIGBUS, SIGILL, SIGFPE] {
        // SAFETY: a handler of the right type.
        unsafe { signal(number, handler as usize) };
    }
}
/// The signal's default action restored and the signal raised again: the process ends as it would have.
pub fn die_of(number: c_int) {
    // SAFETY: async-signal-safe calls.
    unsafe {
        signal(number, SIG_DFL);
        raise(number);
    }
}

// ---- The process's setup (worker_main.cpp) ----

/// Linux: ignores signal 42 (SIGRTMIN + 8), which Roland's tickgen module keeps sending to a stale pid (docs/fantom-0.md).
pub fn ignore_tick_signal() {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn __libc_current_sigrtmin() -> c_int;
        }
        // SAFETY: plain calls.
        unsafe { signal(__libc_current_sigrtmin() + 8, SIG_IGN) };
    }
}
pub fn ignore_broken_pipes() {
    // SAFETY: a plain call.
    unsafe { signal(SIGPIPE, SIG_IGN) };
}
/// The process's setup before it serves: a write to a gone engine is an error, not a signal.
pub fn prepare() {
    ignore_broken_pipes();
}
extern "C" {
    fn getpid() -> c_int;
    fn getpgrp() -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
}
/// This worker ended with what its plugins started, all in the process group the engine gave it (os::spawn). Returns only in
/// a worker started otherwise (a test's), whose group is another's.
pub fn end_group() {
    // SAFETY: plain calls; a signal to the group this process leads.
    unsafe {
        if getpgrp() == getpid() {
            kill(-getpid(), 9); // by number, which the sandbox lets through (clap-host's sandbox.rs), as it does not 0
        }
    }
}
/// Ends the worker when the engine died and it does not end itself within 2 s: with its request thread stuck in a plugin it
/// never reads that its connection closed. Not PR_SET_PDEATHSIG, which Linux sends as the thread that started the worker ends:
/// a load's or a supervisor's, with the engine alive.
pub fn end_with_engine(socket: Socket) {
    let _ = std::thread::Builder::new().stack_size(64 << 10).spawn(move || {
        engine_ended(socket);
        std::thread::sleep(Duration::from_secs(2));
        end_group();
    });
}
/// Waits for the end of the connection, never for a message on it.
#[cfg(not(target_os = "macos"))]
fn engine_ended(socket: Socket) {
    let mut p = PollFd { fd: socket, events: 0, revents: 0 };
    // SAFETY: one pollfd, ours.
    while unsafe { poll(&mut p, 1, -1) } <= 0 {}
}
/// Waits for the end of the process that started this one: poll there tells of a closed connection only along with messages.
#[cfg(target_os = "macos")]
fn engine_ended(_: Socket) {
    #[repr(C)]
    struct Kevent {
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
        data: isize,
        udata: *mut c_void,
    }
    extern "C" {
        fn getppid() -> c_int;
        fn kqueue() -> c_int;
        fn kevent(queue: c_int, changes: *const Kevent, count: c_int, events: *mut Kevent, most: c_int, timeout: *const Timespec) -> c_int;
    }
    // SAFETY: plain calls; one change and room for one event, ours. EVFILT_PROC, EV_ADD, NOTE_EXIT; an engine gone already is
    // an event with an error, or launchd as the parent.
    unsafe {
        let (queue, engine) = (kqueue(), getppid());
        let change = Kevent { ident: engine as usize, filter: -5, flags: 1, fflags: 0x8000_0000, data: 0, udata: std::ptr::null_mut() };
        let mut event = Kevent { ident: 0, filter: 0, flags: 0, fflags: 0, data: 0, udata: std::ptr::null_mut() };
        while engine > 1 && kevent(queue, &change, 1, &mut event, 1, std::ptr::null()) < 0 && errno() == EINTR {}
    }
}
/// The engine's socket, from the worker's first argument: the descriptor it was started with.
pub fn engine_socket(argument: &str) -> Result<Socket, String> {
    Ok(argument.trim().parse::<i64>().unwrap_or(0) as Socket)
}
/// Linux: the address-space backstop over the memory limit (four times it).
#[cfg(target_os = "linux")]
pub fn limit_address_space(limit: u64) {
    extern "C" {
        fn setrlimit(resource: c_int, limits: *const [u64; 2]) -> c_int;
    }
    let space = limit.min(u64::MAX / 4) * 4;
    // SAFETY: RLIMIT_AS (9), our limits.
    unsafe { setrlimit(9, &[space, space]) };
}
/// Linux only: no transparent huge pages for this process (plugin_host.cpp's disableTransparentHugePages).
pub fn disable_transparent_huge_pages(who: &str) {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn prctl(option: c_int, ...) -> c_int;
        }
        if std::env::var("OSCAIRN_THP").is_ok_and(|v| v == "keep") {
            return;
        }
        // SAFETY: PR_SET_THP_DISABLE (41).
        if unsafe { prctl(41, 1 as std::ffi::c_ulong, 0 as std::ffi::c_ulong, 0 as std::ffi::c_ulong, 0 as std::ffi::c_ulong) } != 0 {
            eprintln!("{who}: transparent huge pages not disabled ({})", error_text(errno()));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = who;
}
/// plugin_host.cpp's applyMemoryPolicy: at reliability instrument and above, the memory locked (Linux), thread stacks of
/// 512 KiB, two malloc arenas, large blocks mapped apart, the libraries no audio thread calls unlocked, and oom_score_adj set.
/// What could not be done.
pub fn apply_memory_policy(oom_score_adj: i32) -> String {
    let _ = steady_ns(); // the vDSO's clock page mapped now, not at the audio thread's first read
    let level = std::env::var("OSCAIRN_RELIABILITY").unwrap_or_default();
    if level != "instrument" && level != "pass-through" {
        return String::new();
    }
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn getrlimit(resource: c_int, limits: *mut [u64; 2]) -> c_int;
            fn mlockall(flags: c_int) -> c_int;
            fn munlock(address: *const c_void, length: usize) -> c_int;
            fn pthread_attr_init(attributes: *mut [u64; 16]) -> c_int;
            fn pthread_attr_setstacksize(attributes: *mut [u64; 16], size: usize) -> c_int;
            fn pthread_attr_destroy(attributes: *mut [u64; 16]) -> c_int;
            fn pthread_setattr_default_np(attributes: *const [u64; 16]) -> c_int;
            fn mallopt(parameter: c_int, value: c_int) -> c_int;
        }
        let mut missed = String::new();
        let mut memlock = [0u64; 2];
        // SAFETY: RLIMIT_MEMLOCK (8), our limits.
        let unlimited = unsafe { getrlimit(8, &mut memlock) } == 0 && memlock[0] == u64::MAX;
        let mut stack = [0u64; 16]; // a pthread_attr_t's room, and more
                                    // SAFETY: our attributes, set as the process's default; M_ARENA_MAX (-8); M_MMAP_THRESHOLD (-3).
        let sized = unsafe {
            let sized = pthread_attr_init(&mut stack) == 0 && pthread_attr_setstacksize(&mut stack, 512 << 10) == 0 && pthread_setattr_default_np(&stack) == 0;
            pthread_attr_destroy(&mut stack);
            mallopt(-8, 2);
            // glibc's own first value, set so that it stays: it grows with each block freed, and the large blocks then in the
            // heap leave holes that a locked process cannot give back.
            mallopt(-3, 128 << 10);
            sized
        };
        // SAFETY: MCL_CURRENT (1), and MCL_FUTURE (2) where the limit cannot be reached.
        if unsafe { mlockall(1 | if unlimited { 2 } else { 0 }) } != 0 {
            missed += &format!("memory not locked ({}; RLIMIT_MEMLOCK too low?)", error_text(errno()));
        } else {
            LOCKED.store(true, Relaxed);
            if !unlimited {
                missed += &format!("future memory not locked: RLIMIT_MEMLOCK is {}", memlock[0]);
            }
            const OFF_PATH: [&str; 30] = [
                "libcurl",
                "libssl",
                "libcrypto",
                "libgnutls",
                "libnettle",
                "libhogweed",
                "libgmp",
                "libtasn1",
                "libp11-kit",
                "libunistring",
                "libidn2",
                "libpsl",
                "libkrb5",
                "libk5crypto",
                "libkrb5support",
                "libgssapi",
                "libcom_err",
                "libkeyutils",
                "libldap",
                "liblber",
                "libsasl2",
                "librtmp",
                "libssh",
                "libnghttp2",
                "libbrotli",
                "libmbedtls",
                "libmbedx509",
                "libmbedcrypto",
                "libeverest",
                "libp256m",
            ];
            for line in std::fs::read_to_string("/proc/self/maps").unwrap_or_default().lines() {
                let Some(slash) = line.rfind('/') else { continue };
                let file = &line[slash + 1..];
                if !OFF_PATH.iter().any(|l| file.len() > l.len() && file.starts_with(l) && matches!(file.as_bytes()[l.len()], b'.' | b'-' | b'_')) {
                    continue;
                }
                let range = line.split(' ').next().unwrap_or_default();
                let Some((from, to)) = range.split_once('-') else { continue };
                if let (Ok(from), Ok(to)) = (usize::from_str_radix(from, 16), usize::from_str_radix(to, 16)) {
                    if to > from {
                        // SAFETY: a range of our own mappings.
                        unsafe { munlock(from as *const c_void, to - from) };
                    }
                }
            }
        }
        if std::fs::write("/proc/self/oom_score_adj", oom_score_adj.to_string()).is_err() {
            missed += &format!("{}oom_score_adj not set to {oom_score_adj}", if missed.is_empty() { "" } else { "; " });
        }
        if !sized {
            missed += &format!("{}thread stacks left at their default size", if missed.is_empty() { "" } else { "; " });
        }
        missed
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = oom_score_adj;
        "memory locking and the out-of-memory order are Linux only".into()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn descriptors_cross_a_socket() {
        use std::os::fd::AsRawFd;
        let (a, b) = super::socket_pair().unwrap();
        let file = std::fs::File::open("/dev/null").unwrap();
        super::write_all(a, b"hello").unwrap();
        super::send_descriptor(a, file.as_raw_fd()).unwrap();
        let mut got = [0u8; 5];
        super::read_all(b, &mut got).unwrap();
        assert_eq!(&got, b"hello");
        let fd = super::receive_descriptor(b).unwrap();
        assert!(fd >= 0 && fd != file.as_raw_fd());
    }
    #[test]
    fn a_worker_starts() {
        let Ok(program) = std::env::var("OSCAIRN_TEST_WORKER") else { return };
        use std::os::fd::AsRawFd;
        let mut all = Vec::new();
        for _ in 0..2 {
            let (mine, theirs) = super::socket_pair().unwrap();
            let child = super::spawn_with_socket(&program, theirs).unwrap();
            super::close_socket(theirs);
            let bell = tempfile(256);
            let mut init = vec![14u8, 0, 0, 0, super::super::wire::INIT];
            init.extend_from_slice(&48000f64.to_ne_bytes());
            init.extend_from_slice(&64u32.to_ne_bytes());
            init.push(1);
            super::super::wire::send(mine, &init[4..]).unwrap();
            super::send_descriptor(mine, bell.as_raw_fd()).unwrap();
            eprintln!("sent to {mine}");
            all.push((mine, child, bell));
        }
        for (mine, child, _) in &mut all {
            let reply = super::super::wire::receive(*mine);
            eprintln!("reply {reply:?}");
            let _ = child.kill();
        }
    }
    fn tempfile(bytes: u64) -> std::fs::File {
        let path = std::env::temp_dir().join(format!("oscairn-starts-{}", std::process::id()));
        let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        f.set_len(bytes).unwrap();
        f
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn sleep_and_a_delayed_wake_do_not_extend_the_deadline() {
        use std::cell::Cell;
        let word = std::sync::atomic::AtomicU32::new(1);
        let continuous = Cell::new(0i64);
        let calls = Cell::new(0);
        let slept = Cell::new(false);
        let result = super::wait_shared_with(
            &word,
            1,
            std::time::Duration::from_millis(2),
            || continuous.get(),
            |_, _, ns| {
                super::wait_on_with(ns, super::MACOS_WAIT_SLICE_NS, |timeout| {
                    calls.set(calls.get() + 1);
                    if !slept.replace(true) {
                        // CLOCK_MONOTONIC_RAW advances during sleep; the Mach-absolute timeout does not.
                        continuous.set(continuous.get() + 10_000_000_000);
                    }
                    // The kernel wake is one millisecond late after its bounded timeout.
                    continuous.set(continuous.get() + timeout as i64 + 1_000_000);
                });
            },
        );
        assert!(!result);
        assert_eq!(calls.get(), 1);
        assert!(continuous.get() <= 10_000_000_000 + super::MACOS_WAIT_SLICE_NS as i64 + 1_000_000);
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn wait_slice_handles_zero_and_large_timeouts() {
        let (slice, long) = (super::MACOS_WAIT_SLICE_NS, super::MACOS_LONG_WAIT_NS);
        for (input, bound, expected) in [
            (0, slice, 1), (1, slice, 1), (slice, slice, slice), (slice + 1, slice, slice),
            (0, long, 1), (long, long, long), (u64::MAX, long, long),
        ] {
            let mut got = 0;
            super::wait_on_with(input, bound, |timeout| got = timeout);
            assert_eq!(got, expected, "input {input}, bound {bound}");
        }
    }
}
