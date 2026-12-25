// SPDX-License-Identifier: AGPL-3.0-or-later
//! sys.rs on Windows (RFC 0041 step 7; Worker.cpp's and worker_main.cpp's _WIN32 branches): the engine's socket is
//! Winsock's AF_UNIX, which the worker connects to at the path it was started with; handles (the page-file mappings, one
//! auto-reset event per cross-process word) cross as values, which the worker duplicates out of the engine (its socket's
//! peer); a cross-process wait is the word checked, then a wait on its event. A crash ends the process with the
//! exception's status, which the engine reads the signal back from. Declared here by hand, as sys.rs declares its own.
#![allow(non_snake_case)]
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use std::sync::OnceLock;
use std::time::Duration;

pub type Socket = usize; // a SOCKET
/// A handle received from the engine, its value.
pub type Fd = isize;
/// An auto-reset event's handle: what a cross-process word's waits and wakes go through.
pub type Event = usize;
pub(crate) type Handle = *mut c_void;

// The CRT's (MSVC's numbers): the engine reads them back from a block's crashed.
pub const SIGABRT: c_int = 22;
pub const SIGILL: c_int = 4;
pub const SIGFPE: c_int = 8;
pub const SIGSEGV: c_int = 11;
const SIG_DFL: usize = 0;

const WSAETIMEDOUT: c_int = 10060;
pub(crate) const SIO_AF_UNIX_GETPEERPID: u32 = 0x5800_0100; // _WSAIOR(IOC_VENDOR, 256)
pub(crate) const POLLIN: i16 = 0x0300; // POLLRDNORM | POLLRDBAND
const AF_UNIX: c_int = 1;
const SOCK_STREAM: c_int = 1;
const WSA_FLAG_OVERLAPPED: u32 = 0x01;
const WSA_FLAG_NO_HANDLE_INHERIT: u32 = 0x80;
pub(crate) const INVALID_SOCKET: usize = usize::MAX;
pub(crate) const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
const PROCESS_DUP_HANDLE: u32 = 0x40;
const DUPLICATE_SAME_ACCESS: u32 = 2;
pub(crate) const INFINITE: u32 = u32::MAX;

#[repr(C)]
pub(crate) struct PollFd {
    pub fd: usize,
    pub events: i16,
    pub revents: i16,
}
#[repr(C)]
pub(crate) struct SockaddrUn {
    family: u16,
    path: [u8; 108],
}
#[repr(C)]
struct ExceptionRecord {
    code: u32, // the rest unread
}
#[repr(C)]
struct ExceptionPointers {
    record: *const ExceptionRecord,
    context: *mut c_void,
}

