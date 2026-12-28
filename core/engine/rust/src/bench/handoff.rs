// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-handoff-bench, RFC 0010 step 1: the cost of handing an audio block to plugin worker processes and back. The
//! parent plays the engine: at the real block rate it writes each worker's input into shared memory, wakes it, and waits for
//! its output, either one worker after another (a chain in the graph) or all at once (independent branches). Workers are
//! forked processes that run fixed busy work or a real CLAP plugin. Each worker times its own processing, so the report
//! separates the hand-off overhead from the plugin's own cost.
//!   oscairn-handoff-bench [--blocks N] [--frames F] [--rate HZ] [--work-us US] [--spin-us US]
//!                         [--realtime] [--plugin PATH --id ID] [--workers 1,8,32] [--check]

use super::measure::sorted;
use crate::plugin::Plugin;
use crate::worker::sys;
use crate::worker_host::os;
use oscairn_clap_host::event::Event;
use std::cell::UnsafeCell;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::time::{Duration, Instant};

const MAX_FRAMES: usize = 1024;
/// A request that ends the worker, and a result from one that could not load.
const STOP: u32 = !0;
/// A worker silent this long has hung or died.
const GIVE_UP: Duration = Duration::from_secs(60);

extern "C" {
    fn fork() -> c_int;
    fn _exit(status: c_int) -> !;
    fn mmap(at: *mut c_void, bytes: usize, protection: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
}
const MAP_ANONYMOUS: c_int = if cfg!(target_vendor = "apple") { 0x1000 } else { 0x20 };

#[repr(align(64))]
struct Line<T>(T);
/// One worker's shared block: sequence numbers for request and completion, then audio. All zeros is a new one.
#[repr(C)]
struct Slot {
    request: Line<AtomicU32>,
    done: Line<AtomicU32>,
    compute_us: Line<AtomicU64>, // f64 bits: the worker's own processing time for the last block
    failed: AtomicBool,
    // The engine's between a done and the next request, the worker's from there to its done.
    input: UnsafeCell<[[f32; MAX_FRAMES]; 2]>,
    output: UnsafeCell<[[f32; MAX_FRAMES]; 2]>,
}

/// The slots, shared with the processes forked while it lives.
struct Slots(*mut Slot, usize);
impl Slots {
    fn new(count: usize) -> Result<Slots, String> {
        // SAFETY: a new shared mapping, read and write, zeroed.
        let memory = unsafe { mmap(std::ptr::null_mut(), count * size_of::<Slot>(), 3, 1 | MAP_ANONYMOUS, -1, 0) };
        if memory as isize == -1 { Err("cannot map shared memory".into()) } else { Ok(Slots(memory.cast(), count)) }
    }
    fn all(&self) -> &[Slot] {
        // SAFETY: the mapping's slots, zeros at first; what is not atomic is in UnsafeCells.
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}
impl Drop for Slots {
    fn drop(&mut self) {
        sys::unmap(self.0.cast(), self.1 * size_of::<Slot>());
    }
}

/// Spins up to `spin`, then sleeps, while `word` holds `value`; false when it still does after GIVE_UP.
fn wait(word: &AtomicU32, value: u32, spin: Duration) -> bool {
    let from = Instant::now();
    while word.load(Acquire) == value && from.elapsed() < spin {}
    sys::wait_shared(word, value, GIVE_UP, 0)
}
fn publish(word: &AtomicU32, value: u32) {
    word.store(value, Release);
    sys::wake(word, 0);
}

struct Options {
    blocks: u32,
    frames: u32,
    rate: f64,
    work: Duration,
    spin: Duration,
    realtime: bool,
    plugin: String,
    id: String,
    workers: Vec<usize>,
}
impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
        let mut o = Options {
            blocks: 5000,
            frames: 128,
            rate: 48000.0,
            work: Duration::from_micros(50),
            spin: Duration::ZERO,
            realtime: false,
            plugin: String::new(),
            id: String::new(),
            workers: vec![1, 8, 32],
        };
        let mut check = false;
        fn number<T: std::str::FromStr>(option: &str, value: &str) -> Result<T, String> {
            value.parse().map_err(|_| format!("invalid value for {option}: {value}"))
        }
        let us = |option: &str, value: &str| Duration::try_from_secs_f64(number::<f64>(option, value)? / 1e6).map_err(|e| format!("{option}: {e}"));
        while let Some(a) = args.next() {
            let mut value = || args.next().ok_or_else(|| format!("missing value for {a}"));
            match a.as_str() {
                "--blocks" => o.blocks = number(&a, &value()?)?,
                "--frames" => o.frames = number(&a, &value()?)?,
                "--rate" => o.rate = number(&a, &value()?)?,
                "--work-us" => o.work = us(&a, &value()?)?,
                "--spin-us" => o.spin = us(&a, &value()?)?,
                "--realtime" => o.realtime = true,
                "--plugin" => o.plugin = value()?,
                "--id" => o.id = value()?,
                "--check" => check = true,
                "--workers" => o.workers = value()?.split(',').map(|n| number(&a, n)).collect::<Result<_, _>>()?,
                _ => return Err(format!("unknown option {a}")),
            }
        }
        // The block count leaves room for the warm-up's 50 and STOP.
        if !(1..=MAX_FRAMES as u32).contains(&o.frames) || !(1..=1 << 31).contains(&o.blocks) || !(8000.0..=1e6).contains(&o.rate) || o.workers.contains(&0) {
            return Err("invalid options".into());
        }
        if check {
            (o.blocks, o.workers) = (200, vec![1, 3]);
        }
        Ok(o)
    }
    fn period_us(&self) -> f64 {
        f64::from(self.frames) / self.rate * 1e6
    }
}

