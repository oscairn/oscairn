// SPDX-License-Identifier: AGPL-3.0-or-later
// `CpalBackend`'s live streams: cpal's own ALSA thread opened, started, played, closed and opened again on ALSA's
// `file` and `null` plugins, so nothing reaches a sound card, and every answer compared with the C++ backend's,
// recorded on the same devices.
#![cfg(all(target_os = "linux", feature = "host"))]

use oscairn_audio_device::core::Ring;
use oscairn_audio_host::cpal_backend::{CpalBackend, CpalStream};
use oscairn_audio_host::null_backend::{AudioSink, StreamRequest};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/cpal_live.txt"));

struct Counting;
thread_local! { static COUNTING: Cell<bool> = const { Cell::new(false) }; }
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
fn count() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        ALLOCATIONS.fetch_add(1, SeqCst);
    }
}
// SAFETY: forwards to the system allocator, counting.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count();
        // SAFETY: as the system allocator's.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: as the system allocator's.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        count();
        // SAFETY: as the system allocator's.
        unsafe { System.realloc(p, l, n) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn pattern(channel: usize, sample: u32) -> f32 {
    (sample % 1000) as f32 / 1024.0 + channel as f32
}

/// Plays `pattern`. From its second call to its 50th every allocation on the device's thread is counted, cpal's and the stream's too.
#[derive(Default)]
struct Sink {
    calls: AtomicU32,
    played: AtomicU32,
    bad_blocks: AtomicU32,
    inputs_heard: AtomicU32,
}

const COUNTED: u32 = 50;

impl AudioSink for Sink {
    fn process(&self, inputs: &[Vec<f32>], outputs: &mut [Vec<f32>], frames: u32) {
        let played = self.played.load(SeqCst);
        for (c, output) in outputs.iter_mut().enumerate() {
            for (sample, to) in (played..).zip(output.iter_mut()) {
                *to = pattern(c, sample);
            }
        }
        let n = frames as usize;
        let mut bad = inputs.iter().chain(outputs.iter()).any(|c| c.len() != n);
        if let [left, right] = inputs {
            for frame in left.iter().zip(right) {
                match frame {
                    (0.25, -0.5) => {
                        self.inputs_heard.fetch_add(1, SeqCst);
                    }
                    (0.0, 0.0) => {} // before the input's first block, or one it was late with
                    _ => bad = true,
                }
            }
        }
        self.bad_blocks.fetch_add(u32::from(bad), SeqCst);
        self.played.store(played + frames, SeqCst);
        let calls = self.calls.fetch_add(1, SeqCst) + 1;
        COUNTING.with(|c| c.set(calls < COUNTED));
    }
}

fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The test's devices: one that writes what it is played to a file, one that reads its input from one, and one that only plays.
fn devices(folder: &Path) {
    let input: Vec<u8> = [0.25f32, -0.5].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>().repeat(1 << 20);
    std::fs::write(folder.join("in.raw"), input).unwrap();
    let mut text = String::new();
    let file = folder.join("oscairn_out.raw");
    writeln!(text, "pcm.oscairn_out {{ type file slave.pcm null file \"{}\" format raw hint {{ show on description \"Test output\" }} }}", file.display()).unwrap();
    writeln!(text, "pcm.oscairn_play {{ type asym playback.pcm null hint {{ show on description \"Test playback only\" }} }}").unwrap();
    let input = folder.join("in.raw");
    writeln!(text, "pcm.oscairn_in {{ type file slave.pcm null file \"/dev/null\" infile \"{}\" format raw hint {{ show on description \"Test input\" }} }}", input.display()).unwrap();
    let conf = folder.join("asound.conf");
    std::fs::write(&conf, text).unwrap();
    std::env::set_var("ALSA_CONFIG_PATH", format!("/usr/share/alsa/alsa.conf:{}", conf.display()));
}

/// `answer` with a list's devices the test's own: the others are the machine's.
fn of_the_test(answer: &str) -> String {
    match answer.strip_prefix("list\t") {
        Some(names) => names.split('\t').filter(|name| name.contains("Test ")).fold("list".into(), |line, name| line + "\t" + name),
        None => answer.into(),
    }
}

fn request(output: &str, input: &str, channels: (u32, u32), exact: bool, rate: f64, frames: u32) -> StreamRequest {
    StreamRequest { output: output.into(), input: input.into(), output_channels: channels.0, input_channels: channels.1, exact_channels: exact, rate, frames }
}

fn play(stream: &CpalStream, sink: &Sink, calls: u32) {
    assert_eq!(stream.start(), "");
    until("the device's callbacks", || sink.calls.load(SeqCst) >= calls);
}

#[test]
fn live_streams_match_the_cpp_and_play_what_the_sink_wrote() {
    let folder = std::env::temp_dir().join(format!("oscairn-cpal-live-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    devices(&folder);
    let backend = CpalBackend;

    // Every answer but the audio, against the C++'s.
    let mut commands = String::new();
    let mut rust = Vec::new();
    for input in [false, true] {
        writeln!(commands, "list\t{}", u8::from(input)).unwrap();
        let names = backend.list(input);
        assert!(names.iter().any(|n| n.contains("Test ")), "the test's devices are not listed: {names:?}");
        rust.push(names.iter().fold("list".to_string(), |line, n| line + "\t" + n));
        for name in ["Test output", "Test playback only", "Test input", "null", "no such device"] {
            writeln!(commands, "describe\t{}\t{name}", u8::from(input)).unwrap();
            rust.push(backend.describe(name, input).map_or("none".into(), |caps| {
                let rates: String = caps.rates.iter().map(|r| format!(" r{r}")).collect();
                let sizes: String = caps.buffer_sizes.iter().map(|b| format!(" b{b}")).collect();
                format!("caps {}{rates}{sizes}", caps.channels)
            }));
        }
    }
    assert!(backend.describe("Test playback only", false).is_some() && backend.describe("Test playback only", true).is_none());
    let out = "Test output";
    let opens = [
        (request(out, "", (2, 0), false, 48000.0, 128), true),
        (request(out, "", (2, 0), true, 44100.0, 256), true),
        (request(out, "Test input", (2, 2), true, 48000.0, 128), true),
        (request(out, "", (0, 0), false, 48000.0, 128), false),
        (request(out, "", (2, 0), true, 0.0, 0), false),
        (request(out, "", (2, 0), false, 1.0, 128), false),
        (request(out, "", (2, 0), false, 1e300, 128), false),
        (request(out, "", (u32::MAX, 0), true, 48000.0, 128), false),
        (request(out, "Test input", (2, u32::MAX), true, 48000.0, 128), false),
        (request("no such device", "", (2, 0), false, 48000.0, 128), false),
        (request(out, "Test playback only", (2, 1), false, 48000.0, 128), false),
        (request(out, "no such device", (2, 1), false, 48000.0, 128), false),
    ];
    for (r, played) in &opens {
        // A rate no uint32_t holds is undefined in the C++; it saturates in Rust, which this gives the C++ as.
        let rate = r.rate.min(f64::from(u32::MAX));
        writeln!(commands, "open\t{}\t{}\t{}\t{}\t{}\t{rate}\t{}\t{}", r.output, r.input, r.output_channels, r.input_channels, u8::from(r.exact_channels), r.frames, u8::from(*played)).unwrap();
        let sink = Arc::new(Sink::default());
        rust.push(match backend.open(r, sink.clone()) {
            Err(e) => format!("error {}", &e[..e.len().min(255)]), // the C table's buffer cuts it there
            Ok(stream) => {
                let (i, s) = (stream.info(), stream.stats());
                let mut line = format!("open\t{}\t{}\t{}\t{}\t{}\t{}\t{} {} {}", i.output, i.input, i.output_channels, i.input_channels, i.rate, i.frames, s.callbacks, s.xruns, u8::from(s.lost));
                if *played {
                    play(&stream, &sink, 3);
                    write!(line, "\tstart ''\tplayed 1 '{}'", stream.last_error()).unwrap();
                }
                line
            }
        });
    }
    let cpp = CPP.text(&commands);
    let cpp: Vec<_> = cpp.lines().collect();
    for ((command, cpp), rust) in commands.lines().zip(&cpp).zip(&rust) {
        assert_eq!(*cpp, of_the_test(rust), "{command}");
    }
    assert_eq!(cpp.len(), rust.len());
    assert!(rust.iter().filter(|l| l.contains("played 1")).count() == 3, "the streams that play did not open: {rust:#?}");

    // Opened, played, closed and opened again on the same device: the file holds each stream's samples, bit for bit.
    for _ in 0..3 {
        let file = folder.join("oscairn_out.raw");
        let _ = std::fs::remove_file(&file);
        let sink = Arc::new(Sink::default());
        let stream = backend.open(&request(out, "", (2, 0), true, 48000.0, 128), sink.clone()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(sink.calls.load(SeqCst), 0, "a stream is opened stopped");
        ALLOCATIONS.store(0, SeqCst);
        play(&stream, &sink, COUNTED + 1);
        assert_eq!(ALLOCATIONS.load(SeqCst), 0, "the device's thread allocated");
        let stats = stream.stats();
        assert!(stats.callbacks >= u64::from(COUNTED) && !stats.lost && stats.errors == 0, "{stats:?}");
        drop(stream);
        let calls = sink.calls.load(SeqCst);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(sink.calls.load(SeqCst), calls, "a closed stream called back");
        assert_eq!(Arc::strong_count(&sink), 1, "a closed stream lets its sink go");
        assert_eq!(sink.bad_blocks.load(SeqCst), 0);
        let raw = std::fs::read(&file).unwrap();
        let heard: Vec<f32> = raw.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        assert!(heard.len() >= 2 * 128 * 40, "only {} samples reached the device", heard.len());
        // cpal may write silence ahead of the first callback.
        let start = heard.iter().position(|&x| x != 0.0).unwrap() / 2 * 2;
        assert_eq!(heard[start], 0.0);
        for (at, x) in heard[start..].iter().enumerate() {
            assert_eq!(x.to_bits(), pattern(at % 2, (at / 2) as u32).to_bits(), "sample {at}");
        }
    }

    // Both directions: the input file's samples reach the sink, on their own channels.
    let sink = Arc::new(Sink::default());
    let stream = backend.open(&request(out, "Test input", (2, 2), true, 48000.0, 128), sink.clone()).unwrap();
    assert_eq!(stream.start(), "");
    until("the input's samples", || sink.inputs_heard.load(SeqCst) > 0);
    drop(stream);
    assert_eq!(sink.bad_blocks.load(SeqCst), 0);

    // An input by itself (USB audio from a computer, #438): its samples in the ring, in order; closed, no more come.
    let ring = Arc::new(Ring::new(1 << 16));
    let input = oscairn_audio_device::open_input("Test input", 48000, 128, ring.clone()).unwrap();
    assert!(input.rate == 48000 && !input.lost());
    until("the input's own samples", || ring.available() >= 512);
    drop(input);
    let mut heard = vec![0.0; ring.available()];
    assert!(ring.read(&mut heard) && heard.chunks_exact(2).all(|frame| frame == [0.25, -0.5]), "{:?}", &heard[..8]);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!((ring.available(), Arc::strong_count(&ring)), (0, 1), "a closed input lets its ring go");
    for name in ["Test playback only", "no such device"] {
        assert!(oscairn_audio_device::open_input(name, 48000, 128, ring.clone()).is_err(), "{name}");
    }
    std::fs::remove_dir_all(&folder).unwrap();
}