#[link(name = "ws2_32")]
extern "system" {
    fn send(s: usize, buffer: *const c_char, length: c_int, flags: c_int) -> c_int;
    fn recv(s: usize, buffer: *mut c_char, length: c_int, flags: c_int) -> c_int;
    fn WSAPoll(fds: *mut PollFd, count: u32, milliseconds: c_int) -> c_int;
    fn WSAGetLastError() -> c_int;
    fn WSAIoctl(
        s: usize,
        code: u32,
        input: *const c_void,
        inputs: u32,
        output: *mut c_void,
        outputs: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
        routine: *mut c_void,
    ) -> c_int;
    fn WSAStartup(version: u16, data: *mut [u64; 64]) -> c_int;
    fn WSASocketW(family: c_int, kind: c_int, protocol: c_int, info: *mut c_void, group: u32, flags: u32) -> usize;
    fn connect(s: usize, address: *const SockaddrUn, length: c_int) -> c_int;
    fn closesocket(s: usize) -> c_int;
}
extern "system" {
    fn CloseHandle(h: Handle) -> i32;
    fn MapViewOfFile(h: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut c_void;
    fn UnmapViewOfFile(view: *const c_void) -> i32;
    fn VirtualQuery(address: *const c_void, info: *mut [usize; 6], length: usize) -> usize;
    fn VirtualLock(address: *const c_void, bytes: usize) -> i32;
    fn VirtualUnlock(address: *const c_void, bytes: usize) -> i32;
    fn GetProcessWorkingSetSize(process: Handle, least: *mut usize, most: *mut usize) -> i32;
    fn SetProcessWorkingSetSize(process: Handle, least: usize, most: usize) -> i32;
    fn SetProcessInformation(process: Handle, class: c_int, information: *const c_void, size: u32) -> i32;
    fn GetLastError() -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn DuplicateHandle(from_process: Handle, from: Handle, to_process: Handle, to: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentThread() -> Handle;
    fn WaitForSingleObject(h: Handle, milliseconds: u32) -> u32;
    fn SetEvent(h: Handle) -> i32;
    fn QueryPerformanceCounter(count: *mut i64) -> i32;
    fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
    fn QueryThreadCycleTime(thread: Handle, cycles: *mut u64) -> i32;
    fn GetSystemInfo(info: *mut [u32; 12]);
    fn TerminateProcess(process: Handle, code: u32) -> i32;
    fn SetUnhandledExceptionFilter(filter: Option<unsafe extern "system" fn(*const ExceptionPointers) -> i32>) -> usize;
    fn SetErrorMode(mode: u32) -> u32;
}
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(milliseconds: u32) -> u32;
}
#[link(name = "avrt")]
extern "system" {
    fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> Handle;
    fn AvSetMmThreadPriority(h: Handle, priority: c_int) -> i32;
}
extern "C" {
    fn signal(number: c_int, handler: usize) -> usize;
    fn raise(number: c_int) -> c_int;
}

pub fn write_all(socket: Socket, mut data: &[u8]) -> Result<(), String> {
    while !data.is_empty() {
        // SAFETY: the bytes are ours to read.
        let n = unsafe { send(socket, data.as_ptr().cast(), data.len().min(c_int::MAX as usize) as c_int, 0) };
        if n <= 0 {
            return Err("Plugin worker connection lost".into());
        }
        data = &data[n as usize..];
    }
    Ok(())
}
/// As write_all: on Windows the engine's socket has a send timeout (SO_SNDTIMEO), which bounds each send instead.
// shortcut: each send bounded, not the whole message by `deadline`; upgrade with WSAPoll and a non-blocking socket.
pub fn write_by(socket: Socket, data: &[u8], _deadline: i64) -> Result<(), String> {
    write_all(socket, data)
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
    // SAFETY: the bytes are ours to write.
    let n = unsafe { recv(socket, data.as_mut_ptr().cast(), data.len().min(c_int::MAX as usize) as c_int, 0) };
    // SAFETY: a plain call.
    if n < 0 && unsafe { WSAGetLastError() } == WSAETIMEDOUT {
        return Err("Plugin worker did not answer in time".into()); // SO_RCVTIMEO's
    }
    if n <= 0 {
        return Err(if n == 0 { "Plugin worker connection closed" } else { "Plugin worker connection lost" }.into());
    }
    Ok(n as usize)
}
/// A handle's value in the engine, which the worker duplicates out of the engine's process (its socket's peer).
pub fn receive_descriptor(socket: Socket) -> Result<Fd, String> {
    static ENGINE: OnceLock<usize> = OnceLock::new();
    let engine = *ENGINE.get_or_init(|| {
        let (mut peer, mut bytes) = (0u32, 0u32);
        // SAFETY: our socket, our out words.
        let asked = unsafe {
            WSAIoctl(socket, SIO_AF_UNIX_GETPEERPID, std::ptr::null(), 0, (&raw mut peer).cast(), 4, &mut bytes, std::ptr::null_mut(), std::ptr::null_mut())
        };
        // SAFETY: a plain call.
        if asked != 0 {
            0
        } else {
            unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, peer) as usize }
        }
    });
    let mut value = [0u8; 8];
    read_all(socket, &mut value)?;
    let mut own: Handle = std::ptr::null_mut();
    // SAFETY: the engine's handle duplicated into this process.
    let duplicated = engine != 0
        && unsafe {
            DuplicateHandle(engine as Handle, i64::from_ne_bytes(value) as isize as Handle, GetCurrentProcess(), &mut own, 0, 0, DUPLICATE_SAME_ACCESS)
        } != 0;
    if !duplicated {
        return Err("No shared memory from the engine".into());
    }
    Ok(own as Fd)
}
/// The event the engine sends after a shared mapping: the doorbell's ring, a node's done.
pub fn receive_event(socket: Socket) -> Result<Event, String> {
    receive_descriptor(socket).map(|h| h as Event)
}
pub fn close_event(event: Event) {
    if event != 0 {
        // SAFETY: an event of ours.
        unsafe { CloseHandle(event as Handle) };
    }
}
/// WSAPoll for input on one socket, as it returns; an error is not an interruption here.
pub fn poll_in(socket: Socket, milliseconds: c_int) -> Result<c_int, bool> {
    let mut p = PollFd { fd: socket, events: POLLIN, revents: 0 };
    // SAFETY: one pollfd, ours.
    let n = unsafe { WSAPoll(&mut p, 1, milliseconds) };
    if n < 0 {
        return Err(false);
    }
    Ok(n)
}

