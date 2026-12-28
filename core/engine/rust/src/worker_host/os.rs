// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the engine side of the plugin workers asks of the system, POSIX (WorkerHost.cpp's calls): a worker started on a
//! socket pair, the shared blocks made, the receive timeout, the child reaped or killed, its memory and CPU time read, and
//! the cgroup files. Declared by hand, as worker/sys.rs declares the worker's (no libc crate is vendored). The socket's
//! framing, descriptors and the cross-process wait are worker/sys.rs's, shared with the worker.
#![allow(non_camel_case_types)]
use crate::worker::sys::{self, Socket};
use std::collections::BTreeSet;
use std::ffi::{c_char, c_int, c_void, CString};
use std::os::fd::AsRawFd;
use std::sync::Mutex;

pub type Pid = c_int;
pub const SIGKILL: c_int = 9;
const WNOHANG: c_int = 1;
#[cfg(target_vendor = "apple")]
const WEXITED_NOWAIT: c_int = 0x04 | 0x20;
#[cfg(not(target_vendor = "apple"))]
const WEXITED_NOWAIT: c_int = 0x04 | 0x0100_0000;
const SPAWN_SETPGROUP: i16 = 2; // POSIX_SPAWN_SETPGROUP

#[cfg(target_vendor = "apple")]
const O_FLAGS: (c_int, c_int) = (0x200, 0x800); // O_CREAT, O_EXCL
#[cfg(not(target_os = "linux"))]
const O_RDWR: c_int = 2;
#[cfg(target_os = "linux")]
const SOCKET_OPTIONS: (c_int, c_int, c_int) = (1, 20, 21); // SOL_SOCKET, SO_RCVTIMEO, SO_SNDTIMEO
#[cfg(target_vendor = "apple")]
const SOCKET_OPTIONS: (c_int, c_int, c_int) = (0xffff, 0x1006, 0x1005);

extern "C" {
    #[cfg(not(target_os = "linux"))]
    fn shm_open(name: *const c_char, flags: c_int, ...) -> c_int;
    #[cfg(not(target_os = "linux"))]
    fn shm_unlink(name: *const c_char) -> c_int;
    fn ftruncate(fd: c_int, length: i64) -> c_int;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn mmap(address: *mut c_void, length: usize, protection: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> c_int;
    fn setsockopt(socket: c_int, level: c_int, name: c_int, value: *const c_void, length: u32) -> c_int;
    fn socketpair(domain: c_int, kind: c_int, protocol: c_int, pair: *mut [c_int; 2]) -> c_int;
    fn posix_spawn(
        pid: *mut Pid,
        path: *const c_char,
        actions: *const c_void,
        attributes: *const c_void,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> c_int;
    fn posix_spawn_file_actions_init(actions: *mut c_void) -> c_int;
    fn posix_spawn_file_actions_destroy(actions: *mut c_void) -> c_int;
    fn posix_spawn_file_actions_adddup2(actions: *mut c_void, from: c_int, to: c_int) -> c_int;
    fn posix_spawnattr_init(attributes: *mut c_void) -> c_int;
    fn posix_spawnattr_destroy(attributes: *mut c_void) -> c_int;
    fn posix_spawnattr_setflags(attributes: *mut c_void, flags: i16) -> c_int;
    fn waitpid(pid: Pid, status: *mut c_int, options: c_int) -> Pid;
    fn waitid(kind: c_int, id: u32, info: *mut c_void, options: c_int) -> c_int;
    fn kill(pid: Pid, signal: c_int) -> c_int;
    fn getpid() -> Pid;
}
#[cfg(target_vendor = "apple")]
extern "C" {
    static environ: *const *const c_char;
    fn posix_spawn_file_actions_addinherit_np(actions: *mut c_void, fd: c_int) -> c_int;
}
#[cfg(target_os = "linux")]
extern "C" {
    fn strerror(n: c_int) -> *const c_char;
    fn posix_fallocate(fd: c_int, offset: i64, length: i64) -> c_int;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn clock_getcpuclockid(pid: Pid, clock: *mut c_int) -> c_int;
}

pub fn pid() -> Pid {
    // SAFETY: no arguments.
    unsafe { getpid() }
}
#[cfg(target_os = "linux")]
fn error_text(n: c_int) -> String {
    // SAFETY: strerror's string, copied at once.
    unsafe { std::ffi::CStr::from_ptr(strerror(n)) }.to_string_lossy().into_owned()
}

/// Held from making a descriptor until it is close-on-exec, and around each spawn: a worker started by another thread
/// meanwhile (a supervisor's restart beside a load) inherited another worker's socket, so that worker's death closed
/// nothing and a request to it waited out the whole reply timeout (control-performance-switch-stress-hosts hung).
pub static DESCRIPTORS: Mutex<()> = Mutex::new(());
fn descriptors() -> super::Held<'static, ()> {
    super::lock(&DESCRIPTORS)
}

/// The workers started here and not reaped yet, which alone are signaled: a pid once reaped may be another process's.
static CHILDREN: Mutex<BTreeSet<Pid>> = Mutex::new(BTreeSet::new());
fn children() -> super::Held<'static, BTreeSet<Pid>> {
    super::lock(&CHILDREN)
}
/// The workers started here and not reaped yet.
pub fn child_pids() -> Vec<Pid> {
    children().iter().copied().collect()
}

