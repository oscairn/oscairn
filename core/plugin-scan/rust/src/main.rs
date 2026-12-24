// SPDX-License-Identifier: AGPL-3.0-or-later
//! The scan helper: third-party code and untrusted files, read in a process of its own that the engine can lose.
//!   oscairn-plugin-scan --worker PLUGIN    the plugins a CLAP file or an LV2 bundle offers
//!   oscairn-plugin-scan --presets PLUGIN   with the presets each lists (RFC 0005)
//!   oscairn-plugin-scan --extract EXTRACTOR FILE   an item's metadata (RFC 0023 step 4)
//! The answer goes to stdout, a scan in discovery.rs' wire format. Exit 0, 1 for a file that could not be read, 2 for a bad
//! command line, 3 when it could not be confined.
use oscairn_clap_host::discovery::{encode, inspect, Problem, Scan};
use oscairn_clap_host::isolated;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// A runaway scan or preset provider cannot starve the device. macOS enforces no address-space limit: there only the caller's
/// timeout applies.
#[cfg(any(target_os = "linux", windows))]
const MEMORY: u64 = 1 << 30;

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn confine() -> bool {
    let cap = libc::rlimit { rlim_cur: MEMORY, rlim_max: MEMORY };
    // SAFETY: a plain call, given its struct.
    unsafe { libc::setrlimit(libc::RLIMIT_AS, &cap) == 0 }
}
#[cfg(windows)]
fn confine() -> bool {
    isolated::confine(MEMORY) // a Job Object, which also ends what a plugin started
}
#[cfg(not(any(target_os = "linux", windows)))]
fn confine() -> bool {
    true
}

/// `file` as it is still reached once this helper is a user of its own: opened now, and read by that descriptor.
#[cfg(target_os = "linux")]
fn reachable(file: &OsStr) -> PathBuf {
    use std::os::fd::IntoRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let opened = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_PATH).open(file);
    opened.map_or_else(|_| file.into(), |f| format!("/proc/self/fd/{}", f.into_raw_fd()).into())
}
#[cfg(not(target_os = "linux"))]
fn reachable(file: &OsStr) -> PathBuf {
    file.into()
}

fn scan(plugin: &Path, presets: bool) -> Scan {
    if plugin.extension() == Some(OsStr::new("lv2")) {
        #[cfg(feature = "lv2")]
        let listed = oscairn_engine_core::lv2::inspect(plugin);
        #[cfg(not(feature = "lv2"))]
        let listed = Err("LV2 support is disabled in this build".to_owned());
        return listed.map_or_else(|message| refused(plugin, message), |plugins| Scan { plugins, failures: vec![] });
    }
    // Preset providers find installed asset libraries (oscairn.assets' library_root) in the data folder's store; no home folder, no libraries.
    let store = presets && oscairn_control::files::data_home().is_ok();
    inspect(plugin, presets, store.then_some(&oscairn_control::asset_store::TABLE.0))
}
fn refused(plugin: &Path, message: String) -> Scan {
    Scan { plugins: vec![], failures: vec![Problem { path: plugin.to_string_lossy().into_owned(), message }] }
}

fn answer(args: &[OsString]) -> Result<Vec<u8>, (u8, String)> {
    enum Job<'a> {
        Extract(String, PathBuf),
        Scan(&'a Path, bool),
    }
    let (job, read) = match args {
        [flag, extractor, file] if flag == "--extract" => (Job::Extract(extractor.to_string_lossy().into_owned(), reachable(file)), Path::new(file)),
        [flag, plugin] if flag == "--worker" || flag == "--presets" => (Job::Scan(Path::new(plugin), flag == "--presets"), Path::new(plugin)),
        _ => return Err((2, String::new())),
    };
    isolated::sandbox_helper(&[read]).map_err(|e| (3, e))?;
    isolated::watch_parent_pipe(); // ends this helper if the launcher dies while a provider hangs
    if !confine() {
        return Err((3, "cannot limit scanner memory".into()));
    }
    match job {
        Job::Extract(extractor, file) => oscairn_package::extract::extract(&extractor, &file).map_err(|e| (1, e)),
        Job::Scan(plugin, presets) => encode(&scan(plugin, presets)).or_else(|e| encode(&refused(plugin, e))).map_err(|e| (1, e)),
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut out = std::io::stdout();
    let sent = answer(&args).and_then(|a| out.write_all(&a).and_then(|()| out.flush()).map_err(|e| (1, e.to_string())));
    match sent {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, why)) => {
            if !why.is_empty() {
                let _ = writeln!(std::io::stderr(), "{why}"); // eprintln! panics where no one reads it any more
            }
            ExitCode::from(code)
        }
    }
}
