// SPDX-License-Identifier: AGPL-3.0-or-later
//! What runs on the device's thread, apart from cpal: the engine's planar float blocks to and from the device's
//! interleaved samples, and the input stream's samples handed to the output callback of a duplex stream. All its
//! memory is made when the stream is opened; a callback allocates nothing and takes no lock.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Arc;

/// A device's sample format, converted from and to the engine's floats.
pub trait Sample: Copy + Default + Send + 'static {
    fn from_f32(x: f32) -> Self;
    fn to_f32(self) -> f32;
}

impl Sample for f32 {
    fn from_f32(x: f32) -> Self {
        x
    }
    fn to_f32(self) -> f32 {
        self
    }
}

impl Sample for i16 {
    fn from_f32(x: f32) -> Self {
        // `as` saturates and sends NaN to 0.
        (x * 32767.0).round() as i16
    }
    fn to_f32(self) -> f32 {
        f32::from(self) / 32768.0
    }
}

impl Sample for i32 {
    fn from_f32(x: f32) -> Self {
        (f64::from(x) * 2147483647.0).round() as i32
    }
    fn to_f32(self) -> f32 {
        (f64::from(self) / 2147483648.0) as f32
    }
}

/// A single-producer single-consumer ring of floats between a duplex stream's input callback and its output callback.
pub struct Ring {
    data: Box<[UnsafeCell<f32>]>, // each slot its own cell: the two threads never make a reference to the whole buffer
    mask: usize,
    written: AtomicUsize,
    read: AtomicUsize,
}

// SAFETY: one thread writes and one reads; each owns the part of `data` the counters give it.
unsafe impl Sync for Ring {}
// SAFETY: the buffer moves with the ring.
unsafe impl Send for Ring {}

impl Ring {
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.next_power_of_two();
        Ring { data: (0..capacity).map(|_| UnsafeCell::new(0.0)).collect(), mask: capacity - 1, written: AtomicUsize::new(0), read: AtomicUsize::new(0) }
    }
    pub fn available(&self) -> usize {
        self.written.load(Acquire).wrapping_sub(self.read.load(Acquire))
    }
    /// The producer's: all of `samples`, or none (false) when there is no room.
    pub fn write(&self, samples: impl ExactSizeIterator<Item = f32>) -> bool {
        let n = samples.len();
        let w = self.written.load(Relaxed);
        if n > self.mask + 1 - w.wrapping_sub(self.read.load(Acquire)) {
            return false;
        }
        for (i, s) in samples.enumerate() {
            // SAFETY: only this producer writes the slots between `written` and `read` + capacity.
            unsafe { *self.data[w.wrapping_add(i) & self.mask].get() = s };
        }
        self.written.store(w.wrapping_add(n), Release);
        true
    }
    /// The consumer's: drops up to `n` samples, the oldest first.
    pub fn skip(&self, n: usize) {
        let r = self.read.load(Relaxed);
        let have = self.written.load(Acquire).wrapping_sub(r);
        self.read.store(r.wrapping_add(n.min(have)), Release);
    }
    /// The consumer's: fills `out`, and says whether it was all there (the rest is silence).
    pub fn read(&self, out: &mut [f32]) -> bool {
        let r = self.read.load(Relaxed);
        let have = self.written.load(Acquire).wrapping_sub(r);
        let n = out.len().min(have);
        for (i, o) in out[..n].iter_mut().enumerate() {
            // SAFETY: only this consumer reads the slots between `read` and `written`.
            *o = unsafe { *self.data[r.wrapping_add(i) & self.mask].get() };
        }
        out[n..].fill(0.0);
        self.read.store(r.wrapping_add(n), Release);
        n == out.len()
    }
}

/// What a stream reports, read from another thread.
#[derive(Default)]
pub struct Stats {
    pub callbacks: AtomicU64,
    pub xruns: AtomicU64,
    pub input_short: AtomicU64,
    pub errors: AtomicU64,
    pub latency_ns: AtomicU64,
    pub lost: AtomicI32,
    /// Whether this host reports xruns at all (ALSA does): 1 or 0.
    pub reports_xruns: AtomicI64,
}

/// The engine's callback: each vector is one channel, exactly `frames` samples. It runs on the device's thread, so it must not
/// allocate, lock or resize a vector.
pub type Process = Box<dyn FnMut(&[Vec<f32>], &mut [Vec<f32>], u32) + Send>;

