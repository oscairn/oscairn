// SPDX-License-Identifier: AGPL-3.0-or-later
//! A long gig in short (#328): hundreds of Performance and scene switches in a row, played through and not waited out, with
//! plugins in the engine and in workers, leave the process holding what it held after the first few: its open files (on
//! Linux a worker's shared memory is one), its threads, its worker processes with none left a zombie, their folders in the
//! temporary folder, the bytes its allocator has given out (its plugins' too) and its workers' memory within a bound.
//! heap_growth.rs counts the engine's own Rust heap to the byte; this counts what the system sees. Its own test binary: the placement policy and the children are the process's.
#![cfg(unix)]
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput};

const PERFORMANCES: usize = 8;
const SWITCHES: usize = 300;
/// What the process may hold more of after SWITCHES than after the first PERFORMANCES, in bytes its allocator has given out
/// and not got back: the change history filling to its capacity is within it, 4 KiB a switch is not.
const GROWTH: i64 = 1 << 20;
/// The same for its workers, in KiB of resident memory, the only count there is of them from outside. It also holds what
/// their allocators keep of freed pages: three plugin hosts went from 48 to 102 MiB in 300 switches on macOS and 16 MiB
/// more in the next 300, as this process does with its bytes unchanged. So only a leak past 400 KiB a switch is seen here.
const WORKERS_GROWTH: i64 = 128 << 10;

/// What the system holds for this process now.
#[derive(Debug)]
struct Held {
    files: usize,
    threads: usize,
    workers: usize,
    folders: usize,
}

/// This process's children: how many, how many of them ended and not reaped, and their resident memory in KiB.
fn children() -> (usize, usize, i64) {
    let me = std::process::id().to_string();
    let out = std::process::Command::new("ps").args(["-A", "-o", "pid=,ppid=,stat=,rss=,comm="]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let (mut count, mut zombies, mut memory) = (0, 0, 0);
    for line in out.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [_, parent, state, rss, program, ..] = f[..] else { continue };
        if parent == me && !program.ends_with("ps") {
            count += 1;
            zombies += usize::from(state.starts_with('Z'));
            memory += rss.parse::<i64>().unwrap_or(0);
        }
    }
    (count, zombies, memory)
}

fn held() -> Held {
    let count = |folder: &str| std::fs::read_dir(folder).map_or(0, Iterator::count);
    let mine = format!("oscairn-worker-{}-", std::process::id());
    Held {
        files: count("/dev/fd"),
        threads: count("/proc/self/task"), // Linux; elsewhere none is counted
        workers: children().0,
        folders: std::fs::read_dir(std::env::temp_dir()).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&mine)).count()),
    }
}

