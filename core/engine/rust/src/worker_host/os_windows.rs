// SPDX-License-Identifier: AGPL-3.0-or-later
//! os.rs on Windows (RFC 0041; WorkerHost.cpp's _WIN32 branches): a worker is started suspended, put in the workers' Job
//! Object and let go, with the path of a listener of the moment as its first argument, and its connection taken only from
//! it (its pid, as the socket's peer); the shared blocks are committed page-file mappings, each with the auto-reset event
//! of its word; waitpid, kill and the usage go through the process handle kept by pid. Declared by hand, as
//! worker/sys_windows.rs declares the worker's.
#![allow(non_snake_case)]
use crate::worker::sys::{self, Handle, SockaddrUn, Socket};
use std::collections::BTreeMap;
use std::ffi::{c_int, c_void};
use std::sync::{Mutex, OnceLock};

pub type Pid = c_int;
pub const SIGKILL: c_int = 9;
const WAIT_OBJECT_0: u32 = 0;
const FIONBIO: i32 = 0x8004_667E_u32 as i32;

#[link(name = "ws2_32")]
extern "system" {
    fn bind(s: usize, address: *const SockaddrUn, length: c_int) -> c_int;
    fn listen(s: usize, backlog: c_int) -> c_int;
    fn accept(s: usize, address: *mut c_void, length: *mut c_int) -> usize;
    fn ioctlsocket(s: usize, command: i32, argument: *mut u32) -> c_int;
    fn setsockopt(s: usize, level: c_int, name: c_int, value: *const c_void, length: c_int) -> c_int;
    fn WSAPoll(fds: *mut sys::PollFd, count: u32, milliseconds: c_int) -> c_int;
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
}
extern "system" {
    fn CloseHandle(h: Handle) -> i32;
    fn CreateFileMappingW(file: Handle, security: *mut c_void, protection: u32, high: u32, low: u32, name: *const u16) -> Handle;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn MapViewOfFile(h: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut c_void;
    fn UnmapViewOfFile(view: *const c_void) -> i32;
    fn WaitForSingleObject(h: Handle, milliseconds: u32) -> u32;
    fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
    fn TerminateProcess(process: Handle, code: u32) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentProcessId() -> u32;
    fn DuplicateHandle(from_process: Handle, from: Handle, to_process: Handle, to: *mut Handle, access: u32, inherit: i32, options: u32) -> i32;
    fn GetStdHandle(which: u32) -> Handle;
    fn GetConsoleWindow() -> Handle;
    fn GetLastError() -> u32;
    fn CreateProcessW(
        application: *const u16,
        command: *mut u16,
        process_security: *mut c_void,
        thread_security: *mut c_void,
        inherit: i32,
        flags: u32,
        environment: *mut c_void,
        directory: *const u16,
        startup: *mut StartupInfoEx,
        information: *mut ProcessInformation,
    ) -> i32;
    fn InitializeProcThreadAttributeList(list: *mut c_void, count: u32, flags: u32, size: *mut usize) -> i32;
    fn UpdateProcThreadAttribute(
        list: *mut c_void,
        flags: u32,
        attribute: usize,
        value: *const c_void,
        size: usize,
        previous: *mut c_void,
        returned: *mut usize,
    ) -> i32;
    fn DeleteProcThreadAttributeList(list: *mut c_void);
    fn ResumeThread(thread: Handle) -> u32;
    fn CreateJobObjectW(security: *mut c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(job: Handle, class: c_int, information: *const c_void, size: u32) -> i32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn K32GetProcessMemoryInfo(process: Handle, counters: *mut [usize; 10], size: u32) -> i32;
    fn QueryProcessCycleTime(process: Handle, cycles: *mut u64) -> i32;
    fn DeleteFileW(path: *const u16) -> i32;
    fn GetTempPathW(size: u32, buffer: *mut u16) -> u32;
    fn GetTickCount64() -> u64;
}
/// STARTUPINFOEXW, x64.
#[repr(C)]
struct StartupInfoEx {
    cb: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    numbers: [u32; 8], // dwX to dwFlags (flags the last)
    show_window: u16,
    reserved2_size: u16,
    reserved2: *mut u8,
    standard: [Handle; 3],
    attributes: *mut c_void,
}
#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    pid: u32,
    tid: u32,
}

pub fn pid() -> Pid {
    // SAFETY: no arguments.
    unsafe { GetCurrentProcessId() as Pid }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Held around each spawn, as on POSIX: only the standard handles are inherited (the handle list), the rest never.
pub static DESCRIPTORS: Mutex<()> = Mutex::new(());
/// A worker's process handle, and the Job Object of its own that limits its memory (0: none).
#[derive(Clone, Copy)]
struct Child {
    process: usize,
    job: usize,
}
/// The workers started here by pid, each with its handle, which reap, kill and usage go through (so a pid is never taken for
/// another process's once reaped); reap closes it.
static CHILDREN: Mutex<BTreeMap<Pid, Child>> = Mutex::new(BTreeMap::new());
fn children() -> std::sync::MutexGuard<'static, BTreeMap<Pid, Child>> {
    CHILDREN.lock().unwrap_or_else(|e| e.into_inner())
}
/// The workers started here and not reaped yet.
pub fn child_pids() -> Vec<Pid> {
    children().keys().copied().collect()
}

/// A job's extended limits (JOBOBJECT_EXTENDED_LIMIT_INFORMATION, 144 bytes: LimitFlags at byte 16, ProcessMemoryLimit at
/// 112): those of `flags`, a process's commit at most `memory` where they say so.
fn set_limits(job: Handle, flags: u32, memory: u64) -> bool {
    let mut limits = [0u8; 144];
    limits[16..20].copy_from_slice(&flags.to_ne_bytes());
    limits[112..120].copy_from_slice(&memory.to_ne_bytes());
    // SAFETY: our job, our structure, its size.
    unsafe { SetInformationJobObject(job, 9, limits.as_ptr().cast(), 144) != 0 }
}
/// Every worker in one Job Object, which ends them as the engine ends (its handle, never closed, closes with the engine).
fn worker_job() -> Handle {
    static JOB: OnceLock<usize> = OnceLock::new();
    *JOB.get_or_init(|| {
        // SAFETY: a new job, ours to close.
        unsafe {
            let mut j = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            if !j.is_null() && !set_limits(j, 0x2000, 0) {
                CloseHandle(j);
                j = std::ptr::null_mut();
            }
            if j.is_null() {
                eprintln!("oscairn: no Job Object for the plugin workers (error {}): they outlive the engine until their socket closes", GetLastError());
            }
            j as usize
        }
    }) as Handle
}
/// A Job Object of `process`'s own, within the workers' (which it is in already: the outer job comes first), for
/// `limit_memory`; 0, said, when there is none.
fn own_job(process: Handle, pid: u32) -> usize {
    // SAFETY: a new job, ours to close; the child's handle.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if !job.is_null() && AssignProcessToJobObject(job, process) != 0 {
            return job as usize;
        }
        eprintln!("oscairn: no memory limit from Windows for plugin worker {pid} (error {}): the supervisor's reading alone limits it", GetLastError());
        if !job.is_null() {
            CloseHandle(job);
        }
        0
    }
}
/// The worker's commit refused past four times `limit` (0: none), as Linux's address-space backstop: for allocations faster
/// than the supervisor, which holds it to the limit itself and says why it ended.
pub fn limit_memory(pid: Pid, limit: u64) {
    let c = children(); // the job stays open while it is set
    let Some(job) = c.get(&pid).map(|c| c.job).filter(|&job| job != 0) else { return };
    let flags = if limit != 0 { 0x100 } else { 0 }; // JOB_OBJECT_LIMIT_PROCESS_MEMORY
    if !set_limits(job as Handle, flags, limit.saturating_mul(4)) {
        // SAFETY: a plain call.
        eprintln!("oscairn: plugin worker {pid}'s memory limit not set (error {})", unsafe { GetLastError() });
    }
}
/// Started suspended, put in the job, then let go; its first argument the path it connects to. Inherits only its standard
/// handles. shortcut: the paths go through UTF-16 from UTF-8, as the worker's argv comes back: an ASCII install and
/// temporary folder until a non-ASCII one is tried.
fn start_worker(program: &str, path: &str, limit: &str, slot: &str) -> Result<ProcessInformation, String> {
    let mut line = wide(&format!("\"{program}\" \"{path}\" {limit} {slot}"));
    let application = wide(program);
    // SAFETY: zeros are a valid STARTUPINFOEXW; each call below is given our own structures, sized as it asks.
    unsafe {
        let mut info: StartupInfoEx = std::mem::zeroed();
        info.cb = size_of::<StartupInfoEx>() as u32;
        let mut inherited: Vec<Handle> = Vec::new();
        for (i, which) in [-10i32, -11, -12].into_iter().enumerate() {
            let h = GetStdHandle(which as u32);
            if !h.is_null() && h as isize != -1 && DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &mut info.standard[i], 0, 1, 2) != 0 {
                inherited.push(info.standard[i]);
            }
        }
        if !inherited.is_empty() {
            info.numbers[7] = 0x100; // STARTF_USESTDHANDLES
        }
        let mut size = 0usize;
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        let mut attributes = vec![0u64; size.div_ceil(8).max(1)];
        info.attributes = attributes.as_mut_ptr().cast();
        let listed = InitializeProcThreadAttributeList(info.attributes, 1, 0, &mut size) != 0;
        let mut started: ProcessInformation = std::mem::zeroed();
        let flags = 0x4 | 0x0008_0000 | if GetConsoleWindow().is_null() { 0x0800_0000 } else { 0 }; // suspended, extended, no window
        let ok = listed
            && (inherited.is_empty()
                || UpdateProcThreadAttribute(
                    info.attributes,
                    0,
                    0x0002_0002,
                    inherited.as_ptr().cast(),
                    inherited.len() * size_of::<Handle>(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) != 0)
            && CreateProcessW(
                application.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                i32::from(!inherited.is_empty()),
                flags,
                std::ptr::null_mut(),
                std::ptr::null(),
                &mut info,
                &mut started,
            ) != 0;
        let error = GetLastError();
        if listed {
            DeleteProcThreadAttributeList(info.attributes);
        }
        for h in inherited {
            CloseHandle(h);
        }
        if !ok {
            return Err(format!("CreateProcess failed (error {error})"));
        }
        let job = worker_job();
        if !job.is_null() && AssignProcessToJobObject(job, started.process) == 0 {
            eprintln!("oscairn: plugin worker {} not in the workers' Job Object (error {})", started.pid, GetLastError());
        }
        ResumeThread(started.thread);
        CloseHandle(started.thread);
        Ok(started)
    }
}
/// The temporary path a worker connects to (local_transport.cpp's temporaryEndpoint).
fn endpoint() -> String {
    static SERIAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let mut folder = [0u16; 261];
    // SAFETY: our buffer, its size.
    let n = unsafe { GetTempPathW(261, folder.as_mut_ptr()) } as usize;
    let folder = String::from_utf16_lossy(&folder[..n.min(260)]);
    // SAFETY: plain calls.
    let (id, tick) = unsafe { (GetCurrentProcessId(), GetTickCount64()) };
    format!("{folder}oscairn-{id}-{}-{tick}.sock", SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}
/// Non-blocking, as local_transport's configure, until the engine makes it blocking (SO_RCVTIMEO's timeouts are a
/// blocking socket's).
fn blocking(s: Socket, yes: bool) {
    let mut on = u32::from(!yes);
    // SAFETY: our socket.
    unsafe { ioctlsocket(s, FIONBIO, &mut on) };
}
/// The connection of the child process `pid` (local::acceptChild): another process of this user could connect first.
fn accept_child(listener: Socket, process: Handle, pid: u32, timeout_ms: i64) -> Result<Socket, String> {
    let deadline = sys::steady_ns() + timeout_ms * 1_000_000;
    loop {
        // SAFETY: the child's handle.
        if unsafe { WaitForSingleObject(process, 0) } == WAIT_OBJECT_0 {
            return Err("the child process exited before it connected".into());
        }
        if sys::steady_ns() > deadline {
            return Err("the child process did not connect in time".into());
        }
        let mut p = sys::PollFd { fd: listener, events: sys::POLLIN, revents: 0 };
        // SAFETY: one pollfd, ours.
        if unsafe { WSAPoll(&mut p, 1, 20) } <= 0 {
            continue;
        }
        // SAFETY: our listener.
        let accepted = unsafe { accept(listener, std::ptr::null_mut(), std::ptr::null_mut()) };
        if accepted == sys::INVALID_SOCKET {
            continue;
        }
        let mut peer = 0u32;
        let mut bytes = 0u32;
        // SAFETY: our socket, our output.
        let asked = unsafe {
            WSAIoctl(
                accepted,
                sys::SIO_AF_UNIX_GETPEERPID,
                std::ptr::null(),
                0,
                (&mut peer as *mut u32).cast(),
                4,
                &mut bytes,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if asked == 0 && peer == pid {
            return Ok(accepted);
        }
        sys::close_socket(accepted);
    }
}
/// A worker program started on a connection of its own: the engine's end, and its pid.
/// shortcut: its output stays the engine's, so it is in the engine's ring, not one of its own; give it a pipe in the handle
/// list (start_worker) when a Windows plugin's prints must be told apart.
pub fn spawn(program: &str, limit: &str, slot: &str, _user: u32, _folder: &std::path::Path, _capture: bool) -> Result<(Socket, Pid, Option<std::io::PipeReader>), String> {
    let fail = |e: String| format!("Cannot start plugin worker {program}: {e}");
    let path = endpoint();
    let address = sys::address(&path).map_err(fail)?;
    let listener = sys::new_socket().map_err(fail)?;
    let gone = |listener: Socket| {
        sys::close_socket(listener);
        // SAFETY: our path.
        unsafe { DeleteFileW(wide(&path).as_ptr()) };
    };
    // SAFETY: our socket and address.
    if unsafe { bind(listener, &address, size_of::<SockaddrUn>() as c_int) } != 0 || unsafe { listen(listener, 4) } != 0 {
        gone(listener);
        return Err(fail("cannot listen for the worker".into()));
    }
    blocking(listener, false);
    let started = {
        let _held = DESCRIPTORS.lock().unwrap_or_else(|e| e.into_inner());
        start_worker(program, &path, limit, slot)
    };
    let started = match started {
        Ok(s) => s,
        Err(e) => {
            gone(listener);
            return Err(fail(e));
        }
    };
    let socket = accept_child(listener, started.process, started.pid, 30_000);
    gone(listener);
    let socket = match socket {
        Ok(s) => s,
        Err(e) => {
            // SAFETY: the child's handle, ours.
            unsafe {
                TerminateProcess(started.process, 128 + SIGKILL as u32);
                WaitForSingleObject(started.process, sys::INFINITE);
                CloseHandle(started.process);
            }
            return Err(fail(e));
        }
    };
    blocking(socket, true);
    let pid = started.pid as Pid;
    let child = Child { process: started.process as usize, job: own_job(started.process, started.pid) };
    children().insert(pid, child);
    Ok((socket, pid, None))
}

/// POSIX's worker_user: every worker runs as the engine's user here.
pub fn worker_user(folder: std::path::PathBuf) -> Result<(u32, std::path::PathBuf), String> {
    Ok((0, folder))
}
/// SO_RCVTIMEO: a DWORD of milliseconds.
pub fn receive_timeout(socket: Socket, seconds: i64) {
    let ms = (seconds * 1000) as u32;
    // SAFETY: our socket, our value.
    unsafe { setsockopt(socket, 0xffff, 0x1006, (&ms as *const u32).cast(), 4) };
    // SO_SNDTIMEO too, so a worker that stops reading cannot hold a send for good. SAFETY: as above.
    unsafe { setsockopt(socket, 0xffff, 0x1005, (&ms as *const u32).cast(), 4) };
}

/// A committed page-file mapping (SEC_COMMIT: a full page file refuses the plugin here rather than faulting at a first
/// write), not inherited; its view; and the auto-reset event of its word.
fn mapping(bytes: usize, made: &str, mapped: &str) -> Result<(i64, *mut u8, sys::Event), String> {
    // SAFETY: plain calls on our own objects.
    unsafe {
        let h = CreateFileMappingW(-1isize as Handle, std::ptr::null_mut(), 0x04 | 0x0800_0000, (bytes as u64 >> 32) as u32, bytes as u32, std::ptr::null());
        let event = CreateEventW(std::ptr::null_mut(), 0, 0, std::ptr::null());
        if h.is_null() || event.is_null() {
            if !h.is_null() {
                CloseHandle(h);
            }
            if !event.is_null() {
                CloseHandle(event);
            }
            return Err(made.into());
        }
        let memory = MapViewOfFile(h, sys::FILE_MAP_ALL_ACCESS, 0, 0, bytes);
        if memory.is_null() {
            CloseHandle(h);
            CloseHandle(event);
            return Err(mapped.into());
        }
        Ok((h as i64, memory.cast(), event as sys::Event))
    }
}
fn unmapping(h: i64, memory: *mut u8, event: sys::Event) {
    // SAFETY: ours, made by mapping().
    unsafe {
        if !memory.is_null() {
            UnmapViewOfFile(memory.cast());
        }
        if h > 0 {
            CloseHandle(h as Handle);
        }
        if event != 0 {
            CloseHandle(event as Handle);
        }
    }
}
pub fn doorbell(_name: &str, bytes: usize) -> Result<(i64, *mut u8, sys::Event), String> {
    mapping(bytes, "Cannot map a worker's doorbell", "Cannot map a worker's doorbell")
}
pub fn undoorbell(fd: i64, memory: *mut u8, _bytes: usize, event: sys::Event) {
    unmapping(fd, memory, event);
}
pub fn block(_name: &str, bytes: usize) -> Result<(i64, *mut u8, sys::Event), String> {
    mapping(bytes, "Cannot create worker shared memory", "Cannot map worker shared memory")
}
pub fn unblock(fd: i64, memory: *mut u8, _bytes: usize, event: sys::Event) {
    unmapping(fd, memory, event);
}
/// The mapping's handle value, then its event's, which the worker duplicates out of the engine.
pub fn send_mapping(socket: Socket, fd: i64, event: sys::Event) -> Result<(), String> {
    sys::send_descriptor(socket, fd as isize)?;
    sys::send_descriptor(socket, event as isize)
}

/// waitpid's: the pid when it ended (its exit code the status), 0 while it runs, -1 for none.
pub fn reap(pid: Pid, wait: bool) -> (Pid, c_int) {
    let Some(Child { process, job }) = children().get(&pid).copied() else { return (-1, 0) };
    // SAFETY: the child's handle, which only reap closes, under the lock below.
    if unsafe { WaitForSingleObject(process as Handle, if wait { sys::INFINITE } else { 0 }) } != WAIT_OBJECT_0 {
        return (0, 0);
    }
    let mut c = children();
    if c.remove(&pid).is_none() {
        return (-1, 0);
    }
    let mut code = 0u32;
    // SAFETY: as above.
    unsafe {
        GetExitCodeProcess(process as Handle, &mut code);
        CloseHandle(process as Handle);
        if job != 0 {
            CloseHandle(job as Handle);
        }
    }
    (pid, code as c_int)
}
/// Ended at once (TerminateProcess with 128 + the signal, as posix_win32.h's kill).
pub fn kill_process(pid: Pid, signal: c_int) -> bool {
    let c = children();
    let Some(&Child { process, .. }) = c.get(&pid) else { return false };
    // SAFETY: the child's handle, held open under the lock.
    unsafe { TerminateProcess(process as Handle, 128 + signal as u32) != 0 }
}
/// A crash is an exception's status (the signal read back), a kill ours (128 + SIGKILL), anything else an exit.
pub fn signal_of(status: c_int) -> Option<c_int> {
    if status == 128 + SIGKILL {
        return Some(SIGKILL);
    }
    let s = sys::crash_signal(status as u32);
    (s != 0).then_some(s)
}
pub fn exit_of(status: c_int) -> c_int {
    status
}

/// Its private commit (what it allocated, mapped files and the shared blocks not), as macOS's footprint; CPU from its cycles
/// (GetProcessTimes moves only at the 15.6 ms clock tick).
pub fn usage(pid: Pid, _start_file: u64) -> (u64, f64) {
    let per_cycle = sys::seconds_per_cycle(); // measured before the lock: the first call takes 5 ms
    let c = children(); // the handle stays open while it is read (reap closes it under the same lock)
    let Some(&Child { process, .. }) = c.get(&pid) else { return (0, 0.0) };
    let mut m = [0usize; 10]; // PROCESS_MEMORY_COUNTERS_EX: cb, then PrivateUsage last
    m[0] = size_of::<[usize; 10]>();
    let mut cycles = 0u64;
    // SAFETY: the child's handle; our structures, their sizes.
    unsafe {
        let memory = if K32GetProcessMemoryInfo(process as Handle, &mut m, size_of::<[usize; 10]>() as u32) != 0 { m[9] as u64 } else { 0 };
        let cpu = if QueryProcessCycleTime(process as Handle, &mut cycles) != 0 { cycles as f64 * per_cycle } else { 0.0 };
        (memory, cpu)
    }
}
pub fn usable_cores() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern "system" {
        fn VirtualAlloc(address: *const c_void, bytes: usize, kind: u32, protection: u32) -> *mut c_void;
        fn VirtualFree(address: *mut c_void, bytes: usize, kind: u32) -> i32;
    }
    /// Whether this process can commit `bytes` more now.
    fn commits(bytes: usize) -> bool {
        // SAFETY: MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE; then let go, MEM_RELEASE.
        unsafe {
            let p = VirtualAlloc(std::ptr::null(), bytes, 0x3000, 0x04);
            !p.is_null() && VirtualFree(p, 0, 0x8000) != 0
        }
    }
    /// This process as its own child, limited to far more than the other tests use.
    #[test]
    fn a_worker_s_commit_is_refused_past_four_times_its_limit() {
        // SAFETY: plain calls.
        let (process, pid) = unsafe { (GetCurrentProcess(), GetCurrentProcessId()) };
        let job = own_job(process, pid);
        assert_ne!(job, 0);
        children().insert(pid as Pid, Child { process: process as usize, job });
        assert!(commits(3 << 30));
        limit_memory(pid as Pid, 512 << 20);
        assert!(!commits(3 << 30), "past 2 GiB");
        assert!(commits(64 << 20));
        limit_memory(pid as Pid, 1 << 30); // a plugin that declares more
        assert!(commits(3 << 30));
        limit_memory(pid as Pid, 0);
        children().remove(&(pid as Pid));
    }
}
