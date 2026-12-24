// SPDX-License-Identifier: AGPL-3.0-or-later
//! Lists the CLAP plugins in files and folders (by default where CLAP plugins are installed), and why any fails. Each
//! binary is loaded by a helper process of its own: this program again, with --worker or --presets.
use oscairn_clap_host::{discovery, isolated};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// Third-party code runs in the helper: 1 GiB of address space, so a runaway scan cannot starve the device. macOS does
/// not enforce such a limit; there only the scan's timeout applies.
#[cfg(all(target_os = "linux", not(feature = "sanitized")))]
fn limit_memory() -> bool {
    extern "C" {
        fn setrlimit(resource: std::ffi::c_int, limits: *const [u64; 2]) -> std::ffi::c_int;
    }
    // SAFETY: RLIMIT_AS (9), the soft and hard limits.
    unsafe { setrlimit(9, &[1 << 30, 1 << 30]) == 0 }
}
#[cfg(not(all(target_os = "linux", not(feature = "sanitized"))))]
fn limit_memory() -> bool {
    true
}

fn helper(binary: &Path, presets: bool) -> Result<ExitCode, String> {
    if let Err(e) = isolated::drop_root_as_helper() {
        let _ = writeln!(std::io::stderr(), "{e}");
        return Ok(ExitCode::from(3));
    }
    isolated::watch_parent_pipe(); // end this helper if the launcher dies while a provider hangs
    if !limit_memory() {
        let _ = writeln!(std::io::stderr(), "cannot limit scanner memory");
        return Ok(ExitCode::from(3));
    }
    let wire = discovery::encode(&discovery::inspect(binary, presets, None))?;
    std::io::stdout().write_all(&wire).map_err(|e| e.to_string())?;
    Ok(ExitCode::SUCCESS)
}

fn run(arguments: &[OsString]) -> Result<ExitCode, String> {
    if let [flag, binary] = arguments {
        if flag == "--worker" || flag == "--presets" {
            return helper(Path::new(binary), flag == "--presets");
        }
    }
    let roots = if arguments.is_empty() { discovery::default_search_paths() } else { arguments.iter().map(PathBuf::from).collect() };
    let program = std::env::current_exe().and_then(std::fs::canonicalize).map_err(|e| format!("cannot find this program: {e}"))?;
    let found = discovery::scan(&roots, &program, Duration::from_secs(5), None, ".clap", Duration::from_secs(15));
    let mut out = std::io::stdout().lock();
    for p in &found.plugins {
        writeln!(out, "{} | {} | {} | {}", p.name, p.id, p.vendor, p.path).map_err(|e| e.to_string())?;
    }
    for f in &found.failures {
        let _ = writeln!(std::io::stderr(), "{}: {}", f.path, f.message);
    }
    Ok(ExitCode::from(u8::from(!found.failures.is_empty())))
}

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    run(&arguments).unwrap_or_else(|e| {
        let _ = writeln!(std::io::stderr(), "{e}");
        ExitCode::from(2)
    })
}
