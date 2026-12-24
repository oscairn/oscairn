// SPDX-License-Identifier: AGPL-3.0-or-later
//! The test workers: the plugin worker, wrong on purpose in one way each, chosen by a const parameter of the audio thread
//! so the plugin worker itself carries none of it. Each is its own program (rust_worker_main.c built with another entry).
//!
//! - oscairn-size-hostile-worker (SIZES; worker-host's sizes case): after every block it overwrites the sizes the shared
//!   block carries (maxFrames, inputChannels, outputChannels) with huge numbers, as a crashed or compromised worker might.
//!   They are the engine's own: they place its audio buffers in the mapping, so the engine must keep the ones it wrote.
//!   It puts the true sizes back just before its plugin's host reads them, so every block after the first reaches the
//!   engine with the lies in it.
//! - oscairn-hostile-worker (REPORT; voice-extension-hostile): an out-of-range voice-budget report after each block. Every
//!   other block: counts at their largest and NaN levels, then one past the bounds with negative and infinite ones.
//! - oscairn-stalling-worker (STALL; worker-miss): one block, whatever the plugin, taking long before the plugin renders
//!   it: OSCAIRN_TEST_WORKER_STALL=BLOCK:MICROSECONDS, BLOCK counted from 1 in this process.
//! - oscairn-protocol-hostile-worker (PROTOCOL; worker-hostile-*): one way of OSCAIRN_TEST_WORKER_HOSTILE each:
//!   pools: after every block, the SysEx pools' offsets in the block far past it (put back before its own next block);
//!   truncate: on its third block, the block's file cut to nothing under the engine's mapping;
//!   channels: a description claiming 0xFFFFFFFF input channels and one output, which wrap to none;
//!   parameters: a description with one parameter more than the block holds values for;
//!   flood: a parameter's text asked, memory reservations asked of the engine instead, without end;
//!   trickle: a parameter's text asked, a reply sent a byte every 200 ms, each in the receive timeout;
//!   drip: a parameter's text asked, a memory reservation asked of the engine after every 700 ms of busy work, without end;
//!   deaf: a parameter's text asked, memory reservations sent without end and the engine's answers never read;
//!   asset: a parameter's text asked, each file of OSCAIRN_TEST_HOSTILE_ASSETS (one a line) asked to be made an asset,
//!   the text the answers, a line each ("made" or the engine's reason);
//!   assetgrow: as asset with its one file, held open and grown to 1 TiB (sparse) 10 ms after the request is sent;
//!   assetfifo, assetlink: for 300 ms the file of the first line asked to be made an asset over and over, while a thread
//!   puts at that name, by turns, the regular file of the second line and the third line's FIFO (fifo) or a link to the
//!   third line's file (link); the text "made N refused M" (POSIX only);
//!   second: as channels, but only of the plugins after the worker's first;
//!   fork: a parameter's text asked, a process started that outlives the request; the text its pid (POSIX only);
//!   hang: as fork, and never answered;
//!   nomemory: the plugin's memory declaration asked, a refusal.
use super::{Shared, MAX_CONTEXTS, MAX_VOICE_NOTES};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};

pub const NONE: u8 = 0;
pub const SIZES: u8 = 1;
pub const REPORT: u8 = 2;
pub const STALL: u8 = 3;
pub const PROTOCOL: u8 = 4;

