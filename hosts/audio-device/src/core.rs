// SPDX-License-Identifier: AGPL-3.0-or-later
//! What runs on the device's thread, apart from cpal: the engine's planar float blocks to and from the device's
//! interleaved samples, and the input stream's samples handed to the output callback of a duplex stream. All its
//! memory is made when the stream is opened; a callback allocates nothing and takes no lock.

use std::cell::UnsafeCell;
use std::ffi::c_void;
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
    data: UnsafeCell<Box<[f32]>>,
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
        Ring { data: UnsafeCell::new(vec![0.0; capacity].into_boxed_slice()), mask: capacity - 1, written: AtomicUsize::new(0), read: AtomicUsize::new(0) }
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
        // SAFETY: only this producer writes the slots between `written` and `read` + capacity.
        let data = unsafe { &mut *self.data.get() };
        for (i, s) in samples.enumerate() {
            data[w.wrapping_add(i) & self.mask] = s;
        }
        self.written.store(w.wrapping_add(n), Release);
        true
    }
    /// The consumer's: fills `out`, and says whether it was all there (the rest is silence).
    pub fn read(&self, out: &mut [f32]) -> bool {
        let r = self.read.load(Relaxed);
        let have = self.written.load(Acquire).wrapping_sub(r);
        let n = out.len().min(have);
        // SAFETY: only this consumer reads the slots between `read` and `written`.
        let data = unsafe { &*self.data.get() };
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = data[r.wrapping_add(i) & self.mask];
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

pub type Process = unsafe extern "C" fn(user: *mut c_void, inputs: *const *const f32, num_inputs: u32, outputs: *const *mut f32, num_outputs: u32, frames: u32);

/// The output callback's work: the planar blocks the engine's callback is handed, made once.
pub struct Core {
    out_channels: usize,
    in_channels: usize,
    max_frames: usize,
    out_planar: Vec<f32>,
    in_planar: Vec<f32>,
    in_interleaved: Vec<f32>,
    out_ptrs: Vec<*mut f32>,
    in_ptrs: Vec<*const f32>,
    process: Process,
    user: *mut c_void,
    ring: Option<Arc<Ring>>,
    stats: Arc<Stats>,
}

// SAFETY: the pointers point into this struct's own vectors (which do not move once made) and at the engine's
// callback state, which is made to be called from the device's thread.
unsafe impl Send for Core {}

impl Core {
    pub fn new(out_channels: usize, in_channels: usize, max_frames: usize, process: Process, user: *mut c_void, ring: Option<Arc<Ring>>, stats: Arc<Stats>) -> Self {
        let mut core = Core {
            out_channels,
            in_channels,
            max_frames,
            out_planar: vec![0.0; out_channels * max_frames],
            in_planar: vec![0.0; in_channels * max_frames],
            in_interleaved: vec![0.0; in_channels * max_frames],
            out_ptrs: Vec::with_capacity(out_channels),
            in_ptrs: Vec::with_capacity(in_channels),
            process,
            user,
            ring,
            stats,
        };
        let out = core.out_planar.as_mut_ptr();
        let inp = core.in_planar.as_ptr();
        // SAFETY: each channel's block lies inside its vector.
        unsafe {
            for c in 0..out_channels {
                core.out_ptrs.push(out.add(c * max_frames));
            }
            for c in 0..in_channels {
                core.in_ptrs.push(inp.add(c * max_frames));
            }
        }
        core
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
                for f in 0..n {
                    for c in 0..self.in_channels {
                        self.in_planar[c * self.max_frames + f] = self.in_interleaved[f * self.in_channels + c];
                    }
                }
            }
            for c in 0..self.out_channels {
                self.out_planar[c * self.max_frames..c * self.max_frames + n].fill(0.0);
            }
            // SAFETY: the pointers are this core's own blocks, `n` samples of each fit them; the engine's callback is not
            // re-entered (one device thread).
            unsafe { (self.process)(self.user, self.in_ptrs.as_ptr(), self.in_channels as u32, self.out_ptrs.as_ptr(), self.out_channels as u32, n as u32) };
            let block = &mut data[done * self.out_channels..(done + n) * self.out_channels];
            for f in 0..n {
                for c in 0..self.out_channels {
                    block[f * self.out_channels + c] = T::from_f32(self.out_planar[c * self.max_frames + f]);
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
