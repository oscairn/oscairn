// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0025's locked memory through the Rust Session, ported from core/control/tests/memory_lock.cpp
//! (control-memory-lock): at instrument level a plugin's worker locks its memory, and across a render of a Performance
//! in workers, notes playing, neither the rendering thread nor any worker's audio thread takes a page fault.
//! The host's own policy (its stacks, the libraries it unlocks) is the engine shell's (hosts/engine/rust), not tried here:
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
    fn mmap(address: *mut u8, length: usize, protection: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut u8;
    fn munmap(address: *mut u8, length: usize) -> c_int;
    fn munlock(address: *const u8, length: usize) -> c_int;
    fn mprotect(address: *mut u8, length: usize, protection: c_int) -> c_int;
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
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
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

    let supervisors = stacks_of("oscairn-supervi"); // the kernel's 15 letters
    assert!(!supervisors.is_empty(), "each worker has a supervisor");
    assert!(supervisors.iter().all(|&(resident, locked)| resident <= 128 && locked == 0), "a supervisor's stack costs what it touches: {supervisors:?} kB");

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

/// The mapping holding `at`: its Rss and Locked, in kB, from /proc/self/smaps.
fn mapping_kb(at: usize) -> (u64, u64) {
    let (mut inside, mut rss, mut locked) = (false, 0, 0);
    for line in std::fs::read_to_string("/proc/self/smaps").unwrap().lines() {
        let range = line.split(' ').next().and_then(|r| r.split_once('-'));
        if let Some((from, to)) = range.and_then(|(f, t)| Some((usize::from_str_radix(f, 16).ok()?, usize::from_str_radix(t, 16).ok()?))) {
            inside = at >= from && at < to;
        } else if inside {
            let number = |key: &str| line.strip_prefix(key).and_then(|r| r.split_whitespace().next()?.parse::<u64>().ok());
            rss = number("Rss:").unwrap_or(rss);
            locked = number("Locked:").unwrap_or(locked);
        }
    }
    (rss, locked)
}
/// The stacks of this process's threads named `name` that wait in the kernel, which then gives their stack pointer: each one's
/// Rss and Locked in kB.
fn stacks_of(name: &str) -> Vec<(u64, u64)> {
    let tasks = std::fs::read_dir("/proc/self/task").unwrap().flatten().map(|t| t.path());
    let named = tasks.filter(|t| std::fs::read_to_string(t.join("comm")).is_ok_and(|n| n.trim() == name));
    let pointers = named.filter_map(|t| {
        (0..100).find_map(|_| {
            let call = std::fs::read_to_string(t.join("syscall")).ok()?;
            let pointer = call.split_whitespace().nth_back(1).and_then(|p| usize::from_str_radix(p.trim_start_matches("0x"), 16).ok()).filter(|&p| p != 0);
            if pointer.is_none() {
                std::thread::sleep(Duration::from_millis(1)); // running now
            }
            pointer
        })
    });
    pointers.map(mapping_kb).collect()
}
/// One test at a time: the locked memory is the process's.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// The process's locked memory in kB.
fn locked_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status").unwrap().lines().find_map(|l| l.strip_prefix("VmLck:")?.split_whitespace().next()?.parse().ok()).unwrap_or(0)
}