/// A worker program started on a socket pair, in a process group of its own, which ends with it (reap, kill_process): the
/// engine's end, and its pid. The worker's end reaches it as descriptor 3, and nothing else does: a descriptor another part
/// of the process left inheritable (a popen's pipe) kept open in a worker
/// for its life would hold that pipe or socket open after its owner closed it. Its arguments: "3", the policy's memory
/// limit (an address-space backstop on Linux) and its slot; then, unless `user` is 0, the user it becomes and its folder.
/// On Linux its environment is only what a plugin's process needs (isolated::environment).
/// `capture`: its output is a pipe, whose read end is given back; else it is the engine's.
pub fn spawn(program: &str, limit: &str, slot: &str, user: u32, folder: &std::path::Path, capture: bool) -> Result<(Socket, Pid, Option<std::io::PipeReader>), String> {
    let fail = || format!("Cannot start plugin worker {program}");
    let path = CString::new(program).map_err(|_| fail())?;
    let args = [CString::new("3").unwrap_or_default(), CString::new(limit).unwrap_or_default(), CString::new(slot).unwrap_or_default()];
    let own = [CString::new(user.to_string()).unwrap_or_default(), CString::new(folder.as_os_str().as_encoded_bytes()).map_err(|_| fail())?];
    let mut argv = [path.as_ptr(), args[0].as_ptr(), args[1].as_ptr(), args[2].as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null()];
    if user != 0 {
        (argv[4], argv[5]) = (own[0].as_ptr(), own[1].as_ptr());
    }
    #[cfg(target_os = "linux")]
    let kept: Vec<CString> = oscairn_clap_host::isolated::environment()
        .filter_map(|(name, value)| CString::new([name.as_encoded_bytes(), b"=", value.as_encoded_bytes()].concat()).ok())
        .collect();
    #[cfg(target_os = "linux")]
    let environment: Vec<*const c_char> = kept.iter().map(|v| v.as_ptr()).chain([std::ptr::null()]).collect();
    let _held = descriptors();
    let mut pair = [-1; 2];
    // SAFETY: AF_UNIX, SOCK_STREAM, our pair; then F_SETFD FD_CLOEXEC on each, and on macOS SO_NOSIGPIPE.
    unsafe {
        if socketpair(1, 1, 0, &mut pair) != 0 {
            return Err("Cannot create a worker socket".into());
        }
        for fd in pair {
            fcntl(fd, 2, 1 as c_int);
            #[cfg(target_vendor = "apple")]
            {
                let one: c_int = 1;
                setsockopt(fd, 0xffff, 0x1022, (&one as *const c_int).cast(), 4);
            }
        }
    }
    let (from, to) = if capture { std::io::pipe().ok() } else { None }.unzip(); // with no pipe to be had, the engine's output
    let mut actions = [0u64; 32]; // posix_spawn_file_actions_t: 8 bytes on macOS, 80 on glibc
    let mut attributes = [0u64; 64]; // posix_spawnattr_t: 8 bytes on macOS, 336 on glibc
    let mut pid: Pid = 0;
    // SAFETY: the spawn's objects are ours, initialized before use and destroyed after; argv and environ end in null.
    let spawned = unsafe {
        let a = actions.as_mut_ptr().cast::<c_void>();
        let t = attributes.as_mut_ptr().cast::<c_void>();
        posix_spawn_file_actions_init(a);
        if let Some(to) = &to {
            posix_spawn_file_actions_adddup2(a, to.as_raw_fd(), 1);
            posix_spawn_file_actions_adddup2(a, to.as_raw_fd(), 2);
        }
        posix_spawn_file_actions_adddup2(a, pair[1], 3);
        posix_spawnattr_init(t);
        #[cfg(not(target_vendor = "apple"))]
        posix_spawnattr_setflags(t, SPAWN_SETPGROUP); // group 0, the default: one of its own
        #[cfg(target_vendor = "apple")]
        {
            for std in 0..3 {
                posix_spawn_file_actions_addinherit_np(a, std);
            }
            posix_spawnattr_setflags(t, SPAWN_SETPGROUP | 0x4000); // POSIX_SPAWN_CLOEXEC_DEFAULT
        }
        #[cfg(target_os = "linux")]
        {
            // glibc 2.34's: looked up, so the engine still runs on an older one (which closes nothing more, as before).
            let closefrom = dlsym(std::ptr::null_mut(), c"posix_spawn_file_actions_addclosefrom_np".as_ptr());
            if !closefrom.is_null() {
                let closefrom: unsafe extern "C" fn(*mut c_void, c_int) -> c_int = std::mem::transmute(closefrom);
                closefrom(a, 4);
            }
        }
        #[cfg(target_os = "linux")]
        let environ = environment.as_ptr();
        let n = posix_spawn(&mut pid, path.as_ptr(), a, t, argv.as_ptr(), environ);
        posix_spawnattr_destroy(t);
        posix_spawn_file_actions_destroy(a);
        close(pair[1]);
        n
    };
    if spawned != 0 {
        sys::close_socket(pair[0]);
        return Err(fail());
    }
    children().insert(pid);
    Ok((pair[0], pid, from))
}
/// The user the next worker runs as and the folder that is its own. On Linux the folder is made here, no one else's to open,
/// in one of the engine's that the worker cannot write to, so that it cannot put a link to another folder in its place; the
/// user is, of a root engine, one apart from the engine's and from the other workers', else the engine's own. Elsewhere 0, for
/// the engine's, and `folder` as named, which the first record makes.
/// shortcut: a user is given again after 378 workers, so two alive that far apart share one; count those in use if a device
/// ever runs that many.
pub fn worker_user(folder: std::path::PathBuf) -> Result<(u32, std::path::PathBuf), String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::{chown, DirBuilderExt, PermissionsExt};
        extern "C" {
            fn geteuid() -> u32;
        }
        static WORKERS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        // SAFETY: no arguments.
        let engine = unsafe { geteuid() };
        let users = oscairn_clap_host::isolated::PLUGIN_USERS;
        let user = if engine == 0 { users.start + WORKERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % users.len() as u32 } else { engine };
        let own = folder.join("own");
        let make = |f: &std::path::Path| std::fs::DirBuilder::new().mode(0o700).create(f); // one taken is refused, never used
        let made = make(&folder)
            .and_then(|()| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o711))) // the worker passes through
            .and_then(|()| make(&own))
            .and_then(|()| if engine == 0 { chown(&own, Some(user), Some(user)) } else { Ok(()) });
        made.map(|()| (user, own)).map_err(|e| format!("Cannot make a plugin worker's folder: {e}"))
    }
    #[cfg(not(target_os = "linux"))]
    Ok((0, folder))
}
/// SO_RCVTIMEO and SO_SNDTIMEO in seconds.
pub fn receive_timeout(socket: Socket, seconds: i64) {
    let t = [seconds, 0i64]; // timeval: tv_sec, then tv_usec (an int on macOS, zero either way)
                             // SAFETY: our timeval, its size.
    unsafe { setsockopt(socket, SOCKET_OPTIONS.0, SOCKET_OPTIONS.1, t.as_ptr().cast(), 16) };
    // The same for sends, so a worker that stops reading cannot hold one for good.
    // SAFETY: as above.
    unsafe { setsockopt(socket, SOCKET_OPTIONS.0, SOCKET_OPTIONS.2, t.as_ptr().cast(), 16) };
}