/// The most channels a stream opens in a direction (AudioConfiguration.h's bound).
pub const MAX_CHANNELS: usize = 256;

/// The longest block the engine's callback is handed; a longer device block is cut.
const MAX_BLOCK: usize = 1 << 16;

/// The block the callbacks are cut into: a device's block is the one asked for, but a host may give more. Bounded, whatever a device reports.
pub fn block_frames(frames: u32) -> usize {
    (frames as usize).clamp(2048, MAX_BLOCK).next_power_of_two()
}

/// The output callback's work: the planar blocks the engine's callback is handed, made once.
pub struct Core {
    out_channels: usize,
    in_channels: usize,
    max_frames: usize,
    /// A vector per channel, each made `max_frames` long and only shortened to a block after.
    outputs: Vec<Vec<f32>>,
    inputs: Vec<Vec<f32>>,
    in_interleaved: Vec<f32>,
    process: Process,
    ring: Option<Arc<Ring>>,
    stats: Arc<Stats>,
}

impl Core {
    pub fn new(out_channels: usize, in_channels: usize, max_frames: usize, process: Process, ring: Option<Arc<Ring>>, stats: Arc<Stats>) -> Self {
        Core {
            out_channels,
            in_channels,
            max_frames,
            outputs: (0..out_channels).map(|_| vec![0.0; max_frames]).collect(),
            inputs: (0..in_channels).map(|_| vec![0.0; max_frames]).collect(),
            in_interleaved: vec![0.0; in_channels * max_frames],
            process,
            ring,
            stats,
        }
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// One output callback: `data` is the device's interleaved block, whatever its length (cut into blocks the engine takes).
    pub fn output<T: Sample>(&mut self, data: &mut [T]) {
        self.stats.callbacks.fetch_add(1, Relaxed);
        let total = data.len() / self.out_channels.max(1);
        let mut done = 0;
        while done < total {
            let n = (total - done).min(self.max_frames);
            if self.in_channels > 0 {
                let want = n * self.in_channels;
                let whole = match &self.ring {
                    Some(ring) => ring.read(&mut self.in_interleaved[..want]),
                    None => {
                        self.in_interleaved[..want].fill(0.0);
                        true
                    }
                };
                if !whole {
                    self.stats.input_short.fetch_add(1, Relaxed);
                }
                for (c, input) in self.inputs.iter_mut().enumerate() {
                    input.clear();
                    input.extend(self.in_interleaved[..want].iter().skip(c).step_by(self.in_channels));
                }
            }
            for output in &mut self.outputs {
                output.clear();
                output.resize(n, 0.0); // within the capacity made in `new`
            }
            (self.process)(&self.inputs, &mut self.outputs, n as u32);
            let block = &mut data[done * self.out_channels..(done + n) * self.out_channels];
            for (c, output) in self.outputs.iter().enumerate() {
                for (to, from) in block.iter_mut().skip(c).step_by(self.out_channels).zip(output) {
                    *to = T::from_f32(*from);
                }
            }
            done += n;
        }
    }
}

/// An input callback: the device's interleaved samples into the ring as floats (all or none: a full ring drops the block).
pub fn input_block<T: Sample>(ring: &Ring, stats: &Stats, data: &[T]) {
    if !ring.write(data.iter().map(|s| s.to_f32())) {
        stats.input_short.fetch_add(1, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A producer and a consumer at once, as a duplex stream's two callbacks: every sample arrives, in order (run under Miri,
    /// it also checks neither thread makes a reference that aliases the other's).
    #[test]
    fn ring_hands_samples_across_threads_in_order() {
        let ring = Arc::new(Ring::new(8));
        let total = if cfg!(miri) { 200 } else { 20_000 };
        let producer = {
            let ring = ring.clone();
            std::thread::spawn(move || {
                let mut next = 0;
                while next < total {
                    if ring.write((next..next + 3).map(|x| x as f32)) {
                        next += 3;
                    }
                    std::thread::yield_now();
                }
            })
        };
        let (mut seen, mut out) = (0, [0f32; 3]);
        while seen < total {
            if ring.available() >= 3 {
                assert!(ring.read(&mut out));
                assert_eq!(out, [seen as f32, (seen + 1) as f32, (seen + 2) as f32]);
                seen += 3;
            }
            std::thread::yield_now();
        }
        producer.join().unwrap();
    }
}