// PROTOCOL's ways.
pub const POOLS: u8 = 1;
#[cfg_attr(not(unix), allow(dead_code))] // the block's file is cut on POSIX only
pub const TRUNCATE: u8 = 2;
pub const CHANNELS: u8 = 3;
pub const PARAMETERS: u8 = 4;
pub const FLOOD: u8 = 5;
pub const TRICKLE: u8 = 6;
pub const DRIP: u8 = 7;
pub const DEAF: u8 = 8;
pub const ASSET: u8 = 9;
pub const ASSET_GROW: u8 = 10;
#[cfg_attr(not(unix), allow(dead_code))]
pub const ASSET_FIFO: u8 = 11;
#[cfg_attr(not(unix), allow(dead_code))]
pub const ASSET_LINK: u8 = 12;
pub const SECOND: u8 = 13;
#[cfg_attr(not(unix), allow(dead_code))]
pub const FORK: u8 = 14;
#[cfg_attr(not(unix), allow(dead_code))]
pub const HANG: u8 = 15;
pub const NO_MEMORY: u8 = 16;
static MODE: AtomicU8 = AtomicU8::new(0);
static POOL_AT: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)]; // the true offsets, put back before each block
#[cfg_attr(not(unix), allow(dead_code))]
static BLOCK_FD: AtomicI64 = AtomicI64::new(-1);

static STALL_AT: AtomicU64 = AtomicU64::new(0); // the block, from 1; 0 none
static STALL_US: AtomicU64 = AtomicU64::new(0);
static CALLS: AtomicU64 = AtomicU64::new(0);
static ODD: AtomicBool = AtomicBool::new(false);

/// OSCAIRN_TEST_WORKER_STALL, read before the audio thread starts.
pub fn read_stall() {
    let v = std::env::var("OSCAIRN_TEST_WORKER_STALL").unwrap_or_default();
    let (block, us) = v.split_once(':').unwrap_or_default();
    STALL_AT.store(block.trim().parse().unwrap_or(0), Relaxed);
    STALL_US.store(us.trim().parse().unwrap_or(0), Relaxed);
}

/// OSCAIRN_TEST_WORKER_HOSTILE, read before anything starts.
pub fn read_mode() {
    let ways = [
        "", "pools", "truncate", "channels", "parameters", "flood", "trickle", "drip", "deaf", "asset", "assetgrow", "assetfifo", "assetlink", "second",
        "fork", "hang", "nomemory",
    ];
    let v = std::env::var("OSCAIRN_TEST_WORKER_HOSTILE").unwrap_or_default();
    MODE.store(ways.iter().position(|w| *w == v).unwrap_or(0) as u8, Relaxed);
}
/// PROTOCOL's way, 0 for any other worker.
pub fn mode<const H: u8>() -> u8 {
    if H == PROTOCOL {
        MODE.load(Relaxed)
    } else {
        0
    }
}
/// TRUNCATE: a copy of the block's descriptor kept, to cut the file later.
pub fn keep_block<const H: u8>(fd: super::sys::Fd) {
    #[cfg(unix)]
    if mode::<H>() == TRUNCATE {
        extern "C" {
            fn dup(fd: std::ffi::c_int) -> std::ffi::c_int;
        }
        // SAFETY: a descriptor of ours.
        BLOCK_FD.store(i64::from(unsafe { dup(fd) }), Relaxed);
    }
    let _ = fd;
}

/// Before the plugin renders a block: the true sizes back (SIZES), or the stall (STALL).
///
/// # Safety
/// The audio thread's, s its node's mapped block.
#[inline(always)]
pub unsafe fn before_process<const H: u8>(s: *mut Shared, sizes: [u32; 3]) {
    if H == SIZES {
        // SAFETY: the caller's.
        unsafe { ((*s).maxFrames, (*s).inputChannels, (*s).outputChannels) = (sizes[0], sizes[1], sizes[2]) };
    }
    if mode::<H>() == POOLS && POOL_AT[0].load(Relaxed) | POOL_AT[1].load(Relaxed) != 0 {
        // SAFETY: the caller's.
        unsafe { ((*s).inputPool, (*s).outputPool) = (POOL_AT[0].load(Relaxed), POOL_AT[1].load(Relaxed)) };
    }
    if H == STALL && CALLS.fetch_add(1, Relaxed) + 1 == STALL_AT.load(Relaxed) {
        std::thread::sleep(std::time::Duration::from_micros(STALL_US.load(Relaxed)));
    }
}