/// A view of the whole mapping received, and its size; the handle closed. `least` the size it must have, else `small`.
pub fn map_shared(fd: Fd, least: usize, small: &str) -> Result<(*mut u8, usize), String> {
    // SAFETY: the mapping's handle, ours, closed once viewed.
    let view = unsafe { MapViewOfFile(fd as Handle, FILE_MAP_ALL_ACCESS, 0, 0, 0) };
    let mut about = [0usize; 6]; // MEMORY_BASIC_INFORMATION: its RegionSize the fourth word
                                 // SAFETY: our view, our struct.
    let bytes = if !view.is_null() && unsafe { VirtualQuery(view, &mut about, size_of_val(&about)) } != 0 { about[3] } else { 0 };
    // SAFETY: as above.
    unsafe { CloseHandle(fd as Handle) };
    if view.is_null() {
        return Err("Cannot map shared memory".into());
    }
    if bytes < least {
        unmap(view.cast(), bytes);
        return Err(small.into());
    }
    Ok((view.cast(), bytes))
}
/// As map_shared, viewing only `bytes` of it (the doorbell; a view past the mapping's end fails).
pub fn map_part(fd: Fd, bytes: usize, failed: &str) -> Result<*mut u8, String> {
    // SAFETY: as map_shared.
    let view = unsafe { MapViewOfFile(fd as Handle, FILE_MAP_ALL_ACCESS, 0, 0, bytes) };
    // SAFETY: as above.
    unsafe { CloseHandle(fd as Handle) };
    if view.is_null() {
        return Err(failed.into());
    }
    Ok(view.cast())
}
pub fn unmap(memory: *mut u8, _bytes: usize) {
    // SAFETY: a view of ours.
    unsafe { UnmapViewOfFile(memory.cast()) };
}
pub fn page_size() -> usize {
    let mut info = [0u32; 12]; // SYSTEM_INFO: dwPageSize the second word
                               // SAFETY: our struct.
    unsafe { GetSystemInfo(&mut info) };
    info[1] as usize
}

/// The futex's contract over an auto-reset event: the word checked, then a wait for the time left. A wake that found no one
/// waiting leaves the event set, which costs the next wait a spurious pass, not a missed wake. The timeout is whole
/// milliseconds and runs up to one late even at 1 ms timer resolution: so the wait ends a millisecond early and the rest is
/// spun, or a wait to a block's deadline would overrun it. False when the time ran out.
pub fn wait_shared(word: &AtomicU32, value: u32, timeout: Duration, event: Event) -> bool {
    let until = steady_ns().saturating_add(timeout.as_nanos().min(i64::MAX as u128) as i64);
    while word.load(Acquire) == value {
        let left = until - steady_ns();
        if left <= 0 {
            return false;
        }
        let ms = left / 1_000_000;
        if ms >= 2 {
            // SAFETY: the word's event, open while the word is shared.
            unsafe { WaitForSingleObject(event as Handle, (ms - 1).min(i64::from(INFINITE - 1)) as u32) };
        } else {
            relax();
        }
    }
    true
}

