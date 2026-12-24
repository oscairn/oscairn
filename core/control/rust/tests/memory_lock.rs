// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0025's locked memory through the Rust Session, ported from core/control/tests/memory_lock.cpp
//! (control-memory-lock): at instrument level a plugin's worker locks its memory, and across a render of a Performance
//! in workers, notes playing, neither the rendering thread nor any worker's audio thread takes a page fault.
//! The host's own policy (its stacks, the libraries it unlocks) is hosts/engine's, still C++, and stays with the C++ test:
//! here this process locks its memory itself, as that policy would. Linux only, where memory can be locked.
//! Its own test binary: the environment, the placement policy and the lock are the process's.
//! Not sanitized: a sanitizer's shadow memory faults in as it is used.
#![cfg(all(target_os = "linux", not(feature = "sanitized")))]
#![allow(clippy::unwrap_used, unsafe_code)] // unsafe: the C calls that lock memory and count faults

use oscairn_control::session::{ChainPlace, PartInput, Session};
use oscairn_engine_core::Event;
use std::ffi::c_int;
use std::time::Duration;

extern "C" {
    fn mlockall(flags: c_int) -> c_int;
    fn getrusage(who: c_int, usage: *mut [i64; 18]) -> c_int;
    fn getrlimit(resource: c_int, limits: *mut [u64; 2]) -> c_int;
}

/// The calling thread's page faults, minor and major.
fn faults() -> i64 {
    let mut usage = [0i64; 18]; // struct rusage on 64-bit Linux: two timevals, then 14 longs
    // SAFETY: RUSAGE_THREAD (1) into a struct rusage's room.
    assert_eq!(unsafe { getrusage(1, &mut usage) }, 0);
    usage[8] + usage[9] // ru_minflt, ru_majflt
}

/// The value of `field` in a process's /proc status, its unit left out.
fn status(pid: &str, field: &str) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    text.lines().find_map(|l| l.strip_prefix(field)?.strip_prefix(':')?.split_whitespace().next()?.parse().ok())
}

/// This process's children: the workers.
fn children() -> Vec<String> {
    let own = u64::from(std::process::id());
    let all = std::fs::read_dir("/proc").unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok());
    all.filter(|p| p.bytes().all(|c| c.is_ascii_digit()) && status(p, "PPid") == Some(own)).collect()
}

#[test]
fn no_page_fault_on_the_audio_path() -> Result<(), String> {
    let var = |name: &str| std::env::var(name).ok().filter(|p| !p.is_empty());
    let (Some(synth), Some(effect), Some(worker)) = (var("OSCAIRN_TEST_PLUGIN"), var("OSCAIRN_TEST_MEMORY"), var("OSCAIRN_VERSIONS_WORKER")) else {
        eprintln!("OSCAIRN_TEST_PLUGIN, OSCAIRN_TEST_MEMORY or OSCAIRN_VERSIONS_WORKER not set: skipped");
        return Ok(());
    };
    let mut memlock = [0u64; 2];
    // SAFETY: RLIMIT_MEMLOCK (8), our limits; MCL_CURRENT | MCL_FUTURE.
    if unsafe { getrlimit(8, &mut memlock) } != 0 || memlock[0] != u64::MAX || unsafe { mlockall(3) } != 0 {
        eprintln!("memory cannot be locked here (RLIMIT_MEMLOCK {}): skipped", memlock[0]);
        return Ok(());
    }
    let home = std::env::temp_dir().join(format!("oscairn-memory-lock-{}", std::process::id()));
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_DATA_HOME", &home);
    std::env::set_var("OSCAIRN_RELIABILITY", "instrument");

    // Two instruments, one through an effect.
    let mut s = Session::new(48000.0, 128)?;
    let mut policy = s.placement_policy();
    policy.worker = worker;
    s.set_placement_policy(policy);
    for p in 0..2 {
        let part = s.add_part(&format!("Part {p}"), PartInput::default(), None)?;
        let node = s.add(&format!("Synth {p}"), &synth, "org.oscairn.basic-synth")?;
        s.insert_into_part(part, 0, node, ChainPlace::default())?;
        if p == 1 {
            let node = s.add("Effect", &effect, "org.kick.test.effect")?;
            s.insert_into_part(part, 1, node, ChainPlace::default())?;
        }
    }
    s.commit()?;

    let workers = children();
    assert!(workers.len() >= 2, "the plugins play in workers: {}", workers.len());
    for pid in &workers {
        let (locked, resident) = (status(pid, "VmLck").unwrap_or(0), status(pid, "VmRSS").unwrap_or(0));
        assert!(locked > 0 && locked >= resident / 2, "worker {pid} locks its memory: {locked} of {resident} kB resident");
        let score = std::fs::read_to_string(format!("/proc/{pid}/oom_score_adj")).unwrap();
        assert_eq!(score.trim(), "300", "worker {pid} goes before the engine when memory runs out");
    }

    let mut audio = s.take_audio().ok_or("no audio half")?;
    s.engine_timing(true);
    let render = std::thread::Builder::new().stack_size(512 << 10).spawn(move || {
        let (mut left, mut right) = ([0f32; 128], [0f32; 128]);
        let out = [left.as_mut_ptr(), right.as_mut_ptr()];
        let notes = |on: bool| [60, 64].map(|key| Event::note(on, key, if on { 0.8 } else { 0.0 }, 0, 0, 0));
        let (on, off) = (notes(true), notes(false));
        // From the first block: each plugin's first blocks and notes are the audio path too.
        let before = faults();
        for block in 0..2000 {
            // Each 100 blocks: notes on, the same struck again while held, then off.
            let events: &[Event] = match block % 100 {
                0 | 25 => &on,
                50 => &off,
                _ => &[],
            };
            audio.process_with(&[], &out, 128, events, &[], &[]);
            std::thread::sleep(Duration::from_micros(500));
        }
        faults() - before
    });
    let rendered = render.map_err(|e| e.to_string())?.join().map_err(|_| "the rendering thread panicked")?;
    let t = s.engine_timing(false);
    let taken: Vec<_> = t.workers.iter().map(|w| (w.name.as_str(), w.minor_faults + w.major_faults)).collect();
    assert!(taken.len() >= 2 && t.workers.iter().all(|w| w.run.startup.counts.iter().chain(&w.run.steady.counts).sum::<u64>() > 0), "every worker rendered: {taken:?}");
    assert_eq!(rendered, 0, "no page fault on the rendering thread");
    assert!(taken.iter().all(|w| w.1 == 0), "no page fault on a worker's audio thread: {taken:?}");
    drop(s);
    let _ = std::fs::remove_dir_all(&home);
    Ok(())
}
