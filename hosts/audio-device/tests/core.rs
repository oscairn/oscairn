// SPDX-License-Identifier: AGPL-3.0-or-later
// The device thread's work apart from cpal: block conversion, a duplex stream's ring, and that a callback allocates nothing
// (a counting allocator, as the audio spike used: every allocation made while a thread has COUNTING set is counted).

use oscairn_audio_device::core::{input_block, Core, Ring, Sample, Stats};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

struct Counting;
thread_local! { static COUNTING: Cell<bool> = const { Cell::new(false) }; }
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
// SAFETY: forwards to the system allocator, counting.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.fetch_add(1, Relaxed);
        }
        // SAFETY: as the system allocator's.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: as the system allocator's.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.fetch_add(1, Relaxed);
        }
        // SAFETY: as the system allocator's.
        unsafe { System.realloc(p, l, n) }
    }
}
#[global_allocator]
static A: Counting = Counting;

/// The engine's callback, as a test plays it: output channel c, frame f holds c / 4 + f / 1000, and input channel 0 replaces channel 1.
unsafe extern "C" fn process(user: *mut c_void, inputs: *const *const f32, ni: u32, outputs: *const *mut f32, no: u32, frames: u32) {
    // SAFETY: Core's own blocks, `frames` long.
    unsafe {
        let calls = &*(user as *const AtomicU64);
        calls.fetch_add(1, Relaxed);
        for c in 0..no as usize {
            let out = std::slice::from_raw_parts_mut(*outputs.add(c), frames as usize);
            for (f, o) in out.iter_mut().enumerate() {
                *o = c as f32 * 0.25 + f as f32 * 0.001;
            }
        }
        if ni > 0 && no > 1 {
            let input = std::slice::from_raw_parts(*inputs, frames as usize);
            let out = std::slice::from_raw_parts_mut(*outputs.add(1), frames as usize);
            out.copy_from_slice(input);
        }
    }
}

fn core(out: usize, input: usize, max: usize, ring: Option<Arc<Ring>>, calls: &AtomicU64) -> (Core, Arc<Stats>) {
    let stats = Arc::new(Stats::default());
    (Core::new(out, input, max, process, calls as *const AtomicU64 as *mut c_void, ring, stats.clone()), stats)
}

#[test]
fn blocks_are_interleaved_and_converted() {
    let calls = AtomicU64::new(0);
    let (mut core, stats) = core(2, 0, 64, None, &calls);
    let mut f = [0f32; 8];
    core.output(&mut f);
    assert_eq!(f, [0.0, 0.25, 0.001, 0.251, 0.002, 0.252, 0.003, 0.253]);
    let mut s = [0i16; 4];
    core.output(&mut s);
    assert_eq!(s, [0, 8192, 33, 8225]); // 0.25 and 0.001 (+ 0.25) of 32767, rounded
    let mut i = [0i32; 2];
    core.output(&mut i);
    assert_eq!(i, [0, 536870912]);
    assert_eq!(stats.callbacks.load(Relaxed), 3);
    // Out of range is clamped, not wrapped; NaN is silence.
    assert_eq!(<i16 as Sample>::from_f32(2.0), i16::MAX);
    assert_eq!(<i16 as Sample>::from_f32(-2.0), i16::MIN);
    assert_eq!(<i16 as Sample>::from_f32(f32::NAN), 0);
    assert_eq!(<i32 as Sample>::from_f32(2.0), i32::MAX);
}

#[test]
fn a_long_callback_is_cut_into_blocks() {
    let calls = AtomicU64::new(0);
    let (mut core, _) = core(2, 0, 4, None, &calls);
    let mut data = [0f32; 20]; // ten frames: blocks of 4, 4 and 2
    core.output(&mut data);
    assert_eq!(calls.load(Relaxed), 3);
    assert_eq!((data[16], data[17]), (0.0, 0.25)); // frame 8 is the third block's first
}

#[test]
fn a_duplex_streams_input_reaches_the_output() {
    let calls = AtomicU64::new(0);
    let ring = Arc::new(Ring::new(64));
    let (mut core, stats) = core(2, 1, 8, Some(ring.clone()), &calls);
    input_block(&ring, &stats, &[0.5f32, -0.5, 0.25, 0.0]);
    let mut out = [0f32; 8];
    core.output(&mut out); // four frames: the input on output channel 1
    assert_eq!([out[1], out[3], out[5], out[7]], [0.5, -0.5, 0.25, 0.0]);
    assert_eq!(stats.input_short.load(Relaxed), 0);
    core.output(&mut out); // the input has nothing more: silence, counted
    assert_eq!([out[1], out[3]], [0.0, 0.0]);
    assert_eq!(stats.input_short.load(Relaxed), 1);
    // A ring that is full drops the block, counted.
    let before = stats.input_short.load(Relaxed);
    for _ in 0..32 {
        input_block(&ring, &stats, &[0.0f32; 4]);
    }
    assert!(stats.input_short.load(Relaxed) > before);
}

#[test]
fn the_callback_allocates_nothing() {
    let calls = AtomicU64::new(0);
    let ring = Arc::new(Ring::new(1 << 12));
    let (mut core, stats) = core(6, 2, 256, Some(ring.clone()), &calls);
    let mut out32 = vec![0f32; 6 * 128];
    let mut out16 = vec![0i16; 6 * 128];
    let mut outi = vec![0i32; 6 * 300]; // longer than a block: cut
    let input = vec![0.1f32; 2 * 128];
    ALLOCATIONS.store(0, Relaxed);
    COUNTING.with(|c| c.set(true));
    for _ in 0..1000 {
        input_block(&ring, &stats, &input);
        core.output(&mut out32);
        core.output(&mut out16);
        input_block(&ring, &stats, &input);
        core.output(&mut outi);
    }
    COUNTING.with(|c| c.set(false));
    assert!(calls.load(Relaxed) >= 3000);
    assert_eq!(ALLOCATIONS.load(Relaxed), 0, "the callback allocated");
}

#[test]
fn channels_are_chosen_as_the_engine_plays_them() {
    use oscairn_audio_device::pick_channels;
    assert_eq!(pick_channels(&[8, 8, 8], 2, false), Some(8), "an interface offering only more: its fewest, the request in the first channels");
    assert_eq!(pick_channels(&[2, 8], 2, false), Some(2));
    assert_eq!(pick_channels(&[1], 2, false), Some(1), "a mono device opens, and the engine folds");
    assert_eq!(pick_channels(&[1, 6], 2, false), Some(1));
    assert_eq!(pick_channels(&[8], 2, true), None, "a profile's channel map asks for exactly its channels");
    assert_eq!(pick_channels(&[6, 8], 6, true), Some(6));
    assert_eq!(pick_channels(&[], 2, false), None);
}