/// Worker process: wait for a request, process the block, publish the result.
fn worker(slot: &Slot, o: &Options) -> c_int {
    if o.realtime {
        sys::make_realtime(o.period_us(), -1);
    }
    let mut host = None;
    if !o.plugin.is_empty() {
        match Plugin::load(&o.plugin, &o.id, o.rate, o.frames, false, 0, None) {
            Ok(h) => host = Some(h),
            Err(_) => {
                slot.failed.store(true, Relaxed);
                publish(&slot.done.0, STOP);
                return 1;
            }
        }
    }
    let (input, output) = (slot.input.get().cast::<f32>(), slot.output.get().cast::<f32>());
    let mut note = Some(Event::note(true, 60, 0.8, 0, 0, 0, -1));
    let mut seen = 0;
    loop {
        if !wait(&slot.request.0, seen, o.spin) {
            return 1; // the engine side is gone
        }
        seen = slot.request.0.load(Acquire);
        if seen == STOP {
            return 0;
        }
        let start = Instant::now();
        if let Some(host) = &host {
            // SAFETY: the slot's second channel, inside its buffer.
            let outputs = [output, unsafe { output.add(MAX_FRAMES) }];
            let events = note.take();
            let events = events.as_slice();
            // SAFETY: this process's one thread; the block's buffers are the worker's until its done.
            let ok = unsafe { host.process(std::ptr::null(), 0, outputs.as_ptr(), 2, o.frames, events.as_ptr(), events.len() as u32, std::ptr::null()) };
            if !ok {
                slot.failed.store(true, Relaxed);
            }
            host.service();
        } else {
            // Fixed work standing in for a plugin's DSP, touching the block like a plugin would.
            loop {
                for c in 0..2 {
                    for i in c * MAX_FRAMES..c * MAX_FRAMES + o.frames as usize {
                        // SAFETY: inside the slot's buffers, the worker's until its done; volatile so that every pass is done.
                        unsafe { output.add(i).write_volatile(input.add(i).read_volatile() * 0.5) };
                    }
                }
                if start.elapsed() >= o.work {
                    break;
                }
            }
        }
        slot.compute_us.0.store((start.elapsed().as_secs_f64() * 1e6).to_bits(), Relaxed);
        publish(&slot.done.0, seen);
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted.get((p / 100.0 * sorted.len().saturating_sub(1) as f64 + 0.5) as usize).copied().unwrap_or(0.0)
}

/// Runs one configuration: `count` workers, chained or parallel. False when a worker could not load or process.
fn run(o: &Options, count: usize, parallel: bool) -> Result<bool, String> {
    let slots = Slots::new(count)?;
    let slots = slots.all();
    let mut children = Vec::new();
    for slot in slots {
        // SAFETY: this process has one thread, so the child's copy of it is whole; the child leaves by _exit alone.
        match unsafe { fork() } {
            // SAFETY: the child ends here.
            0 => unsafe { _exit(worker(slot, o)) },
            pid => children.push(pid),
        }
    }
    let forked = children.iter().all(|&pid| pid > 0);
    let period_us = o.period_us();
    let period = Duration::from_secs_f64(period_us / 1e6);
    let realtime = o.realtime && sys::make_realtime(period_us, -1);
    let (mut total, mut overhead) = (Vec::with_capacity(o.blocks as usize), Vec::with_capacity(o.blocks as usize));
    let (mut misses, mut ok) = (0, forked);
    let hand = |s: &Slot, b: u32| {
        // SAFETY: the engine's until the request below.
        for channel in unsafe { &mut *s.input.get() } {
            channel.iter_mut().take(o.frames as usize).enumerate().for_each(|(i, v)| *v = i as f32);
        }
        publish(&s.request.0, b);
    };
    let collect = |s: &Slot, b: u32| wait(&s.done.0, b - 1, o.spin) && s.done.0.load(Acquire) == b && !s.failed.load(Relaxed);
    let compute = |s: &Slot| f64::from_bits(s.compute_us.0.load(Relaxed));
    let mut next = Instant::now() + Duration::from_millis(50); // let workers start
    for b in 1..=o.blocks + 50 {
        if !ok {
            break;
        }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        next += period;
        let start = Instant::now();
        let mut computed = 0.0f64;
        if parallel {
            slots.iter().for_each(|s| hand(s, b));
            for s in slots {
                ok &= collect(s, b);
                computed = computed.max(compute(s));
            }
        } else {
            for s in slots {
                hand(s, b);
                ok &= collect(s, b);
                computed += compute(s);
            }
        }
        let us = start.elapsed().as_secs_f64() * 1e6;
        if b > 50 {
            // the warm-up blocks skipped
            total.push(us);
            overhead.push(us - computed);
            misses += u32::from(us > period_us);
        }
    }
    slots.iter().for_each(|s| publish(&s.request.0, STOP));
    for pid in children.into_iter().filter(|&pid| pid > 0) {
        os::reap(pid, true);
    }
    if !forked {
        return Err("fork failed".into());
    }
    let shape = if parallel { "parallel" } else { "chain" };
    if !ok {
        println!("{shape:<8} {count:3} workers: FAILED (a worker could not load or process)");
        return Ok(false);
    }
    let (total, overhead) = (sorted(total), sorted(overhead));
    println!(
        "{shape:<8} {count:3} workers  overhead/block us: median {:7.1}  p99 {:7.1}  p99.9 {:7.1}  max {:8.1}   total p99.9 {:8.1}  of {period_us:.0}  misses {misses}/{}{}",
        percentile(&overhead, 50.0),
        percentile(&overhead, 99.0),
        percentile(&overhead, 99.9),
        percentile(&overhead, 100.0),
        percentile(&total, 99.9),
        o.blocks,
        if realtime { "  (real-time)" } else { "" }
    );
    Ok(true)
}

/// False when a configuration failed.
pub fn run_main() -> Result<bool, String> {
    let o = Options::parse(std::env::args().skip(1))?;
    let what = if o.plugin.is_empty() { format!("busy work {} us per worker", o.work.as_micros()) } else { format!("plugin {}", o.id) };
    println!("block {} frames at {:.0} Hz ({:.0} us), {what}, spin {:.0} us", o.frames, o.rate, o.period_us(), o.spin.as_secs_f64() * 1e6);
    let mut ok = true;
    for &count in &o.workers {
        for parallel in [false, true] {
            ok &= run(&o, count, parallel)?;
        }
    }
    Ok(ok)
}
