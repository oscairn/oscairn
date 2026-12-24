// SPDX-License-Identifier: AGPL-3.0-or-later
// The device thread's work apart from cpal: block conversion, a duplex stream's ring, and that a callback allocates nothing
// (a counting allocator, as the audio spike used: every allocation made while a thread has COUNTING set is counted).

use oscairn_audio_device::core::{block_frames, input_block, Core, Ring, Sample, Stats};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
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

/// A callback that puts c / 4 + f / 1000 into output channel c, frame f, and input channel 0 into channel 1; counted in `calls`.
fn core(out: usize, input: usize, max: usize, ring: Option<Arc<Ring>>, calls: &Arc<AtomicU64>) -> (Core, Arc<Stats>) {
    let (stats, calls) = (Arc::new(Stats::default()), calls.clone());
    let process = move |inputs: &[Vec<f32>], outputs: &mut [Vec<f32>], _: u32| {
        calls.fetch_add(1, Relaxed);
        for (c, out) in outputs.iter_mut().enumerate() {
            out.iter_mut().enumerate().for_each(|(f, o)| *o = c as f32 * 0.25 + f as f32 * 0.001);
        }
        if let (Some(input), Some(out)) = (inputs.first(), outputs.get_mut(1)) {
            out.copy_from_slice(input);
        }
    };
    (Core::new(out, input, max, Box::new(process), ring, stats.clone()), stats)
}

#[test]
fn blocks_are_interleaved_and_converted() {
    let calls = Arc::new(AtomicU64::new(0));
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
    let calls = Arc::new(AtomicU64::new(0));
    let (mut core, _) = core(2, 0, 4, None, &calls);
    let mut data = [0f32; 20]; // ten frames: blocks of 4, 4 and 2
    core.output(&mut data);
    assert_eq!(calls.load(Relaxed), 3);
    assert_eq!((data[16], data[17]), (0.0, 0.25)); // frame 8 is the third block's first
}

#[test]
fn a_duplex_streams_input_reaches_the_output() {
    let calls = Arc::new(AtomicU64::new(0));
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
    let calls = Arc::new(AtomicU64::new(0));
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

/// A Rust callback is handed each channel exactly the block's length, and cleared, in a cut block too.
#[test]
fn a_rust_callback_gets_channels_of_the_blocks_length() {
    let ring = Arc::new(Ring::new(1 << 10));
    let stats = Arc::new(Stats::default());
    let mut blocks = 0;
    let process = move |inputs: &[Vec<f32>], outputs: &mut [Vec<f32>], frames: u32| {
        assert_eq!((inputs.len(), outputs.len()), (2, 2));
        assert!(inputs.iter().chain(outputs.iter()).all(|c| c.len() == frames as usize));
        assert!(outputs.iter().flatten().all(|&x| x == 0.0), "the last block's samples are gone");
        assert_eq!(frames, [4, 2, 4, 2][blocks % 4]);
        blocks += 1;
        outputs[0].copy_from_slice(&inputs[1]);
        outputs[1].copy_from_slice(&inputs[0]);
    };
    let mut core = Core::new(2, 2, 4, Box::new(process), Some(ring.clone()), stats.clone());
    let input: Vec<f32> = (0..12).map(|i| i as f32 / 16.0).collect();
    let mut out = [0f32; 12];
    for _ in 0..2 {
        input_block(&ring, &stats, &input);
        core.output(&mut out);
    }
    let swapped: Vec<f32> = input.chunks(2).flat_map(|f| [f[1], f[0]]).collect();
    assert_eq!(out.as_slice(), swapped);
}

/// What a device reports is never trusted: a range given backward and blocks of any length give a bounded stream, not a panic.
#[test]
fn hostile_device_numbers_are_bounded() {
    use oscairn_audio_device::pick_frames;
    assert_eq!(pick_frames(32, 4096, 128), 128);
    assert_eq!(pick_frames(32, 4096, 8), 32);
    assert_eq!(pick_frames(32, 4096, u32::MAX), 4096);
    assert_eq!(pick_frames(4096, 32, 128), 32);
    assert_eq!([0, 512, 2048, 2049, 8192, u32::MAX].map(block_frames), [2048, 2048, 2048, 4096, 8192, 65536]);
}

#[test]
fn a_ring_skips_its_oldest_and_no_more_than_it_holds() {
    let ring = Ring::new(8);
    for _ in 0..3 {
        assert!(ring.write([1.0, 2.0, 3.0, 4.0, 5.0].into_iter()));
        ring.skip(3);
        let mut out = [0.0; 2];
        assert!(ring.read(&mut out) && out == [4.0, 5.0], "{out:?}");
        ring.skip(usize::MAX);
        assert_eq!(ring.available(), 0);
    }
}