/// A shared mapping of `bytes`, made by name and unlinked at once, close-on-exec, its pages taken (Linux: with /dev/shm
/// full the plugin is refused here, not the engine ended by SIGBUS at the first write to a page tmpfs cannot give): the
/// descriptor and the memory.
fn shared(name: &str, bytes: usize, what: &str, reserve: bool) -> Result<(c_int, *mut u8), String> {
    let name = CString::new(name).map_err(|_| format!("Cannot create {what}"))?;
    #[cfg(target_os = "linux")]
    let fd = {
        extern "C" {
            fn memfd_create(name: *const c_char, flags: u32) -> c_int;
        }
        // SAFETY: our name; MFD_CLOEXEC | MFD_ALLOW_SEALING. Atomically close-on-exec, so no lock against spawns.
        let fd = unsafe { memfd_create(name.as_ptr(), 1 | 2) };
        if fd < 0 {
            return Err(format!("Cannot create {what}"));
        }
        fd
    };
    #[cfg(not(target_os = "linux"))]
    let fd = {
        let _held = descriptors();
        // SAFETY: our name; O_CREAT | O_EXCL | O_RDWR, mode 0600; then F_SETFD FD_CLOEXEC.
        let fd = unsafe { shm_open(name.as_ptr(), O_FLAGS.0 | O_FLAGS.1 | O_RDWR, 0o600 as c_int) };
        if fd < 0 {
            return Err(format!("Cannot create {what}"));
        }
        // SAFETY: ours.
        unsafe { fcntl(fd, 2, 1 as c_int) };
        // SAFETY: our name.
        unsafe { shm_unlink(name.as_ptr()) };
        fd
    };
    let failed = |text: String| {
        // SAFETY: ours.
        unsafe { close(fd) };
        Err(text)
    };
    // SAFETY: our descriptor.
    if unsafe { ftruncate(fd, bytes as i64) } != 0 {
        return failed(format!("Cannot size {what}"));
    }
    let _ = reserve;
    #[cfg(target_os = "linux")]
    if reserve {
        // SAFETY: our descriptor.
        let e = unsafe { posix_fallocate(fd, 0, bytes as i64) };
        if e != 0 {
            return failed(format!("Cannot reserve {what}: {}", error_text(e)));
        }
    }
    // The worker holds this descriptor too: sealed at its size, it cannot shrink the file under the engine's mapping, which
    // would end the engine with SIGBUS at its next touch. (macOS refuses ftruncate on a sized shared memory object.)
    #[cfg(target_os = "linux")]
    // SAFETY: our descriptor; F_ADD_SEALS, F_SEAL_SEAL | F_SEAL_SHRINK | F_SEAL_GROW.
    if unsafe { fcntl(fd, 1033, (1 | 2 | 4) as c_int) } != 0 {
        return failed(format!("Cannot seal {what}"));
    }
    // SAFETY: a shared read-write mapping of our descriptor's whole length.
    let memory = unsafe { mmap(std::ptr::null_mut(), bytes, 3, 1, fd, 0) };
    if memory as isize == -1 {
        return failed(format!("Cannot map {what}"));
    }
    Ok((fd, memory.cast()))
}
/// A shared mapping let go, and its descriptor.
pub fn unshare(fd: c_int, memory: *mut u8, bytes: usize) {
    // SAFETY: ours, mapped by shared() at this size.
    unsafe {
        if !memory.is_null() {
            munmap(memory.cast(), bytes);
        }
        if fd >= 0 {
            close(fd);
        }
    }
}

