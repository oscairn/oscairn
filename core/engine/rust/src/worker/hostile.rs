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
use super::{Shared, MAX_CONTEXTS, MAX_VOICE_NOTES};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

pub const NONE: u8 = 0;
pub const SIZES: u8 = 1;
pub const REPORT: u8 = 2;
pub const STALL: u8 = 3;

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
    if H == SIZES {
        s.maxFrames = 1 << 30; // 4 GiB a channel: every buffer this places lands past the mapping
        s.inputChannels = u32::MAX / 2;
        s.outputChannels = u32::MAX / 2;
    }
}
