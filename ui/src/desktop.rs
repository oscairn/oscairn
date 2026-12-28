// SPDX-License-Identifier: AGPL-3.0-or-later
//! The desktop app starts the engine itself, as the FANTOM-0's start script does: `oscairn-engine` beside this program
//! (Contents/MacOS in the macOS bundle, the install folder on Linux), on a socket in a private folder of this user's. It
//! is watched by the boot supervisor's rules (devices/roland-fantom0/bundle/oscairn-fantom-boot): an engine that ends
//! unexpectedly is started again, and one that ends a fourth time within a minute is given up, with a calm notice (the
//! shell's banner, `given_up`); the engine plays on for nobody then. Quitting stops it, after the quit question.
//!
//! One instance owns the engine: it holds `engine.sock.lock` (flock) for as long as it runs. Another launch finds the
//! lock held, or an engine already answering on the socket (the owner crashed: its engine plays on), and connects to that
//! engine without starting or stopping one.
//! shortcut: an engine reached this way is not watched or stopped by the second instance, and the owner's quit ends it
//! under any other window; upgrade with attach counting (the engine's `--managed` lease) if two windows become usual.
//!
//! Windows (RFC 0041): the runtime folder is %LOCALAPPDATA%\Oscairn\run, made with a DACL for the user and SYSTEM; the
//! socket is Winsock's AF_UNIX; the lock is LockFileEx (std's `try_lock`, flock elsewhere); and with no signals, a process
//! is asked to stop through its event `Local\oscairn-stop-PID` (hosts/engine/rust/src/main.rs makes the engine's).

use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The engine's options this program passes on from its own command line (hosts/engine/rust/src/options.rs's, and `--plugins`),
/// each with a value; and the flags it takes.
const VALUED: [&str; 20] = [
    "--plugins", "--audio-inputs", "--audio-outputs", "--input-device", "--output-device", "--buffer-frames", "--device-channels", "--sample-rate",
    "--panel-device", "--panel-map", "--keyboard-device", "--keyboard-local", "--input-keys", "--input-key-map", "--controller", "--audio", "--usb-audio", "--usb-audio-out", "--standalone", "--standalone-id",
];
const FLAGS: [&str; 2] = ["--play", "--startup-performance"];

/// The boot supervisor's rule: an engine that ends more than this many times within `WINDOW` is not started again.
const RESTARTS: usize = 3;
const WINDOW: Duration = Duration::from_secs(60);
/// How long a stopping engine has to end after SIGTERM (Windows: its stop event) before SIGKILL (TerminateProcess).
const GRACE: Duration = Duration::from_secs(5);
/// How long an engine that ended has for its last lines to be kept before this program goes on.
const LOG_GRACE: Duration = Duration::from_secs(2);

static GIVEN_UP: AtomicBool = AtomicBool::new(false);

/// The engine ended four times within a minute and is not started again.
pub fn given_up() -> bool {
    GIVEN_UP.load(Ordering::Relaxed)
}

/// What to give the engine: its options out of this program's own arguments, in their order, and the device profile.
pub fn engine_arguments(args: &[String], profile: &str) -> Vec<String> {
    let mut out = vec!["--device-profile".to_string(), profile.to_string()];
    let mut i = 0;
    while i < args.len() {
        if VALUED.contains(&args[i].as_str()) && i + 1 < args.len() {
            out.extend_from_slice(&args[i..i + 2]);
            i += 1;
        } else if FLAGS.contains(&args[i].as_str()) {
            out.push(args[i].clone());
        }
        i += 1;
    }
    out
}

pub struct Engine {
    socket: PathBuf,
    /// Held while this instance owns the engine; the child is the engine this instance started.
    owner: Option<Owner>,
}

struct Owner {
    _lock: File,
    shared: Arc<Shared>,
    watcher: Option<std::thread::JoinHandle<()>>,
}

struct Shared {
    stop: AtomicBool,
    child: Mutex<Option<Running>>,
}

/// An engine and what keeps its output (logs.rs).
struct Running {
    engine: Child,
    log: std::thread::JoinHandle<()>,
}

