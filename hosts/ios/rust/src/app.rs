// SPDX-License-Identifier: AGPL-3.0-or-later
//! The app's lifecycle as the Swift shell drives it through `oscairn_ios.h`: started once the audio session is active
//! (binaries forbidden, the linked-in engines registered), MIDI taken on CoreMIDI's thread and handed to the audio
//! thread without a lock or an allocation, blocks rendered, and stopped.
use crate::register_built_in_engines;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Mutex;

/// The block's frames at most, as AudioSession.swift bounds what the hardware gives.
pub const MAX_BLOCK: u32 = 8192;
/// The universal packets queued for the audio thread at most; more are dropped until it takes them.
pub const MIDI_PACKETS: usize = 1024;
/// The words CoreMIDI hands over in one call at most: a MIDIEventPacket's.
pub const MAX_MIDI_WORDS: usize = 64;

/// One MIDI universal packet (1 to 4 words, unused ones 0) and the host time it came at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ump {
    pub time: u64,
    pub words: [u32; 4],
}

/// A universal packet's length in words, from its message type (the first word's top four bits).
fn ump_words(first: u32) -> usize {
    match first >> 28 {
        0x0..=0x2 | 0x6 | 0x7 => 1,
        0x3 | 0x4 | 0x8..=0xa => 2,
        0xb | 0xc => 3,
        _ => 4,
    }
}

/// CoreMIDI's thread writes, the audio thread reads: one writer, one reader, so atomics alone keep it whole.
struct Queue {
    slots: [(AtomicU64, [AtomicU32; 4]); MIDI_PACKETS],
    written: AtomicUsize,
    read: AtomicUsize,
}

impl Queue {
    const fn new() -> Queue {
        #[allow(clippy::declare_interior_mutable_const)]
        const SLOT: (AtomicU64, [AtomicU32; 4]) = (AtomicU64::new(0), [const { AtomicU32::new(0) }; 4]);
        Queue { slots: [SLOT; MIDI_PACKETS], written: AtomicUsize::new(0), read: AtomicUsize::new(0) }
    }
    /// Every whole packet in `words`, or none when they do not all fit; a packet cut short at the end is left out.
    fn push(&self, words: &[u32], time: u64) -> bool {
        let mut packets = [(0, 0); MAX_MIDI_WORDS];
        let (mut count, mut at) = (0, 0);
        while let Some(&first) = words.get(at) {
            let n = ump_words(first);
            if at + n > words.len() {
                break;
            }
            packets[count] = (at, n);
            (count, at) = (count + 1, at + n);
        }
        let written = self.written.load(Relaxed);
        if MIDI_PACKETS - written.wrapping_sub(self.read.load(Acquire)) < count {
            return false;
        }
        for (i, &(start, n)) in packets[..count].iter().enumerate() {
            let (slot_time, slot) = &self.slots[written.wrapping_add(i) % MIDI_PACKETS];
            slot_time.store(time, Relaxed);
            for (k, word) in slot.iter().enumerate() {
                word.store(if k < n { words[start + k] } else { 0 }, Relaxed);
            }
        }
        self.written.store(written.wrapping_add(count), Release);
        true
    }
    /// The packets waiting, at most `out.len()`: how many were taken.
    fn take(&self, out: &mut [Ump]) -> usize {
        let read = self.read.load(Relaxed);
        let count = self.written.load(Acquire).wrapping_sub(read).min(out.len());
        for (i, ump) in out[..count].iter_mut().enumerate() {
            let (time, words) = &self.slots[read.wrapping_add(i) % MIDI_PACKETS];
            *ump = Ump { time: time.load(Relaxed), words: words.each_ref().map(|w| w.load(Relaxed)) };
        }
        self.read.store(read.wrapping_add(count), Release);
        count
    }
}

static MIDI: Queue = Queue::new();
static RUNNING: AtomicBool = AtomicBool::new(false);
static BLOCK: AtomicU32 = AtomicU32::new(0);
/// Whether the engines are registered: once a process, so a start after a stop does not register them again.
static REGISTERED: Mutex<bool> = Mutex::new(false);

/// Starts the app at the audio session's `sample_rate` and `block`: binaries forbidden for the rest of the process, the
/// engines registered from `plugins` (the app's folder holding their bundle folders), MIDI and blocks taken from then.
pub fn start(plugins: &Path, sample_rate: f64, block: u32) -> Result<(), String> {
    if !sample_rate.is_finite() || sample_rate <= 0.0 || !(1..=MAX_BLOCK).contains(&block) {
        return Err(format!("no audio at {sample_rate} Hz in blocks of {block}"));
    }
    oscairn_clap_host::forbid_dynamic_loading();
    let mut registered = REGISTERED.lock().map_err(|_| "the engines' registration panicked")?;
    if !*registered {
        register_built_in_engines(plugins)?;
        *registered = true;
    }
    BLOCK.store(block, Relaxed);
    RUNNING.store(true, Release);
    Ok(())
}

/// Stops taking MIDI and playing blocks; a later [`start`] resumes. Packets still queued are let go by the next block.
pub fn stop() {
    RUNNING.store(false, Release);
}