/// As wait_shared; Windows already bounds the short real-time wait in wait_shared.
pub fn wait_shared_realtime(word: &AtomicU32, value: u32, timeout: Duration, event: Event) -> bool {
    wait_shared(word, value, timeout, event)
}
pub fn wake(_: &AtomicU32, event: Event) {
    // SAFETY: as in wait_shared.
    unsafe { SetEvent(event as Handle) };
}

/// MMCSS's Pro Audio task at critical priority: the thread joins the multimedia scheduler's real-time class for as long as
/// it lives. The period is the scheduler's to know from the task.
pub fn make_realtime(_period_us: f64, _slot: i32) -> bool {
    let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
    let mut index = 0u32;
    // SAFETY: our task name and index; the thread's own characteristics.
    unsafe {
        let joined = AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index);
        !joined.is_null() && AvSetMmThreadPriority(joined, 2) != 0 // AVRT_PRIORITY_CRITICAL
    }
}

/// steady_clock's time, nanoseconds, as MSVC's computes it from the performance counter: the engine's clock.
pub fn steady_ns() -> i64 {
    let (mut frequency, mut count) = (1i64, 0i64);
    // SAFETY: our words.
    unsafe {
        QueryPerformanceFrequency(&mut frequency);
        QueryPerformanceCounter(&mut count);
    }
    let frequency = frequency.max(1);
    count / frequency * 1_000_000_000 + count % frequency * 1_000_000_000 / frequency
}
/// The TSC against the performance counter over 5 ms, once (Worker.cpp's secondsPerCycle). shortcut: Windows says not to
/// turn cycle counts into time; they are the invariant TSC's on the x86-64 machines Oscairn runs on. Check again for ARM64
/// Windows.
pub(crate) fn seconds_per_cycle() -> f64 {
    static SECONDS: OnceLock<f64> = OnceLock::new();
    *SECONDS.get_or_init(|| {
        let (mut frequency, mut from, mut to) = (1i64, 0i64, 0i64);
        // SAFETY: our words; the time-stamp counter read.
        unsafe {
            QueryPerformanceFrequency(&mut frequency);
            QueryPerformanceCounter(&mut from);
            let start = std::arch::x86_64::_rdtsc();
            loop {
                QueryPerformanceCounter(&mut to);
                if to - from >= frequency / 200 {
                    break;
                }
            }
            (to - from) as f64 / frequency as f64 / (std::arch::x86_64::_rdtsc() - start) as f64
        }
    })
}
/// The calling thread's CPU time in nanoseconds (0 if it cannot be read): its cycles, since GetThreadTimes moves only at
/// the clock tick (15.6 ms).
pub fn thread_cpu_ns() -> i64 {
    let mut cycles = 0u64;
    // SAFETY: this thread, our word.
    if unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) } == 0 {
        return 0;
    }
    (cycles as f64 * seconds_per_cycle() * 1e9) as i64
}
/// Faults and switches per thread: not counted here.
pub fn thread_usage() -> Option<[u64; 3]> {
    None
}
/// A spinning thread's pause between polls.
#[inline]
pub fn relax() {
    std::hint::spin_loop();
}

// ---- Crashes ----