impl Running {
    /// The engine has ended: its last lines are kept. Not waited for long: the disk may be slow.
    fn kept(self) {
        let until = Instant::now() + LOG_GRACE;
        while Instant::now() < until && !self.log.is_finished() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Engine {
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Whether this instance started the engine (and so stops it).
    pub fn owned(&self) -> bool {
        self.owner.is_some()
    }

    /// Ends the engine this instance started: SIGTERM, SIGKILL after `GRACE`, reaped. An engine reached, not started, is left.
    pub fn stop(&mut self) {
        let Some(mut owner) = self.owner.take() else { return };
        owner.shared.stop.store(true, Ordering::Relaxed);
        if let Some(watcher) = owner.watcher.take() {
            let _ = watcher.join();
        }
        let child = owner.shared.child.lock().unwrap().take();
        if let Some(mut child) = child {
            end(&mut child.engine);
            child.kept();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// SIGTERM (Windows: its stop event), then SIGKILL after `GRACE`; the child reaped.
fn end(child: &mut Child) {
    #[cfg(unix)]
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    #[cfg(windows)]
    windows::ask_to_stop(child.id());
    let until = Instant::now() + GRACE;
    while Instant::now() < until {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// OSCAIRN_RUNTIME_DIR, else the user's runtime folder (Linux), else /tmp/oscairn-UID (Windows: %LOCALAPPDATA%\Oscairn\run):
/// private to this user, as the engine insists.
fn runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OSCAIRN_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return dir.into();
    }
    #[cfg(target_os = "linux")]
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join("oscairn");
    }
    #[cfg(windows)]
    return PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Oscairn").join("run");
    #[cfg(unix)]
    PathBuf::from(format!("/tmp/oscairn-{}", unsafe { libc::geteuid() }))
}

#[cfg(unix)]
fn private_dir(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("the runtime folder {} is not an absolute path", path.display()));
    }
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("cannot make the runtime folder {}: {e}", path.display())),
    }
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.permissions().mode() & 0o077 != 0 {
        return Err(format!("the runtime folder {} must be private and owned by this user", path.display()));
    }
    Ok(())
}

/// Made with a DACL for the user and SYSTEM, as the engine's own private folders (core/control/rust/src/local_transport.rs).
/// shortcut: a folder already there is not checked here; the engine refuses one that is not private, so it ends and is
/// given up with the reason in its log. Check it here (GetNamedSecurityInfoW) if that message proves too far away.
#[cfg(windows)]
fn private_dir(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("the runtime folder {} is not an absolute path", path.display()));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot make {}: {e}", parent.display()))?;
    }
    windows::make_private_dir(path).map_err(|e| format!("cannot make the runtime folder {}: {e}", path.display()))?;
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(format!("the runtime folder {} must be a folder of its own", path.display()));
    }
    Ok(())
}

/// A private file of this user's, made if it is not there.
#[cfg(unix)]
fn private_file(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.permissions().mode() & 0o077 != 0 || meta.nlink() != 1 {
        return Err(format!("{} must be a private regular file", path.display()));
    }
    Ok(file)
}

/// A file in the private runtime folder (its DACL is inherited), not a link to one elsewhere.
#[cfg(windows)]
fn private_file(path: &Path) -> Result<File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000; // O_NOFOLLOW's counterpart
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!("{} must be a private regular file", path.display()));
    }
    Ok(file)
}

fn reachable(socket: &Path) -> bool {
    crate::apps::connect(socket).is_ok()
}

/// The engine beside this program.
fn engine_program() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let engine = exe.parent().map(|d| d.join(format!("oscairn-engine{}", std::env::consts::EXE_SUFFIX))).unwrap_or_default();
    if engine.is_file() {
        Ok(engine)
    } else {
        Err(format!("no engine at {}", engine.display()))
    }
}

fn spawn(engine: &Path, socket: &Path, args: &[String]) -> Result<Running, String> {
    // A socket left by an engine that ended: only under the lock, only a socket.
    #[cfg(unix)]
    if let Ok(meta) = std::fs::symlink_metadata(socket) {
        use std::os::unix::fs::FileTypeExt;
        if meta.file_type().is_socket() && !reachable(socket) {
            let _ = std::fs::remove_file(socket);
        }
    }
    // Windows: an AF_UNIX endpoint is a reparse point, a file type std does not name; remove_file leaves a folder alone.
    #[cfg(windows)]
    if std::fs::symlink_metadata(socket).is_ok() && !reachable(socket) {
        let _ = std::fs::remove_file(socket);
    }
    let (from, out) = crate::logs::pipe().map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let folder = crate::logs::folder_of(socket);
    let mut command = Command::new(engine);
    command.arg("--socket").arg(socket).args(args).stdin(Stdio::null()).stdout(out).stderr(err).env(oscairn_log::FOLDER, &folder);
    #[cfg(unix)]
    command.process_group(0);
    // Its own process group (no console Ctrl-C reaches it), and no console window of its own.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, windows::DETACHED);
    let engine = crate::apps::spawn(&mut command).map_err(|e| format!("the engine did not start: {e}"))?;
    let log = crate::logs::keep_engine(&folder, engine.id(), from);
    Ok(Running { engine, log })
}

/// Starts the engine (or finds the one running) and, when this instance started it, the thread that keeps it running.
/// `on_change` is called when the engine has been given up (the shell shows the notice).
pub fn start(args: Vec<String>, on_change: impl Fn() + Send + 'static) -> Result<Engine, String> {
    let engine = engine_program()?;
    let dir = runtime_dir();
    private_dir(&dir)?;
    let socket = dir.join("engine.sock");
    crate::logs::capture_shell(&crate::logs::folder_of(&socket));
    let lock = private_file(&dir.join("engine.sock.lock"))?;
    let held = lock.try_lock().is_ok(); // flock; LockFileEx on Windows
    if !held || reachable(&socket) {
        return Ok(Engine { socket, owner: None });
    }
    GIVEN_UP.store(false, Ordering::Relaxed);
    let shared = Arc::new(Shared { stop: AtomicBool::new(false), child: Mutex::new(Some(spawn(&engine, &socket, &args)?)) });
    let watcher = {
        let (shared, socket) = (shared.clone(), socket.clone());
        std::thread::spawn(move || watch(&shared, &engine, &socket, &args, on_change))
    };
    Ok(Engine { socket, owner: Some(Owner { _lock: lock, shared, watcher: Some(watcher) }) })
}

