// SPDX-License-Identifier: AGPL-3.0-or-later
//! Timing histograms for the audio path (engine.timing; plugin-host/include/oscairn/timing.h): recorded by one thread at a
//! time, the audio thread or a graph helper rendering for it, with no allocation, lock or system call; read, reset and
//! warmed up from any thread.
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering::*};

/// Histogram::buckets: bucket 0 below 16 us, bucket i (1 to 12) from 16·2^(i-1) up to 16·2^i us, the last at or above 65.536 ms.
pub const BUCKETS: usize = 14;
/// BlockTiming::warmupBlocks: 1.4 s at 128 frames and 48 kHz, 5.5 s at 512.
pub const WARMUP_BLOCKS: u32 = 512;

/// One measurement's distribution: its buckets, the largest value and when it was (ns from the window's start), and the
/// thread CPU time of the block that took the largest.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Histogram {
    pub counts: [u64; BUCKETS],
    pub max_ns: i64,
    pub max_at: i64,
    pub max_cpu_ns: i64,
}
impl Histogram {
    /// The bucket's upper bound in microseconds; the last bucket has none.
    pub const fn upper_microseconds(i: usize) -> u64 {
        16 << i
    }
    pub fn bucket(ns: i64) -> usize {
        let n = if ns <= 0 { 0 } else { ns as u64 / 16000 };
        ((u64::BITS - n.leading_zeros()) as usize).min(BUCKETS - 1)
    }
    pub fn count(&self) -> u64 {
        self.counts.iter().sum()
    }
    /// Histogram::percentileMicroseconds: the value at or below which the fraction `q` of the values lie: the upper bound of
    /// the bucket that holds it, no more than the largest value; 0 when empty.
    pub fn percentile_microseconds(&self, q: f64) -> f64 {
        let (n, most) = (self.count(), self.max_ns as f64 / 1e3);
        if n == 0 {
            return 0.0;
        }
        let rank = ((q * n as f64).ceil() as u64).max(1);
        let mut seen = 0;
        for (i, &c) in self.counts.iter().enumerate().take(BUCKETS - 1) {
            seen += c;
            if seen >= rank {
                return most.min(Histogram::upper_microseconds(i) as f64);
            }
        }
        most
    }
}

/// What a window holds: steady and startup, and the seconds from its first block to its last.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Snapshot {
    pub steady: Histogram,
    pub startup: Histogram,
    pub seconds: f64,
}

/// Written by the recording thread only, so plain loads and stores, no read-modify-write.
#[derive(Default)]
struct Live {
    counts: [AtomicU64; BUCKETS],
    max_ns: AtomicI64,
    max_at: AtomicI64,
    max_cpu_ns: AtomicI64,
}
impl Live {
    fn add(&self, ns: i64, at: i64, cpu: i64) {
        let c = &self.counts[Histogram::bucket(ns)];
        c.store(c.load(Relaxed) + 1, Relaxed);
        if ns > self.max_ns.load(Relaxed) {
            self.max_ns.store(ns, Relaxed);
            self.max_at.store(at, Relaxed);
            self.max_cpu_ns.store(cpu, Relaxed);
        }
    }
    fn clear(&self) {
        self.counts.iter().for_each(|c| c.store(0, Relaxed));
        self.max_ns.store(0, Relaxed);
        self.max_at.store(0, Relaxed);
        self.max_cpu_ns.store(0, Relaxed);
    }
    fn read(&self) -> Histogram {
        Histogram {
            counts: std::array::from_fn(|i| self.counts[i].load(Relaxed)),
            max_ns: self.max_ns.load(Relaxed),
            max_at: self.max_at.load(Relaxed),
            max_cpu_ns: self.max_cpu_ns.load(Relaxed),
        }
    }
}

/// A measurement taken once per block, in two histograms since the last reset: startup, for the first WARMUP_BLOCKS blocks
/// after it is made or warm_up is called (a device start, a Performance load, a worker's restart), and steady after.
pub struct BlockTiming {
    steady: Live,
    startup: Live,
    resets: AtomicU32,
    reset_done: AtomicU32,
    warmups: AtomicU32,
    last: AtomicI64,
    // The recording thread's own (atomics only so the struct is Sync; one writer, relaxed).
    warmup_seen: AtomicU32,
    warmup_left: AtomicU32,
    origin: AtomicI64,
    started: AtomicU32,
}
impl Default for BlockTiming {
    fn default() -> Self {
        BlockTiming {
            steady: Live::default(),
            startup: Live::default(),
            resets: AtomicU32::new(0),
            reset_done: AtomicU32::new(0),
            warmups: AtomicU32::new(0),
            last: AtomicI64::new(0),
            warmup_seen: AtomicU32::new(0),
            warmup_left: AtomicU32::new(WARMUP_BLOCKS),
            origin: AtomicI64::new(0),
            started: AtomicU32::new(0),
        }
    }
}
impl BlockTiming {
    /// The recording thread. `at`: when, in nanoseconds on its clock; `cpu`: kept beside the largest value.
    pub fn record(&self, ns: i64, at: i64, cpu: i64) {
        let r = self.resets.load(Acquire);
        if r != self.reset_done.load(Relaxed) {
            self.steady.clear();
            self.startup.clear();
            self.origin.store(at, Relaxed);
            self.started.store(1, Relaxed);
            self.reset_done.store(r, Release);
        }
        let w = self.warmups.load(Relaxed);
        if w != self.warmup_seen.load(Relaxed) {
            self.warmup_seen.store(w, Relaxed);
            self.warmup_left.store(WARMUP_BLOCKS, Relaxed);
        }
        if self.started.load(Relaxed) == 0 {
            self.origin.store(at, Relaxed);
            self.started.store(1, Relaxed);
        }
        let origin = self.origin.load(Relaxed);
        let left = self.warmup_left.load(Relaxed);
        if left > 0 {
            self.warmup_left.store(left - 1, Relaxed);
            self.startup.add(ns, at - origin, cpu);
        } else {
            self.steady.add(ns, at - origin, cpu);
        }
        self.last.store(at - origin, Relaxed);
    }
    /// Any thread: what the window holds (empty while a reset waits for the next block).
    pub fn read(&self) -> Snapshot {
        if self.resets.load(Acquire) != self.reset_done.load(Acquire) {
            return Snapshot::default();
        }
        Snapshot { steady: self.steady.read(), startup: self.startup.read(), seconds: self.last.load(Relaxed) as f64 / 1e9 }
    }
    /// Any thread: a new window from the next block; the recording thread clears it then.
    pub fn reset(&self) {
        self.resets.fetch_add(1, Release);
    }
    /// Any thread: the next WARMUP_BLOCKS blocks count as startup.
    pub fn warm_up(&self) {
        self.warmups.fetch_add(1, Relaxed);
    }
}

