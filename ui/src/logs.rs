// SPDX-License-Identifier: AGPL-3.0-or-later
//! The logs of this program and of the engine it starts (docs/rfcs/0038-diagnostics-backup-and-reset.md, "Logging").
//!
//!   oscairn-ui --log SOURCE [--log-dir DIR] [--pid N] [--echo]
//!
//! is the log reader (core/log/rust): it reads its stdin into the ring of SOURCE in DIR (else OSCAIRN_LOG_DIR's, else a
//! device's) and keeps the disk's `Logs`, until its stdin ends. A process of its own, so the last words of a shell that
//! crashed are kept; the desktop app starts one for the engine and one for itself, a device's start script the same.
use std::io::PipeReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::thread::JoinHandle;

pub const RELEASE: &str = match option_env!("OSCAIRN_RELEASE") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// The rings of the engine at `socket` are beside it, unless OSCAIRN_LOG_DIR names a folder.
pub fn beside(socket: &Path) {
    let _ = FOLDER.set(folder_of(socket));
}
/// The rings' folder of the engine at `socket`, in its private runtime folder.
pub fn folder_of(socket: &Path) -> PathBuf {
    oscairn_log::folder().unwrap_or_else(|| socket.with_file_name("log"))
}
pub fn folder() -> PathBuf {
    FOLDER.get().cloned().unwrap_or_else(|| folder_of(Path::new("/run/oscairn/engine.sock")))
}
/// `Logs` in the data folder.
pub fn kept() -> Option<PathBuf> {
    Some(crate::settings::data_dir()?.join("Logs"))
}

/// `--log`: the log reader. It ends only when its stdin does: a quit, a Ctrl-C or a closed terminal ends what it reads first,
/// whose last lines it still has to keep.
pub fn read(source: &str, arg: impl Fn(&str) -> Option<String>, echo: bool) {
    #[cfg(unix)]
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGPIPE] {
        // SAFETY: ignoring a signal runs no code of ours.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    let folder = arg("--log-dir").map(PathBuf::from).unwrap_or_else(folder);
    let pid = arg("--pid").and_then(|p| p.parse().ok()).unwrap_or(0);
    // With no data folder the rings are kept all the same, and what would go to the disk stays beside them.
    let logs = kept().unwrap_or_else(|| folder.join("Logs"));
    oscairn_log::run(std::io::stdin(), &folder, &logs, source, pid, RELEASE, echo);
}

/// The process that reads `from`, the output of `source`, whose process is `pid`.
fn start(source: &str, folder: &Path, pid: u32, from: PipeReader, echo: bool) -> std::io::Result<Child> {
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["--log", source, "--log-dir"]).arg(folder).arg("--pid").arg(pid.to_string());
    command.stdin(from).stdout(Stdio::null());
    if echo {
        command.arg("--echo");
    } else {
        command.stderr(Stdio::null());
    }
    // Its own process group: a Ctrl-C in the terminal is not its end.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, crate::desktop::windows::DETACHED);
    crate::apps::spawn(&mut command)
}

/// Keeps the engine's log. The thread ends once all of it is kept. A log reader that dies, or never starts, leaves the
/// rest to this thread, which reads and drops it: a full pipe would stall the engine, and a closed one ends it (Rust's
/// `eprintln!` panics when it cannot write).
pub fn keep_engine(folder: &Path, pid: u32, mut from: PipeReader) -> JoinHandle<()> {
    let reader = pipe_again(&from).and_then(|f| start("engine", folder, pid, f, false));
    std::thread::spawn(move || {
        match reader {
            Ok(mut reader) => drop(reader.wait()),
            Err(e) => eprintln!("<4>oscairn: the engine's log is not kept: {e}"),
        }
        let _ = std::io::copy(&mut from, &mut std::io::sink());
    })
}

/// A pipe no process started meanwhile inherits (macOS marks it close-on-exec in a second step).
pub fn pipe() -> std::io::Result<(PipeReader, std::io::PipeWriter)> {
    let _held = crate::apps::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    std::io::pipe()
}
fn pipe_again(from: &PipeReader) -> std::io::Result<PipeReader> {
    let _held = crate::apps::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    from.try_clone()
}

/// This program's own stderr into the ring `shell`, and still to where it went; should the log reader die, only there again.
/// shortcut: not on Windows, where a program with no console has no stderr to take over (its panics are lost, as before);
/// give std a handle with SetStdHandle when its crashes are reported (#145).
#[cfg(unix)]
pub fn capture_shell(folder: &Path) {
    use std::os::fd::{AsFd, AsRawFd};
    // SAFETY: both descriptors are open for the call.
    let onto = |fd: &dyn AsRawFd| if unsafe { libc::dup2(fd.as_raw_fd(), 2) } < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) };
    let started = || -> std::io::Result<()> {
        let was = std::io::stderr().as_fd().try_clone_to_owned()?;
        let (mut from, to) = pipe()?;
        let mut reader = start("shell", folder, std::process::id(), pipe_again(&from)?, true)?;
        onto(&to)?;
        std::thread::spawn(move || {
            let _ = reader.wait();
            let _ = onto(&was);
            let _ = std::io::copy(&mut from, &mut std::fs::File::from(was));
        });
        Ok(())
    };
    if let Err(e) = started() {
        eprintln!("oscairn-ui: its own log is not kept: {e}");
    }
}
#[cfg(not(unix))]
pub fn capture_shell(_folder: &Path) {}