/// The boot supervisor's rules, for the engine: an end nobody asked for starts it again; the fourth within a minute gives up.
fn watch(shared: &Shared, engine: &Path, socket: &Path, args: &[String], on_change: impl Fn()) {
    let mut ends: Vec<Instant> = Vec::new();
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        let status = {
            let mut child = shared.child.lock().unwrap();
            match child.as_mut().map(|c| c.engine.try_wait()) {
                Some(Ok(Some(status))) => {
                    if let Some(ended) = child.take() {
                        ended.kept();
                    }
                    status
                }
                _ => continue,
            }
        };
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        eprintln!("<3>oscairn: the engine ended ({status}); see {}", crate::logs::folder_of(socket).join("engine.log").display());
        ends.retain(|t| t.elapsed() < WINDOW);
        ends.push(Instant::now());
        if ends.len() > RESTARTS {
            eprintln!("<3>oscairn: the engine ended {} times within a minute: not started again", ends.len());
            GIVEN_UP.store(true, Ordering::Relaxed);
            on_change();
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        match spawn(engine, socket, args) {
            Ok(c) => *shared.child.lock().unwrap() = Some(c),
            Err(e) => {
                eprintln!("oscairn: {e}");
                GIVEN_UP.store(true, Ordering::Relaxed);
                on_change();
                return;
            }
        }
    }
}

/// The Win32 calls the desktop app needs: the private folder, and the stop events in place of signals.
#[cfg(windows)]
pub mod windows {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, GetCurrentProcessId, OpenEventW, OpenProcessToken, SetEvent, WaitForSingleObject, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, EVENT_MODIFY_STATE,
    };

    pub const DETACHED: u32 = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain(Some(0)).collect()
    }

    /// The name hosts/engine/rust/src/main.rs gives its stop event.
    fn stop_name(pid: u32) -> Vec<u16> {
        wide(format!("Local\\oscairn-stop-{pid}").as_ref())
    }

    /// This user's SID as SDDL text (S-1-5-21-...).
    fn user_sid() -> std::io::Result<String> {
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut buffer = [0u64; 64]; // 512 bytes, aligned for TOKEN_USER; a SID is at most 68
            let mut size = 0u32;
            let ok = GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), 512, &mut size);
            CloseHandle(token);
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let user = &*(buffer.as_ptr() as *const TOKEN_USER);
            let mut text: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(sid)
        }
    }

    /// A folder this user owns (named owner: in an elevated session the default would be Administrators), that only the
    /// user and SYSTEM may use, and that passes the same on to what is made in it. One already there is left as it is.
    pub fn make_private_dir(path: &Path) -> std::io::Result<()> {
        let sid = user_sid()?;
        let sddl = wide(format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)").as_ref());
        unsafe {
            let mut descriptor = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
            let made = CreateDirectoryW(wide(path.as_os_str()).as_ptr(), &attributes) != 0;
            let error = std::io::Error::last_os_error();
            LocalFree(descriptor);
            match made {
                true => Ok(()),
                false if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                false => Err(error),
            }
        }
    }

    /// Asks the process `pid` to stop, as SIGTERM does: sets its stop event. False when it has none (not up yet, or not ours).
    pub fn ask_to_stop(pid: u32) -> bool {
        unsafe {
            let event = OpenEventW(EVENT_MODIFY_STATE, 0, stop_name(pid).as_ptr());
            if event.is_null() {
                return false;
            }
            SetEvent(event);
            CloseHandle(event);
            true
        }
    }

    /// This process's own stop event, which `ask_to_stop` sets.
    pub struct StopEvent(HANDLE);

    impl StopEvent {
        pub fn new() -> std::io::Result<StopEvent> {
            let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, stop_name(GetCurrentProcessId()).as_ptr()) };
            if event.is_null() {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(StopEvent(event))
            }
        }

        pub fn asked(&self) -> bool {
            unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for StopEvent {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_engine_gets_the_profile_and_its_own_options_only() {
        let args = strings(&["oscairn-ui", "--profile", "kick", "--audio", "null", "--play", "--controller", "a.json", "--controller", "b.json", "--usb-audio", "hw:3", "--no-window", "--sample-rate"]);
        assert_eq!(
            engine_arguments(&args, "desktop"),
            strings(&["--device-profile", "desktop", "--audio", "null", "--play", "--controller", "a.json", "--controller", "b.json", "--usb-audio", "hw:3"]),
            "the UI's own options stay with it, a value-less option at the end is dropped"
        );
        let standalone = strings(&["oscairn-ui", "--standalone", "/p/synth.clap", "--standalone-id", "org.x.synth"]);
        assert_eq!(engine_arguments(&standalone, "desktop")[2..], strings(&["--standalone", "/p/synth.clap", "--standalone-id", "org.x.synth"]), "the standalone's plugin");
    }
}
