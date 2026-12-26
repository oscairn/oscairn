// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the engine's own process asks of the system at its start (hosts/engine), as a worker's does.

pub use crate::worker::sys::{apply_memory_policy, disable_transparent_huge_pages, ignore_tick_signal, steady_ns, unlock_stack};

/// plugin_host.cpp's applyCpuPolicy: the process moved to the control group OSCAIRN_AUDIO_CGROUP names (Linux, RFC 0035).
/// What could not be done; empty if nothing.
pub fn apply_cpu_policy() -> String {
    std::env::var_os("OSCAIRN_AUDIO_CGROUP").filter(|group| !group.is_empty()).map_or_else(String::new, |group| join_group(std::path::Path::new(&group)))
}

#[cfg(target_os = "linux")]
fn join_group(group: &std::path::Path) -> String {
    let procs = group.join("cgroup.procs");
    let joined = std::fs::OpenOptions::new().write(true).open(&procs).and_then(|mut f| std::io::Write::write_all(&mut f, std::process::id().to_string().as_bytes()));
    joined.map_or_else(|e| format!("not on the audio cores: {}: {e}", procs.display()), |()| String::new())
}
#[cfg(not(target_os = "linux"))]
fn join_group(_: &std::path::Path) -> String {
    "audio cores are Linux only".to_owned()
}
