// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an archive's install costs the engine's process in memory (the FANTOM-07's out-of-memory kill installing 6,140
//! samples), ported from core/control/tests/install_memory.cpp: a library archive of samples whose records are far larger
//! than the bound installs under the instrument level's memory policy (RFC 0025), as the engine runs it. Its samples are
//! verified one file at a time and copied into the device's packs through a fixed buffer, and no file is mapped locked, so
//! the process's locked memory does not grow with them (Linux, where the policy locks future mappings) and its peak
//! resident memory grows by a few megabytes, not by what the archive holds. Its own test binary: the memory is the
//! process's, and so is the memory policy it applies. Needs the samplepack tool (OSCAIRN_TEST_SAMPLEPACK).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, dead_code)] // sample_source.rs is shared

mod common;
use common::Home;
use oscairn_control::{resident_bytes, Session};
use oscairn_package::write::write;
use oscairn_package::Manifest;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

const TYPES: &str = "org.oscairn.sample-types";
include!("common/sample_source.rs");

/// A field of a /proc/self file in kB; 0 where there is none.
fn proc_kb(file: &str, field: &str) -> u64 {
    fs::read_to_string(file).unwrap_or_default().lines().find_map(|l| l.strip_prefix(field)).and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok()).unwrap_or(0)
}

/// Locked memory that is resident: VmLck counts locked address space, a new malloc arena's untouched 64 MiB included.
fn locked_kb() -> u64 {
    proc_kb("/proc/self/smaps_rollup", "Locked:")
}

/// The process's peak resident memory in kB: since the last reset on Linux, since its start elsewhere.
#[allow(unsafe_code)] // getrusage is a C call; the crate denies unsafe elsewhere
fn peak_kb() -> u64 {
    if cfg!(target_os = "linux") {
        return proc_kb("/proc/self/status", "VmHWM:");
    }
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: getrusage fills the struct it is given.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    // SAFETY: zeroed, and filled by the call.
    let max = unsafe { usage.assume_init() }.ru_maxrss as u64;
    if cfg!(target_os = "macos") { max / 1024 } else { max } // bytes on macOS
}

#[test]
fn an_archives_install_takes_bounded_memory() {
    let Some(cli) = std::env::var("OSCAIRN_TEST_SAMPLEPACK").ok().filter(|p| !p.is_empty()) else { return eprintln!("OSCAIRN_TEST_SAMPLEPACK not set: skipped") };
    let home = Home::new("install-memory").unwrap();
    let types = Path::new(env!("CARGO_MANIFEST_DIR")).join("../types").join(TYPES);
    // The archive: 40 samples of 2.4 million frames, about 2.6 MB of record each.
    const COUNT: u32 = 40;
    let (input, stage, archive) = (home.0.join("in"), home.0.join("big.stage"), home.0.join("big.olib"));
    copy_tree(&types, &stage.join("Types").join(TYPES));
    let (mut records, mut ids) = (0u64, Vec::new());
    for i in 0..COUNT {
        let s = make(&cli, &input, i + 1, 2_400_000, 1);
        let to = stage.join(format!("Items/{TYPES}.sample")).join(s.pack.file_name().unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::rename(&s.pack, &to).unwrap();
        records += fs::metadata(&to).unwrap().len();
        ids.push(s.id);
    }
    let text = format!(
        r#"{{"format":"oscairn.package","version":4,"id":"big","name":"big","release":"1.0.0","plugins":[],"parts":[{{"role":"required","listing":{{"sha256":"{:064}","size":1}},"installed":1,"kind":"library","id":"big","version":"1.0.0","name":"big","items":[]}}]}}"#,
        1
    );
    write(&archive, &Manifest::parse(text.as_bytes()).unwrap(), std::slice::from_ref(&stage), None).unwrap();
    fs::remove_dir_all(&stage).unwrap();

    std::env::set_var("OSCAIRN_RELIABILITY", "instrument");
    let missed = oscairn_engine_core::process::apply_memory_policy(0);
    let locking = cfg!(target_os = "linux") && !missed.contains("not locked"); // future mappings locked: the device's case
    let mut session = Session::new(48_000.0, 64).unwrap();
    let (locked_before, resident_before) = (locked_kb(), resident_bytes(std::process::id()) >> 10);
    if cfg!(target_os = "linux") {
        let _ = fs::write("/proc/self/clear_refs", "5");
    }
    let peak_before = peak_kb().max(resident_before);
    // Locked memory has no peak of its own: read every 2 ms while the install runs.
    let done = AtomicBool::new(false);
    let installed = std::thread::scope(|scope| {
        let watch = scope.spawn(|| {
            let mut most = locked_before;
            while !done.load(SeqCst) {
                most = most.max(locked_kb());
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            most
        });
        let result = session.install_archive(archive.to_str().unwrap(), true, &[], true, None);
        done.store(true, SeqCst);
        (result, watch.join().unwrap())
    });
    installed.0.unwrap();
    let locked_after = installed.1.max(locked_kb());
    let peak_after = peak_kb();
    let held: usize = fs::read_dir(home.0.join("home/assets/samples")).unwrap().flatten().map(|e| {
        let listed = Command::new(&cli).arg("list").arg(e.path()).output().unwrap();
        String::from_utf8_lossy(&listed.stdout).lines().filter(|l| l.split_whitespace().next().is_some_and(|w| w.len() == 64)).count()
    }).sum();
    assert_eq!(held, COUNT as usize, "every sample installed");
    let (locked_growth, peak_growth) = (locked_after.saturating_sub(locked_before), peak_after.saturating_sub(peak_before));
    let mut said = String::new();
    let _ = write!(said, "{COUNT} samples, {} kB of records; locked {locked_before} -> {locked_after} kB, peak resident {peak_before} -> {peak_after} kB", records >> 10);
    // The bound: one sample's file and the copy buffer (1 MiB), with room for the session's own work; the records are about 100 MB.
    const BOUND_KB: u64 = 16 * 1024;
    assert!(records >> 10 > 4 * BOUND_KB, "the archive's records are far larger than the bound: {said}");
    if locking {
        assert!(locked_growth <= BOUND_KB, "locked memory does not grow with the archive: {said}");
    }
    assert!(peak_growth <= BOUND_KB, "peak resident memory does not grow with the archive: {said}");
}