/// Everything let go has ended (a worker ends on a thread of its own): only then is what is held counted.
fn settle(s: &mut Rig) -> Res {
    s.release_residents();
    let begun = std::time::Instant::now();
    while !s.releases_ended() {
        if begun.elapsed().as_secs() > 30 {
            return Err("the workers let go do not end".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    blocks(s, FRAMES, 4)?;
    oscairn_engine_core::drop_spare_workers();
    Ok(())
}

/// The bytes the allocator has given out and not got back, this binary's and every plugin's in it; None where the C library
/// does not say. Resident memory is no measure of it: freed pages stay with the allocator (on macOS 60 MiB more after 900
/// switches with these bytes unchanged).
#[allow(unsafe_code)] // the C library's own count
fn in_use() -> Option<i64> {
    #[cfg(target_vendor = "apple")]
    {
        #[repr(C)]
        #[derive(Default)]
        struct Statistics {
            blocks_in_use: u32,
            size_in_use: usize,
            max_size_in_use: usize,
            size_allocated: usize,
        }
        extern "C" {
            fn malloc_zone_statistics(zone: *mut std::ffi::c_void, statistics: *mut Statistics);
        }
        let mut statistics = Statistics::default();
        // SAFETY: a null zone is every zone, and the struct is malloc/malloc.h's malloc_statistics_t.
        unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut statistics) };
        Some(statistics.size_in_use as i64)
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: no arguments; it reads the allocator's own counters.
        let info = unsafe { libc::mallinfo2() };
        Some((info.uordblks + info.hblkhd) as i64)
    }
    #[cfg(not(any(target_vendor = "apple", all(target_os = "linux", target_env = "gnu"))))]
    None
}

/// The Performances before have rung out: silent three seconds, or let go at ring-out's limit.
fn ring_out(s: &mut Rig) -> Res {
    for _ in 0..48000 * 40 / FRAMES {
        if s.leaving().is_empty() {
            return Ok(());
        }
        block(s, FRAMES)?;
    }
    Err(format!("{} plugins of earlier Performances never rang out", s.leaving().len()))
}

/// A Performance opened while the one before still sounds from its last note, a note played in it, its scenes gone through.
fn switch(s: &mut Rig, performance: &str) -> Res {
    s.note(false, 60, 0.0, 0)?;
    s.load_performance(performance, false)?;
    s.note(true, 60, 1.0, 0)?;
    blocks(s, FRAMES, 2)?;
    let scenes: Vec<u32> = s.scenes().iter().map(|scene| scene.id).collect();
    for scene in scenes {
        s.select_scene(scene)?;
        block(s, FRAMES)?;
    }
    Ok(())
}

#[test]
#[cfg_attr(feature = "sanitized", ignore = "a sanitizer's own memory counts as the process's and the workers'")]
fn hundreds_of_switches_leave_nothing_behind() -> Res {
    let Some([synth, effect, fixture]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("soak")?;
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut performances = Vec::new();
        for i in 0..PERFORMANCES {
            let mut s = session(FRAMES)?;
            for at in 0..=i % 3 {
                let part = s.add_part(&format!("Part {at}"), PartInput::default(), None)?;
                let chain: [(&str, &str); 2] = if i % 2 == 0 { [(&synth, ""), (&effect, "")] } else { [(&fixture, "org.kick.test.synth"), (&fixture, "org.kick.test.effect")] };
                for (place, (path, id)) in (0..).zip(chain) {
                    let n = s.add(&format!("plugin {at}-{place}"), path, id)?;
                    s.insert_into_part(part, place, n, ChainPlace::default())?;
                }
            }
            s.commit()?;
            if i % 4 == 0 {
                s.add_scene("Verse")?;
                s.add_scene("Chorus")?;
            }
            performances.push(home.path(&format!("{name}-{i}")));
            s.save_performance(performances.last().ok_or("none")?)?;
        }
        let mut s = session(FRAMES)?;
        for p in &performances {
            switch(&mut s, p)?; // what is made once: the library, the caches, the plugins' builds, the spare workers
        }
        // Counted with the same Performance open and nothing else playing, before and after.
        let count = |s: &mut Rig| -> Res<(Held, Option<i64>, i64)> {
            switch(s, performances.first().ok_or("none")?)?;
            s.note(false, 60, 0.0, 0)?;
            ring_out(s)?;
            settle(s)?;
            Ok((held(), in_use(), children().2))
        };
        let (first, bytes, workers) = count(&mut s)?;
        let (mut most, mut zombies) = (0, 0);
        for i in 0..SWITCHES {
            switch(&mut s, performances.get(1 + i * 3 % (PERFORMANCES - 1)).ok_or("none")?)?; // 3 of 7: never the one open
            most = most.max(s.leaving().len());
            // A player's switches are seconds apart. Every tenth here is followed by the quiet in which the Performances
            // before ring out; the nine between pile theirs up as a run through a list does.
            if i % 10 == 9 {
                zombies += children().1;
                s.note(false, 60, 0.0, 0)?;
                ring_out(&mut s)?;
            }
        }
        let (last, bytes_after, workers_after) = count(&mut s)?;
        zombies += children().1;
        eprintln!("{name}: at most {most} plugins ringing out; {first:?}, {bytes:?} bytes and {workers} KiB in workers before; {last:?}, {bytes_after:?} bytes and {workers_after} KiB after {SWITCHES} switches");
        assert!(last.files <= first.files && last.threads <= first.threads && last.workers <= first.workers && last.folders <= first.folders, "{name}: {SWITCHES} switches left more behind: {first:?} before, {last:?} after");
        assert_eq!(zombies, 0, "{name}: workers ended and never reaped");
        if let (Some(before), Some(after)) = (bytes, bytes_after) {
            assert!(after - before < GROWTH, "{name}: the bytes held grew from {before} to {after} over {SWITCHES} switches");
        }
        assert!(workers_after - workers < WORKERS_GROWTH, "{name}: the workers' memory grew from {workers} to {workers_after} KiB over {SWITCHES} switches");
    }
    Ok(())
}