/// waitpid's: the pid when it ended (with its status), 0 while it runs, -1 for none. What the worker's plugins started and
/// left in its process group ends with it.
pub fn reap(pid: Pid, wait: bool) -> (Pid, c_int) {
    let options = if wait { 0 } else { WNOHANG };
    // siginfo_t, 128 bytes at most, aligned as its pointers. Its third int, si_code: CLD_EXITED, CLD_KILLED or CLD_DUMPED (1 to 3) for
    // one that ended. 0 while the process runs, but macOS also tells of one only stopped (CLD_STOPPED), though not asked to.
    let mut info = [0u64; 32];
    let seen = loop {
        // SAFETY: P_PID, our buffer. The ended worker is left to waitpid below, so its number stays its own until the group is gone.
        let n = unsafe { waitid(1, pid as u32, info.as_mut_ptr().cast(), WEXITED_NOWAIT | options) };
        if n == 0 && !(1..=3).contains(&(info[1] as u32)) {
            if !wait {
                return (0, 0);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        } else if n == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            break n;
        }
    };
    let mut c = children();
    if seen == 0 && c.remove(&pid) {
        // SAFETY: a signal to the group our child leads, not reaped yet.
        unsafe { kill(-pid, SIGKILL) };
    }
    let mut status = 0;
    // SAFETY: our status.
    let n = unsafe { waitpid(pid, &mut status, options) };
    (n, status)
}
/// A signal to a worker and what it started, unless it was reaped.
pub fn kill_process(pid: Pid, signal: c_int) -> bool {
    let c = children();
    // SAFETY: signals to our child and the group it was started to lead (a plugin may have left it), unreaped under the lock.
    c.contains(&pid) && unsafe {
        kill(-pid, signal);
        kill(pid, signal) == 0
    }
}
/// A status's signal, when the child ended by one (WIFSIGNALED, WTERMSIG); else None.
pub fn signal_of(status: c_int) -> Option<c_int> {
    let s = status & 0x7f;
    (s != 0 && s != 0x7f).then_some(s)
}
/// WEXITSTATUS.
pub fn exit_of(status: c_int) -> c_int {
    (status >> 8) & 0xff
}