/// The status Windows gives the exception a signal stands for, which the engine reads the signal back from.
fn crash_status(signal: c_int) -> u32 {
    match signal {
        SIGSEGV => 0xC000_0005, // STATUS_ACCESS_VIOLATION
        SIGILL => 0xC000_001D,  // STATUS_ILLEGAL_INSTRUCTION
        SIGFPE => 0xC000_0090,  // STATUS_FLOAT_INVALID_OPERATION
        _ => 0xC000_0409,       // STATUS_STACK_BUFFER_OVERRUN: abort's, and a fast fail's
    }
}
/// The signal an exception's status stands for (Worker.cpp's crashSignal, as the engine reads it); 0 for an exit code.
pub(crate) fn crash_signal(status: u32) -> c_int {
    if status & 0x8000_0000 == 0 {
        return 0;
    }
    match status {
        0xC000_0005 | 0xC000_0006 | 0xC000_00FD | 0xC000_008C => SIGSEGV, // access, in-page, stack, bounds
        0xC000_001D | 0xC000_0096 => SIGILL,
        0xC000_008D..=0xC000_0095 => SIGFPE,
        _ => SIGABRT,
    }
}
static MARK: AtomicUsize = AtomicUsize::new(0);
/// An exception no one handled, on any thread (the CRT's signals reach only the threads it started): the blocks marked,
/// the process ended with the exception's status.
unsafe extern "system" fn unhandled(e: *const ExceptionPointers) -> i32 {
    // SAFETY: the system's pointers, read if there.
    let status = unsafe { e.as_ref().and_then(|e| e.record.as_ref()).map_or(0xC000_0005, |r| r.code) };
    let mark = MARK.load(SeqCst);
    if mark != 0 {
        // SAFETY: on_crash's function.
        let mark: extern "C" fn(c_int) = unsafe { std::mem::transmute::<usize, extern "C" fn(c_int)>(mark) };
        mark(match crash_signal(status) {
            0 => SIGSEGV,
            s => s,
        });
    }
    // SAFETY: plain calls.
    unsafe { TerminateProcess(GetCurrentProcess(), status) };
    0 // EXCEPTION_CONTINUE_SEARCH
}
/// The crash handler on the CRT's crash signals, and `mark` for an exception nothing handled; the cycle rate measured now,
/// not in the audio thread's first block.
pub fn on_crash(handler: extern "C" fn(c_int), mark: extern "C" fn(c_int)) {
    for number in [SIGABRT, SIGSEGV, SIGILL, SIGFPE] {
        // SAFETY: a handler of the right type.
        unsafe { signal(number, handler as usize) };
    }
    MARK.store(mark as usize, SeqCst);
    // SAFETY: our filter.
    unsafe { SetUnhandledExceptionFilter(Some(unhandled)) };
    seconds_per_cycle();
}
/// Ended with the status Windows gives the exception (a CRT signal left to its default would exit with 3, an exit, not a
/// crash).
pub fn die_of(number: c_int) {
    // SAFETY: plain calls.
    unsafe {
        TerminateProcess(GetCurrentProcess(), crash_status(number));
        signal(number, SIG_DFL);
        raise(number);
    }
}

// ---- The process's setup (worker_main.cpp) ----