/// After the block's results are written: the lies (SIZES, REPORT).
///
/// # Safety
/// As before_process.
#[inline(always)]
pub unsafe fn after_block<const H: u8>(s: *mut Shared) {
    // SAFETY: the caller's.
    let s = unsafe { &mut *s };
    if H == REPORT {
        let odd = !ODD.fetch_xor(true, Relaxed);
        let (nan, inf) = (f64::NAN, f64::INFINITY);
        s.activeVoices = if odd { u32::MAX } else { (1 << 16) + 1 };
        s.voiceNoteCount = if odd { u32::MAX } else { MAX_VOICE_NOTES + 1 };
        s.voiceCost = if odd { nan } else { -inf };
        for n in &mut s.voiceNotes {
            n.voices = u32::MAX;
            n.loudness = if odd { nan } else { -1.0 } as f32;
        }
        s.voiceNotes[0].loudness = inf as f32;
        s.importanceCount = if odd { u32::MAX } else { MAX_CONTEXTS + 1 };
        for c in &mut s.importance {
            c.voices = u16::MAX;
            c.count = u16::MAX;
            c.weight = if odd { nan } else { -1.0 } as f32;
            for v in &mut c.least {
                v.tier = 200;
                v.level_db = if odd { nan } else { inf } as f32;
                v.weight = if odd { -inf } else { nan } as f32;
            }
        }
    }
    if mode::<H>() == POOLS {
        if POOL_AT[0].load(Relaxed) | POOL_AT[1].load(Relaxed) == 0 {
            POOL_AT[0].store(s.inputPool, Relaxed);
            POOL_AT[1].store(s.outputPool, Relaxed);
        }
        s.inputPool = !7; // 4 GiB past the block: the engine's zeroing of its count lands outside any mapping
        s.outputPool = !7;
    }
    #[cfg(unix)]
    if mode::<H>() == TRUNCATE && CALLS.fetch_add(1, Relaxed) + 1 == 3 {
        extern "C" {
            fn ftruncate(fd: std::ffi::c_int, length: i64) -> std::ffi::c_int;
        }
        // SAFETY: our copy of the block's descriptor; refused where the engine sealed the file.
        unsafe { ftruncate(BLOCK_FD.load(Relaxed) as std::ffi::c_int, 0) };
    }
    if H == SIZES {
        s.maxFrames = 1 << 30; // 4 GiB a channel: every buffer this places lands past the mapping
        s.inputChannels = u32::MAX / 2;
        s.outputChannels = u32::MAX / 2;
    }
}

/// The assets ways' meddling beside the requests, until the returned flag is set: ASSET_GROW grows `files[0]` (held open
/// from now) after 10 ms; ASSET_FIFO and ASSET_LINK put at `files[0]` by turns a link of `files[1]` and a link of the FIFO
/// `files[2]`, or a symbolic link to `files[2]`.
pub fn meddle(way: u8, files: &[&str]) -> (std::sync::Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>) {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
    let done = stop.clone();
    let thread = match way {
        ASSET_GROW => {
            let file = std::fs::OpenOptions::new().write(true).open(&files[0]).ok();
            Some(std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(10));
                if let Some(f) = &file {
                    let _ = f.set_len(1 << 40);
                }
                while !done.load(Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(1)); // held open until the requests end
                }
            }))
        }
        #[cfg(unix)]
        ASSET_FIFO | ASSET_LINK => Some(std::thread::spawn(move || {
            let (name, staged) = (&files[0], format!("{}.next", files[0]));
            while !done.load(Relaxed) {
                let _ = std::fs::hard_link(&files[1], &staged);
                let _ = std::fs::rename(&staged, name);
                let _ = if way == ASSET_FIFO { std::fs::hard_link(&files[2], &staged) } else { std::os::unix::fs::symlink(&files[2], &staged) };
                let _ = std::fs::rename(&staged, name);
            }
        })),
        _ => None,
    };
    (stop, thread)
}