/// MIDI from CoreMIDI, on its thread: false when it was dropped (not running, or the audio thread is behind).
pub fn midi(words: &[u32], host_time: u64) -> bool {
    RUNNING.load(Acquire) && MIDI.push(&words[..words.len().min(MAX_MIDI_WORDS)], host_time)
}

/// One block on the audio thread, allocating nothing: the MIDI since the last one taken, the block written; how many
/// packets it took. None when the channels differ in length or are longer than the session's block.
pub fn render(left: &mut [f32], right: &mut [f32], _sample_time: f64) -> Option<usize> {
    let running = RUNNING.load(Acquire);
    let mut events = [Ump::default(); MIDI_PACKETS];
    let taken = MIDI.take(&mut events);
    let block = BLOCK.load(Relaxed) as usize;
    if left.len() != right.len() || left.len() > block {
        return None;
    }
    // shortcut: no engine is linked into the app yet, so its MIDI is taken and the block is silent; the engine's graph
    // plays here once oscairn-ios links it (docs/ios.md, Not built yet).
    left.fill(0.0);
    right.fill(0.0);
    Some(if running { taken } else { 0 })
}

/// The folder of the app's program, which holds the engines' bundle folders.
fn program_folder() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// `oscairn_ios_start`: the app started from its program's folder; false (and why, on stderr) when it cannot be.
#[no_mangle]
pub extern "C" fn oscairn_ios_start(sample_rate: f64, block: u32) -> bool {
    let started = program_folder().ok_or_else(|| "the app's folder is unknown".to_string()).and_then(|f| start(&f, sample_rate, block));
    started.map_err(|why| eprintln!("oscairn: not started: {why}")).is_ok()
}

/// `oscairn_ios_stop`.
#[no_mangle]
pub extern "C" fn oscairn_ios_stop() {
    stop();
}

/// `oscairn_ios_midi`: `count` words at `words`, read as hostile (null, or more than a packet holds, is cut).
///
/// # Safety
/// `words` is null or holds `count` words for the call.
#[no_mangle]
pub unsafe extern "C" fn oscairn_ios_midi(words: *const u32, count: u32, host_time: u64) {
    if !words.is_null() && words.is_aligned() {
        let count = (count as usize).min(MAX_MIDI_WORDS);
        // SAFETY: the caller's aligned `count` words, at most a packet's.
        midi(unsafe { std::slice::from_raw_parts(words, count) }, host_time);
    }
}

/// `oscairn_ios_render`: 0, or kAudio_ParamError (-50) for null/misaligned channels or a block longer than the session's.
///
/// # Safety
/// `left` and `right` are null or each hold `frames` samples for the call, apart from each other.
#[no_mangle]
pub unsafe extern "C" fn oscairn_ios_render(left: *mut f32, right: *mut f32, frames: u32, sample_time: f64) -> i32 {
    const PARAM_ERR: i32 = -50;
    if left.is_null() || right.is_null() || !left.is_aligned() || !right.is_aligned() || left == right || frames > MAX_BLOCK {
        return PARAM_ERR;
    }
    // SAFETY: two distinct buffers of `frames` samples, the caller's for the call.
    let (left, right) = unsafe { (std::slice::from_raw_parts_mut(left, frames as usize), std::slice::from_raw_parts_mut(right, frames as usize)) };
    render(left, right, sample_time).map_or(PARAM_ERR, |_| 0)
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_whole_and_their_lengths_read_from_their_type() {
        let q = Queue::new();
        let note_on = 0x2090_3c64; // MIDI 1.0 channel voice: one word
        let sysex = [0x3016_7e7f, 0x0601_0000]; // seven-bit system exclusive: two words
        assert!(q.push(&[note_on, sysex[0], sysex[1], 0x3016_7e7f], 7), "the cut-off last packet is left out");
        let mut out = [Ump::default(); 4];
        assert_eq!(q.take(&mut out), 2);
        assert_eq!(out[0], Ump { time: 7, words: [note_on, 0, 0, 0] });
        assert_eq!(out[1], Ump { time: 7, words: [sysex[0], sysex[1], 0, 0] });
        assert_eq!(q.take(&mut out), 0);
        assert_eq!([0x0u32, 0x3, 0xb, 0x5, 0xf].map(|t| ump_words(t << 28)), [1, 2, 3, 4, 4]);
    }

    #[test]
    fn a_full_queue_drops_whole_calls_and_takes_again_once_read() {
        let q = Queue::new();
        let packet = [0x2090_3c64u32; 64];
        for _ in 0..MIDI_PACKETS / 64 {
            assert!(q.push(&packet, 0));
        }
        assert!(!q.push(&[0x2080_3c00], 1), "full: dropped");
        let mut out = [Ump::default(); 10];
        assert_eq!(q.take(&mut out), 10, "at most what fits");
        assert!(!q.push(&packet, 2), "64 do not fit in 10: none of them queued");
        assert!(q.push(&packet[..10], 3));
        let mut all = [Ump::default(); MIDI_PACKETS + 1];
        assert_eq!(q.take(&mut all), MIDI_PACKETS);
        assert_eq!(all[MIDI_PACKETS - 1].time, 3);
    }
}