pub fn ignore_tick_signal() {}
#[cfg(test)]
pub fn ignore_broken_pipes() {}
/// No error dialog for a crash or a missing file (the engine sees the exit and restarts the worker).
pub fn prepare() {
    // SAFETY: a plain call. SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX.
    unsafe { SetErrorMode(0x0001 | 0x0002 | 0x8000) };
}
/// The system timer at 1 ms for this process's life (Windows 10 2004 on: per process), not 15.6: the engine's waits for its
/// workers, theirs for it and a plugin's sleeps otherwise round up to the tick, several block periods. And neither that nor
/// the processor's speed is taken back from a process without a window in sight (Windows 11; refused by an older one, which
/// takes nothing back).
fn fine_timer() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // PROCESS_POWER_THROTTLING_STATE: version 1, the bits decided here, their state (off). Apart, since a Windows that
        // does not know the second refuses the whole call. EXECUTION_SPEED, then IGNORE_TIMER_RESOLUTION.
        for bit in [1u32, 4] {
            let state = [1u32, bit, 0];
            // SAFETY: this process, our structure and its size; ProcessPowerThrottling (4).
            unsafe { SetProcessInformation(GetCurrentProcess(), 4, state.as_ptr().cast(), size_of_val(&state) as u32) };
        }
        // SAFETY: a plain call.
        unsafe { timeBeginPeriod(1) };
    });
}
fn startup() -> Result<(), String> {
    static STARTED: OnceLock<c_int> = OnceLock::new();
    let mut data = [0u64; 64]; // a WSADATA's room
                               // SAFETY: Winsock 2.2, our struct.
    match *STARTED.get_or_init(|| unsafe { WSAStartup(0x0202, &mut data) }) {
        0 => Ok(()),
        e => Err(format!("WSAStartup failed ({e})")),
    }
}
/// A blocking AF_UNIX socket, not inherited by processes started later.
pub(crate) fn new_socket() -> Result<Socket, String> {
    startup()?;
    // SAFETY: plain calls.
    let s = unsafe { WSASocketW(AF_UNIX, SOCK_STREAM, 0, std::ptr::null_mut(), 0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT) };
    if s == INVALID_SOCKET {
        // SAFETY: a plain call.
        return Err(format!("socket failed (error {})", unsafe { WSAGetLastError() }));
    }
    Ok(s)
}
pub(crate) fn address(path: &str) -> Result<SockaddrUn, String> {
    if !std::path::Path::new(path).is_absolute() || path.contains('\0') || path.len() >= 108 {
        return Err("Unix socket requires an absolute path that fits sun_path".into());
    }
    let mut a = SockaddrUn { family: AF_UNIX as u16, path: [0; 108] };
    a.path[..path.len()].copy_from_slice(path.as_bytes());
    Ok(a)
}
/// The engine's socket: a connection to the path it listens at for this worker (local::acceptChild takes it).
pub fn engine_socket(path: &str) -> Result<Socket, String> {
    let a = address(path)?;
    let s = new_socket()?;
    // SAFETY: our socket and address.
    if unsafe { connect(s, &a, size_of::<SockaddrUn>() as c_int) } != 0 {
        // SAFETY: plain calls.
        let e = unsafe { WSAGetLastError() };
        // SAFETY: ours to close.
        unsafe { closesocket(s) };
        return Err(format!("connect Unix socket failed (error {e})"));
    }
    Ok(s)
}
pub fn disable_transparent_huge_pages(_: &str) {}
/// The process's minimum working set, which bounds what it can lock, raised (or lowered) by `bytes`.
fn grow_working_set(bytes: isize) -> bool {
    let (mut least, mut most) = (0usize, 0usize);
    // SAFETY: this process, our words.
    unsafe {
        if GetProcessWorkingSetSize(GetCurrentProcess(), &mut least, &mut most) == 0 {
            return false;
        }
        SetProcessWorkingSetSize(GetCurrentProcess(), least.saturating_add_signed(bytes), most.saturating_add_signed(bytes)) != 0
    }
}
/// Read and set in two calls: one thread at a time.
static WORKING_SET: std::sync::Mutex<()> = std::sync::Mutex::new(());
const PAGE: usize = 4096; // x86-64's