/// A /proc file of the worker's, read whole; empty where it cannot be read.
#[cfg(target_os = "linux")]
pub fn proc_text(pid: Pid, name: &str) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/{name}")).unwrap_or_default()
}
#[cfg(any(target_os = "linux", test))]
/// Linux: resident less the file pages it held at its start, `start_file`, which all workers share (workerOwnBytes).
pub fn own_bytes(statm: &str, start_file: u64, page: u64) -> u64 {
    let mut fields = statm.split_ascii_whitespace().map(|f| f.parse::<u64>());
    let (Some(Ok(_size)), Some(Ok(resident)), Some(Ok(shared))) = (fields.next(), fields.next(), fields.next()) else { return 0 };
    if page == 0 {
        return 0;
    }
    (resident - resident.min(shared).min(start_file / page)) * page
}
#[cfg(any(target_os = "linux", test))]
/// The file pages a status file says are resident ("RssFile:  6725 kB"), in bytes (residentFileBytes).
pub fn resident_file_bytes(status: &str) -> u64 {
    let Some(at) = status.find("RssFile:") else { return 0 };
    let rest = status[at + 8..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().unwrap_or(0) * 1024
}

/// A worker's memory (macOS: its physical footprint, compressed pages included, clean code not; Linux: own_bytes) and CPU
/// time in seconds; zero memory when it cannot be read.
pub fn usage(pid: Pid, start_file: u64) -> (u64, f64) {
    #[cfg(target_vendor = "apple")]
    {
        let _ = start_file;
        extern "C" {
            fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
        }
        let mut ri = [0u64; 64]; // rusage_info_v0: uuid (16 bytes), user_time, system_time, ... phys_footprint (byte 72)
                                 // SAFETY: RUSAGE_INFO_V0 into a buffer larger than it.
        if unsafe { proc_pid_rusage(pid, 0, ri.as_mut_ptr().cast()) } != 0 {
            return (0, 0.0);
        }
        let (numer, denom) = sys::timebase(); // the times are in Mach ticks on Apple silicon
        (ri[9], (ri[2] + ri[3]) as f64 * numer as f64 / denom as f64 * 1e-9)
    }
    #[cfg(target_os = "linux")]
    {
        let memory = own_bytes(&proc_text(pid, "statm"), start_file, sys::page_size() as u64);
        let mut clock = 0;
        // SAFETY: our clock id. Nanoseconds; /proc's clock ticks are too coarse for a light plugin.
        let cpu = if unsafe { clock_getcpuclockid(pid, &mut clock) } == 0 { sys::clock(clock) as f64 * 1e-9 } else { 0.0 };
        (memory, cpu)
    }
}

/// The CPUs this process may run on (its affinity on Linux), at least 1 (usableCores).
pub fn usable_cores() -> u32 {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn sched_getaffinity(pid: c_int, size: usize, set: *mut [u64; 16]) -> c_int;
        }
        let mut set = [0u64; 16];
        // SAFETY: our set, its size.
        if unsafe { sched_getaffinity(0, size_of::<[u64; 16]>(), &mut set) } == 0 {
            return set.iter().map(|w| w.count_ones()).sum::<u32>().max(1);
        }
    }
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32).max(1)
}