/// A plugin worker's blocks as the engine takes them (RFC 0045's timing report; timing.h's WorkerTiming): the round trip,
/// until the engine came for the block (collect), until the worker's audio thread ran (wake), its run, and its CPU time.
#[derive(Default)]
pub struct WorkerTiming {
    pub round_trip: BlockTiming,
    pub collect: BlockTiming,
    pub wake: BlockTiming,
    pub run: BlockTiming,
    pub cpu: BlockTiming,
    /// warm_up()s: its node's blocks late from here are its start's, not "too slow".
    pub starts: AtomicU32,
    /// Only with the cost-counters feature: the blocks handed to the worker, the bytes copied between the engine and the shared block, and
    /// the system calls made for them (a doorbell's wake, a sleep on the block's end). One writer, the node's audio thread.
    #[cfg(feature = "cost-counters")]
    pub counted: [AtomicU64; 4],
}
impl WorkerTiming {
    /// The worker host's measurement `which` (0 round trip, 1 collect, 2 wake, 3 run, 4 cpu).
    pub fn measurement(&self, which: u32) -> &BlockTiming {
        match which {
            1 => &self.collect,
            2 => &self.wake,
            3 => &self.run,
            4 => &self.cpu,
            _ => &self.round_trip,
        }
    }
    pub fn reset(&self) {
        [&self.round_trip, &self.collect, &self.wake, &self.run, &self.cpu].iter().for_each(|t| t.reset());
    }
    pub fn warm_up(&self) {
        [&self.round_trip, &self.collect, &self.wake, &self.run, &self.cpu].iter().for_each(|t| t.warm_up());
        self.starts.fetch_add(1, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_by_powers_of_two() {
        assert_eq!(Histogram::bucket(-5), 0);
        assert_eq!(Histogram::bucket(15_999), 0);
        assert_eq!(Histogram::bucket(16_000), 1);
        assert_eq!(Histogram::bucket(31_999), 1);
        assert_eq!(Histogram::bucket(32_000), 2);
        assert_eq!(Histogram::bucket(65_536_000), 13);
        assert_eq!(Histogram::bucket(i64::MAX), 13);
        assert_eq!(Histogram::upper_microseconds(12), 65_536);
    }

    /// session.cpp's histogram() values.
    #[test]
    fn percentiles_are_their_buckets_upper_bounds() {
        let mut h = Histogram::default();
        assert_eq!(h.percentile_microseconds(0.5), 0.0);
        (h.counts[1], h.counts[5], h.counts[13], h.max_ns) = (98, 1, 1, 100_000_000);
        assert_eq!([0.5, 0.98, 0.99, 0.999, 1.0].map(|q| h.percentile_microseconds(q)), [32.0, 32.0, 512.0, 100_000.0, 100_000.0]);
        h = Histogram { max_ns: 3_000_000, ..Default::default() };
        h.counts[8] = 1;
        assert_eq!(h.percentile_microseconds(0.5), 3000.0, "never more than the maximum");
    }

    #[test]
    fn startup_then_steady_reset_and_warm_up() {
        let t = BlockTiming::default();
        for i in 0..WARMUP_BLOCKS + 3 {
            t.record(20_000, 1_000 + i64::from(i) * 1_000, 7);
        }
        let s = t.read();
        assert_eq!((s.startup.count(), s.steady.count()), (u64::from(WARMUP_BLOCKS), 3));
        assert_eq!(s.steady.counts[1], 3);
        t.record(90_000, 10_000_000, 5);
        let s = t.read();
        assert_eq!((s.steady.max_ns, s.steady.max_cpu_ns, s.steady.max_at), (90_000, 5, 9_999_000));
        t.reset();
        assert_eq!(t.read(), Snapshot::default(), "empty until the next block clears it");
        t.record(1, 20_000_000, 0);
        assert_eq!(t.read().steady.count(), 1);
        t.warm_up();
        t.record(1, 20_000_001, 0);
        assert_eq!(t.read().startup.count(), 1, "after warm_up, startup again");
    }
}