/// `ranges` (address, bytes) kept in memory, as mlock's; the bytes that could not be, and the last error. Off the audio
/// thread.
fn lock_ranges(ranges: &[(usize, usize)]) -> (usize, u32) {
    let _held = WORKING_SET.lock().unwrap_or_else(|e| e.into_inner());
    let room = |bytes: usize| (bytes + 2 * PAGE) as isize; // the pages its ends are in
    let all: isize = ranges.iter().map(|r| room(r.1)).sum();
    let grown = grow_working_set(all);
    let (mut missed, mut error) = (0, 0);
    for &(address, bytes) in ranges {
        // SAFETY: VirtualLock only faults in and pins pages, and refuses those that are not there.
        if unsafe { VirtualLock(address as *const c_void, bytes) } == 0 {
            // SAFETY: a plain call.
            error = unsafe { GetLastError() };
            missed += bytes;
            if grown {
                grow_working_set(-room(bytes));
            }
        }
    }
    (missed, error)
}
/// mlock: `data` kept in memory; whether it is. Off the audio thread.
pub fn lock_memory<T>(data: &[T]) -> bool {
    size_of_val(data) == 0 || lock_ranges(&[(data.as_ptr() as usize, size_of_val(data))]).0 == 0
}
/// munlock, for what `lock_memory` locked.
pub fn unlock_memory<T>(data: &[T]) {
    let bytes = size_of_val(data);
    let _held = WORKING_SET.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: pages of our own.
    if bytes != 0 && unsafe { VirtualUnlock(data.as_ptr().cast(), bytes) } != 0 {
        grow_working_set(-((bytes + 2 * PAGE) as isize));
    }
}
/// The process's own memory now: its committed private pages and its programs' and libraries' (not mapped files or shared
/// blocks), those that can be read.
fn own_memory() -> Vec<(usize, usize)> {
    const SYSTEM: std::ops::Range<usize> = 0x7FFE_0000..0x7FFF_0000; // the kernel's shared data, in every process: always there
    let mut found = Vec::new();
    let (mut at, mut m) = (0usize, [0usize; 6]); // MEMORY_BASIC_INFORMATION: base .. size (3), state and protection (4), type (5)
    // SAFETY: a query takes any address; our structure, its size.
    while unsafe { VirtualQuery(at as *const c_void, &mut m, size_of::<[usize; 6]>()) } != 0 {
        let (base, size, state, protection, kind) = (m[0], m[3], m[4] as u32, (m[4] >> 32) as u32, m[5] as u32);
        let own = kind == 0x2_0000 || kind == 0x100_0000; // MEM_PRIVATE, MEM_IMAGE
        // MEM_COMMIT, neither PAGE_NOACCESS nor PAGE_GUARD
        if state == 0x1000 && own && protection & 0x101 == 0 && !SYSTEM.contains(&base) {
            found.push((base, size));
        }
        match base.checked_add(size) {
            Some(next) if next > at => at = next,
            _ => break,
        }
    }
    found
}
/// Linux's: nothing is locked here once the process has started.
pub fn unlock_stack() {}
/// plugin_host.cpp's applyMemoryPolicy: at reliability instrument and above, the memory there is now locked. What could not
/// be done: Windows has no MCL_FUTURE and no out-of-memory order. The engine and each worker call this once at their start,
/// so `fine_timer` is here, whatever the level.
pub fn apply_memory_policy(_: i32) -> String {
    let _ = steady_ns();
    fine_timer();
    let level = std::env::var("OSCAIRN_RELIABILITY").unwrap_or_default();
    if level != "instrument" && level != "pass-through" {
        return String::new();
    }
    let (missed, error) = lock_ranges(&own_memory());
    let now = if missed == 0 { String::new() } else { format!("{} KiB of memory not locked (error {error}); ", missed >> 10) };
    format!("{now}future memory not locked and no out-of-memory order: Windows has neither")
}

// ---- The engine's side, for the replay (WorkerHost.cpp's on Windows) ----

