// cpal spike (#282): list devices; play a -30 dBFS 440 Hz sine into channels 0,1 of a 6-channel device for 10 s
// at 48 kHz with a 128-frame buffer (i16: the FANTOM's device offers no f32); record per callback the interval, the time inside, frames per callback,
// xrun errors, allocations made inside the callback, and the callback thread's scheduling policy.
//   audio [DEVICE=hw:1,0] [CHANNELS=6] [RATE=48000] [FRAMES=128] [SECONDS=10]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, StreamConfig};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

// Counts every Rust heap allocation made while a thread has IN_CB set (only the audio callback sets it).
struct Counting;
thread_local! { static IN_CB: Cell<bool> = const { Cell::new(false) }; }
static CB_ALLOCS: AtomicU64 = AtomicU64::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { if IN_CB.with(|c| c.get()) { CB_ALLOCS.fetch_add(1, Relaxed); } System.alloc(l) }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { System.dealloc(p, l) }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 { if IN_CB.with(|c| c.get()) { CB_ALLOCS.fetch_add(1, Relaxed); } System.realloc(p, l, n) }
}
#[global_allocator]
static A: Counting = Counting;

const N: usize = 20000;
static GAP_US: [AtomicU64; N] = [const { AtomicU64::new(0) }; N]; // interval since the previous callback start
static IN_US: [AtomicU64; N] = [const { AtomicU64::new(0) }; N]; // time inside the callback
static FRAMES: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static COUNT: AtomicUsize = AtomicUsize::new(0);
static XRUNS: AtomicU64 = AtomicU64::new(0);
static ERRORS: AtomicU64 = AtomicU64::new(0);
static POLICY: AtomicU64 = AtomicU64::new(u64::MAX); // sched_getscheduler of the callback thread, 1st callback
static PRIO: AtomicU64 = AtomicU64::new(0);

fn pct(v: &[u64], p: f64) -> u64 { let mut v = v.to_vec(); v.sort_unstable(); v[((v.len() - 1) as f64 * p).round() as usize] }

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let name = a.first().map(String::as_str).unwrap_or("hw:1,0");
    let ch: u16 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(6);
    let rate: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(48000);
    let frames: u32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(128);
    let fifo = a.get(5).map(String::as_str) == Some("fifo"); // promote the callback thread ourselves: cpal has no hook
    let secs: u64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(10);
    let host = cpal::default_host();
    println!("cpal host {:?}; realtime feature: {}", host.id(), cfg!(feature = "realtime"));
    let devs: Vec<_> = host.output_devices().map(|d| d.collect()).unwrap_or_default();
    for d in &devs {
        let desc = d.description().map(|x| format!("{:?}", x.name())).unwrap_or_default();
        println!("  output device id={:?} desc={}", d.id().map(|i| i.to_string()), desc);
    }
    let by_id = format!("alsa:{name}").parse().ok().and_then(|id| host.device_by_id(&id));
    println!("device_by_id(alsa:{name}) -> {}", by_id.as_ref().map(|d| d.id().map(|i| i.to_string()).unwrap_or_default()).unwrap_or("none".into()));
    let dev = by_id.or_else(|| devs.into_iter().find(|d| d.id().map(|i| i.to_string().ends_with(name)).unwrap_or(false))).expect("device not found");
    let cfg = StreamConfig { channels: ch, sample_rate: rate, buffer_size: BufferSize::Fixed(frames) };
    let step = 2.0 * std::f32::consts::PI * 440.0 / rate as f32;
    let amp = 10f32.powf(-30.0 / 20.0);
    let mut phase = 0f32;
    let mut last: Option<Instant> = None;
    let stream = dev.build_output_stream::<i16, _, _>(cfg, move |data, _| {
        let t0 = Instant::now();
        IN_CB.with(|c| c.set(true));
        let i = COUNT.load(Relaxed);
        if i == 0 && fifo { unsafe { let p = libc::sched_param { sched_priority: 99 }; libc::sched_setscheduler(0, libc::SCHED_FIFO, &p); } }
        if i == 0 {
            unsafe { let mut p: libc::sched_param = std::mem::zeroed(); libc::sched_getparam(0, &mut p); PRIO.store(p.sched_priority as u64, Relaxed); POLICY.store(libc::sched_getscheduler(0) as u64, Relaxed); }
        }
        let n = data.len() / ch as usize;
        for f in 0..n {
            let s = (phase.sin() * amp * 32767.0) as i16; phase += step; if phase > 6.2831855 { phase -= 6.2831855; }
            let fr = &mut data[f * ch as usize..(f + 1) * ch as usize];
            for x in fr.iter_mut() { *x = 0; }
            fr[0] = s; fr[1] = s; // the profile's "main": [0, 1]
        }
        if i < N {
            GAP_US[i].store(last.map(|l| (t0 - l).as_micros() as u64).unwrap_or(0), Relaxed);
            FRAMES[i].store(n as u64, Relaxed);
            IN_US[i].store(t0.elapsed().as_micros() as u64, Relaxed);
            COUNT.store(i + 1, Relaxed);
        }
        last = Some(t0);
        IN_CB.with(|c| c.set(false));
    }, |e| { ERRORS.fetch_add(1, Relaxed); if e.kind() == cpal::ErrorKind::Xrun { XRUNS.fetch_add(1, Relaxed); } eprintln!("stream error: {e}"); }, None).expect("build_output_stream");
    println!("stream.buffer_size() = {:?}", stream.buffer_size());
    stream.play().expect("play");
    std::thread::sleep(Duration::from_secs(secs));
    drop(stream);
    let n = COUNT.load(Relaxed);
    let gap: Vec<u64> = (1..n).map(|i| GAP_US[i].load(Relaxed)).collect();
    let inside: Vec<u64> = (0..n).map(|i| IN_US[i].load(Relaxed)).collect();
    let fr: Vec<u64> = (0..n).map(|i| FRAMES[i].load(Relaxed)).collect();
    println!("callbacks {n}; frames per callback min {} max {} p50 {}", fr.iter().min().unwrap(), fr.iter().max().unwrap(), pct(&fr, 0.5));
    let nominal = frames as f64 * 1e6 / rate as f64;
    println!("interval us: p50 {} p99 {} max {} (nominal {:.0})", pct(&gap, 0.5), pct(&gap, 0.99), gap.iter().max().unwrap(), nominal);
    println!("inside us: p50 {} p99 {} max {}", pct(&inside, 0.5), pct(&inside, 0.99), inside.iter().max().unwrap());
    println!("xruns reported {} (all stream errors {})", XRUNS.load(Relaxed), ERRORS.load(Relaxed));
    let pol = POLICY.load(Relaxed);
    println!("callback thread: policy {} ({}), priority {}", pol as i64, match pol as i64 { 0 => "SCHED_OTHER", 1 => "SCHED_FIFO", 2 => "SCHED_RR", _ => "?" }, PRIO.load(Relaxed));
    println!("allocations inside the callback: {}", CB_ALLOCS.load(Relaxed));
    println!("intervals over 1.5x nominal: {}", gap.iter().filter(|&&g| g as f64 > 1.5 * nominal).count());
}