/// A large file read after the lock, as a plugin in a worker reads its samples (docs/plugin-porting.md, "Locked memory and large
/// files"): mapped readable it is read in whole and locked at the mmap; read with pread through a buffer, or mapped PROT_NONE,
/// unlocked and then made readable, none of it is locked.
#[test]
fn a_file_read_after_the_lock_is_locked_only_when_mapped_readable() -> Result<(), String> {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    use std::os::unix::fs::FileExt;
    use std::os::unix::io::AsRawFd;
    let mut memlock = [0u64; 2];
    // SAFETY: RLIMIT_MEMLOCK (8), our limits; MCL_CURRENT | MCL_FUTURE.
    if unsafe { getrlimit(8, &mut memlock) } != 0 || memlock[0] != u64::MAX || unsafe { mlockall(3) } != 0 {
        eprintln!("memory cannot be locked here (RLIMIT_MEMLOCK {}): skipped", memlock[0]);
        return Ok(());
    }
    const SIZE: usize = 32 << 20;
    let file = std::env::temp_dir().join(format!("oscairn-memory-lock-samples-{}", std::process::id()));
    std::fs::write(&file, vec![b'x'; SIZE]).map_err(|e| e.to_string())?;
    let open = std::fs::File::open(&file).map_err(|e| e.to_string())?;
    let mut buffer = vec![0u8; 1 << 20];
    let before = locked_kb();
    let mut got = 0;
    for at in (0..SIZE).step_by(buffer.len()) {
        got += open.read_at(&mut buffer, at as u64).map_err(|e| e.to_string())?;
    }
    let read = locked_kb().saturating_sub(before);
    // PROT_READ (1), PROT_NONE (0), MAP_SHARED (1).
    // SAFETY: a private mapping of the file we opened, unmapped below.
    let whole = unsafe { mmap(std::ptr::null_mut(), SIZE, 1, 1, open.as_raw_fd(), 0) };
    let mapped = if whole as isize == -1 { (0, 0) } else { mapping_kb(whole as usize) };
    if whole as isize != -1 {
        // SAFETY: the mapping above.
        unsafe { munmap(whole, SIZE) };
    }
    // SAFETY: as above; the pages are read only after they are made readable.
    let lazy = unsafe { mmap(std::ptr::null_mut(), SIZE, 0, 1, open.as_raw_fd(), 0) };
    // SAFETY: the mapping above.
    let made = lazy as isize != -1 && unsafe { munlock(lazy, SIZE) } == 0 && unsafe { mprotect(lazy, SIZE, 1) } == 0;
    let mut touched = 0;
    if made {
        for at in (0..SIZE).step_by(4096) {
            // SAFETY: inside the mapping, readable now.
            touched += usize::from(unsafe { lazy.add(at).read_volatile() } == b'x');
        }
    }
    let unlocked = if made { mapping_kb(lazy as usize) } else { (0, 0) };
    if lazy as isize != -1 {
        // SAFETY: the mapping above.
        unsafe { munmap(lazy, SIZE) };
    }
    let _ = std::fs::remove_file(&file);
    eprintln!("a 32 MB file after the lock: read with pread, +{read} kB locked; mapped readable, {} kB resident, {} locked; mapped unlocked and read, {} resident, {} locked", mapped.0, mapped.1, unlocked.0, unlocked.1);
    assert!(got == SIZE && read == 0, "a file read with pread locks nothing: +{read} kB");
    assert!(mapped.1 * 1024 >= SIZE as u64, "a file mapped readable is read in and locked whole at the mmap: {} kB", mapped.1);
    assert!(made && touched == SIZE / 4096 && unlocked.1 == 0, "a file mapped PROT_NONE, unlocked, then made readable is read as touched and not locked: {} kB", unlocked.1);
    Ok(())
}

/// apply_memory_policy, as the engine and a worker call it; whether this process's memory is locked now.
fn policy_locks() -> bool {
    std::env::set_var("OSCAIRN_RELIABILITY", "instrument");
    let missed = oscairn_engine_core::process::apply_memory_policy(0);
    let locks = !missed.contains("not locked");
    if !locks {
        eprintln!("{missed}: skipped");
    }
    locks
}
/// An address in the calling thread's stack.
#[inline(never)]
fn stack_address() -> usize {
    let mark = 0u8;
    std::ptr::from_ref(std::hint::black_box(&mark)) as usize
}
/// Writes 200 KiB of the calling thread's stack.
#[inline(never)]
fn use_stack() {
    let mut room = [0u8; 200 << 10];
    for byte in std::hint::black_box(&mut room).iter_mut().step_by(4096) {
        *byte = 1;
    }
    std::hint::black_box(&room);
}

/// A thread's stack is locked whole from its start; one off the audio path gives its own back, and an audio thread whose
/// stack is not locked (glibc hands on ended threads' stacks) locks it as it joins, so it takes no fault there.
#[test]
fn a_service_threads_stack_is_let_go_and_an_audio_threads_is_locked() {
    use oscairn_engine_core::{device_thread::EngineAudio, process::unlock_stack};
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !policy_locks() {
        return;
    }
    let audio = EngineAudio::new();
    let thread = std::thread::Builder::new().stack_size(2 << 20).spawn(move || {
        let at = stack_address();
        let whole = mapping_kb(at);
        unlock_stack();
        let service = mapping_kb(at);
        let _ = audio.join(); // real-time priority may be refused here; the stack is locked all the same
        let joined = mapping_kb(at - (100 << 10));
        let before = faults();
        use_stack();
        (whole, service, joined, faults() - before)
    });
    let (whole, service, joined, faulted) = thread.unwrap().join().unwrap();
    assert!(whole.1 >= 2000, "a stack is locked whole from the start: {whole:?} kB");
    assert!(service.0 <= 128 && service.1 == 0, "a service thread's stack costs what it touches: {service:?} kB");
    assert!(joined.1 >= 256, "an audio thread's stack is locked: {joined:?} kB");
    assert_eq!(faulted, 0, "no page fault on an audio thread's stack");
}

/// Large blocks freed go back to the system, whatever was freed before them: a locked process cannot give back holes in its heap.
#[test]
fn large_blocks_freed_are_given_back() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !policy_locks() {
        return;
    }
    drop(std::hint::black_box(vec![1u8; 8 << 20])); // glibc's own threshold would be 8 MiB from here
    let before = locked_kb();
    let mut kept = Vec::new();
    let blocks: Vec<_> = (0..16).map(|_| (vec![1u8; 1 << 20], kept.push(Box::new([1u8; 256])))).collect();
    let held = locked_kb();
    drop(std::hint::black_box(blocks));
    let after = locked_kb();
    assert!(held >= before + (16 << 10), "{before} -> {held} kB with 16 MiB held");
    assert!(after <= before + 1024, "{before} -> {held} -> {after} kB: the blocks are given back");
    assert_eq!(kept.len(), 16);
}