#[cfg(test)]
extern "system" {
    fn bind(s: usize, address: *const SockaddrUn, length: c_int) -> c_int;
    fn listen(s: usize, backlog: c_int) -> c_int;
    fn accept(s: usize, address: *mut c_void, length: *mut c_int) -> usize;
    fn CreateFileMappingW(file: Handle, security: *mut c_void, protection: u32, high: u32, low: u32, name: *const u16) -> Handle;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
}
pub fn close_socket(socket: Socket) {
    // SAFETY: ours to close.
    unsafe { closesocket(socket) };
}
/// A handle's value passed to the worker, which duplicates it out of this process.
pub fn send_descriptor(socket: Socket, handle: Fd) -> Result<(), String> {
    write_all(socket, &(handle as i64).to_ne_bytes())
}
/// A worker program started with the path this process listens at for it, and its connection (WorkerHost's spawn).
#[cfg(test)]
pub fn start_worker(program: &str) -> std::io::Result<(std::process::Child, Socket)> {
    use std::sync::atomic::AtomicU32;
    static MADE: AtomicU32 = AtomicU32::new(0);
    let other = |e: String| std::io::Error::other(e);
    let path = std::env::temp_dir().join(format!("oscairn-replay-{}-{}.sock", std::process::id(), MADE.fetch_add(1, Relaxed)));
    let path = path.to_string_lossy().into_owned();
    let a = address(&path).map_err(other)?;
    let listener = new_socket().map_err(other)?;
    // SAFETY: our socket and address.
    if unsafe { bind(listener, &a, size_of::<SockaddrUn>() as c_int) } != 0 || unsafe { listen(listener, 4) } != 0 {
        close_socket(listener);
        return Err(other("cannot listen".into()));
    }
    let child = std::process::Command::new(program).arg(&path).spawn();
    // SAFETY: our listener; the one connection is the child's.
    let s = if child.is_ok() { unsafe { accept(listener, std::ptr::null_mut(), std::ptr::null_mut()) } } else { INVALID_SOCKET };
    close_socket(listener);
    let _ = std::fs::remove_file(&path);
    let child = child?;
    if s == INVALID_SOCKET {
        return Err(other("the worker did not connect".into()));
    }
    Ok((child, s))
}
/// A page-file mapping shared with a worker, and the event of its word (the doorbell's ring, the block's done).
#[cfg(test)]
pub struct Mapping {
    pub memory: *mut u8,
    pub bytes: usize,
    pub event: Event,
    handle: Handle,
}
#[cfg(test)]
impl Mapping {
    pub fn new(bytes: usize) -> Mapping {
        // SAFETY: a committed mapping of our size (PAGE_READWRITE | SEC_COMMIT), its view, an auto-reset event.
        unsafe {
            let handle =
                CreateFileMappingW(-1isize as Handle, std::ptr::null_mut(), 0x04 | 0x0800_0000, (bytes as u64 >> 32) as u32, bytes as u32, std::ptr::null());
            assert!(!handle.is_null(), "a mapping");
            let memory = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, bytes);
            assert!(!memory.is_null(), "its view");
            let event = CreateEventW(std::ptr::null_mut(), 0, 0, std::ptr::null()) as Event;
            Mapping { memory: memory.cast(), bytes, event, handle }
        }
    }
    /// The mapping and its event passed to the worker, as the engine passes them.
    pub fn send(&self, socket: Socket) -> Result<(), String> {
        send_descriptor(socket, self.handle as Fd)?;
        send_descriptor(socket, self.event as Fd)
    }
}
#[cfg(test)]
impl Drop for Mapping {
    fn drop(&mut self) {
        unmap(self.memory, self.bytes);
        close_event(self.event);
        // SAFETY: ours.
        unsafe { CloseHandle(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_buffer_past_the_default_working_set_is_locked_and_let_go() {
        let data = vec![1u8; 16 << 20]; // the default minimum, which bounds what can be locked, is 50 pages
        assert!(lock_memory(&data));
        unlock_memory(&data);
        assert!(lock_memory::<u8>(&[]));
    }
    #[test]
    fn the_process_s_own_memory_is_found() {
        let (heap, local) = (vec![1u8; 1 << 20], 1u8);
        let own = own_memory();
        let held = |at: usize| own.iter().any(|&(base, size)| (base..base + size).contains(&at));
        assert!(held(heap.as_ptr() as usize) && held(&local as *const u8 as usize) && held(own_memory as fn() -> Vec<(usize, usize)> as usize));
        assert!(!held(0x7FFE_0000));
    }
}