/// A file of a cgroup's, written whole; false where it could not be.
#[cfg(target_os = "linux")]
pub fn put(file: &std::path::Path, text: &str) -> bool {
    std::fs::write(file, text).is_ok()
}

/// A worker's doorbell: its mapping's descriptor, the memory and (Windows) its event.
pub fn doorbell(name: &str, bytes: usize) -> Result<(i64, *mut u8, sys::Event), String> {
    let (fd, memory) = shared(name, bytes, "a worker's doorbell", false)?;
    Ok((i64::from(fd), memory, 0))
}
pub fn undoorbell(fd: i64, memory: *mut u8, bytes: usize, _event: sys::Event) {
    unshare(fd as c_int, memory, bytes);
}
/// A node's shared block, its pages taken: as doorbell.
pub fn block(name: &str, bytes: usize) -> Result<(i64, *mut u8, sys::Event), String> {
    let (fd, memory) = shared(name, bytes, "worker shared memory", true)?;
    Ok((i64::from(fd), memory, 0))
}
pub fn unblock(fd: i64, memory: *mut u8, bytes: usize, _event: sys::Event) {
    unshare(fd as c_int, memory, bytes);
}
/// A mapping handed to the worker (SCM_RIGHTS; on Windows the handle's value, then its event's).
pub fn send_mapping(socket: Socket, fd: i64, _event: sys::Event) -> Result<(), String> {
    sys::send_descriptor(socket, fd as c_int)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A number a worker had may be another process's once the worker was reaped: that one is never signaled.
    #[test]
    fn a_process_that_is_no_worker_here_is_not_signaled() {
        let (socket, pid, _) = spawn("/usr/bin/true", "0", "-1", 0, std::path::Path::new("/"), false).unwrap();
        assert_eq!(reap(pid, true).0, pid);
        sys::close_socket(socket);
        assert!(!kill_process(pid, 0));
        let mut other = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let signaled = kill_process(other.id() as Pid, SIGKILL);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let ended = other.try_wait().unwrap();
        let _ = other.kill();
        let _ = other.wait();
        assert!(!signaled && ended.is_none());
    }
    /// A worker stopped (a debugger, a busy machine's test) and let go on has not ended: it is not reaped, nor killed for it.
    #[test]
    fn a_stopped_worker_is_not_taken_for_an_ended_one() {
        const STOP_CONT: (c_int, c_int) = if cfg!(target_vendor = "apple") { (17, 19) } else { (19, 18) };
        let (socket, pid, _full) = spawn("/bin/cat", "/dev/zero", "/dev/null", 0, std::path::Path::new("/"), true).unwrap(); // waits, its pipe full
        for signal in [STOP_CONT.0, STOP_CONT.1] {
            assert!(kill_process(pid, signal));
            for _ in 0..50 {
                assert_eq!(reap(pid, false), (0, 0), "after signal {signal}");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert!(kill_process(pid, SIGKILL));
        let (seen, status) = reap(pid, true);
        assert_eq!((seen, signal_of(status)), (pid, Some(SIGKILL)));
        sys::close_socket(socket);
    }
    #[test]
    fn memory_readings() {
        assert_eq!(own_bytes("100 40 10 0 0 0 0", 4096 * 4, 4096), 36 * 4096); // the file pages it began with, at most its shared ones
        assert_eq!(own_bytes("100 40 10 0 0 0 0", 4096 * 20, 4096), 30 * 4096);
        assert_eq!(own_bytes("100 40", 0, 4096), 0);
        assert_eq!(resident_file_bytes("VmRSS:\t 9 kB\nRssFile:  6725 kB\n"), 6725 * 1024);
        assert_eq!(resident_file_bytes("VmRSS: 9 kB"), 0);
    }
}
