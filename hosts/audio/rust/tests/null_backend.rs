// SPDX-License-Identifier: AGPL-3.0-or-later
//
// NullBackend against the C++ one: the same in-memory scenario, its C++ answers recorded
// (tests/recorded/null_backend.txt); capabilities, errors, stream info, statistics, MIDI and every rendered float
// are compared.
use oscairn_audio_host::channel_map::MAX_AUDIO_CHANNELS;
use oscairn_audio_host::null_backend::{
    AudioCaps, AudioSink, Device, MidiPortInfo, MidiReceive, NullBackend, NullStream, PlayingStream, StreamInfo, StreamRequest, StreamStats,
};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/null_backend.txt"));

fn run_oracle() -> String {
    CPP.text("")
}

fn hex_encode(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "-".to_string();
    }
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

fn hex_bytes(bytes: &[u8]) -> String {
    hex_encode(bytes)
}

fn print_info(out: &mut String, info: &StreamInfo) {
    writeln!(
        out,
        "info {} {} {} {} {} {}",
        hex_encode(info.output.as_bytes()),
        hex_encode(info.input.as_bytes()),
        info.output_channels,
        info.input_channels,
        info.rate.to_bits(),
        info.frames
    )
    .unwrap();
}

fn print_caps(out: &mut String, caps: Option<AudioCaps>) {
    let Some(caps) = caps else {
        out.push_str("caps none\n");
        return;
    };
    write!(out, "caps {} {}", caps.channels, caps.rates.len()).unwrap();
    for rate in caps.rates {
        write!(out, " {}", rate.to_bits()).unwrap();
    }
    write!(out, " {}", caps.buffer_sizes.len()).unwrap();
    for size in caps.buffer_sizes {
        write!(out, " {size}").unwrap();
    }
    out.push('\n');
}

fn print_list(out: &mut String, backend: &NullBackend, input: bool) {
    let names = backend.list(input);
    write!(out, "list {} {}", u8::from(input), names.len()).unwrap();
    for name in names {
        write!(out, " {}", hex_encode(name.as_bytes())).unwrap();
    }
    out.push('\n');
}

fn print_stats(out: &mut String, stats: StreamStats) {
    writeln!(out, "stats {} {} {} {} {}", stats.callbacks, stats.xruns, stats.errors, stats.latency_ms.to_bits(), u8::from(stats.lost)).unwrap();
}

fn print_render(out: &mut String, stream: &mut NullStream) {
    let info = stream.info();
    stream.render();
    for channel in 0..info.output_channels {
        write!(out, "out {channel}").unwrap();
        let output = stream.output(channel).expect("the opened output channel");
        for value in output.iter().take(info.frames as usize) {
            write!(out, " {}", value.to_bits()).unwrap();
        }
        out.push('\n');
    }
    print_stats(out, stream.stats());
}

fn print_playing_render(out: &mut String, stream: &mut PlayingStream) {
    let info = stream.info();
    stream.render();
    for channel in 0..info.output_channels {
        write!(out, "out {channel}").unwrap();
        let output = stream.output(channel).expect("the opened output channel");
        for value in output.iter().take(info.frames as usize) {
            write!(out, " {}", value.to_bits()).unwrap();
        }
        out.push('\n');
    }
    print_stats(out, stream.stats());
}

fn open(backend: &NullBackend, request: &StreamRequest, sink: Arc<dyn AudioSink>, out: &mut String) -> Option<NullStream> {
    match backend.open(request, sink) {
        Ok(stream) => {
            out.push_str("open ok\n");
            print_info(out, &stream.info());
            Some(stream)
        }
        Err(error) => {
            writeln!(out, "open err {}", hex_encode(error.as_bytes())).unwrap();
            None
        }
    }
}

struct Sink;

impl AudioSink for Sink {
    fn process(&self, inputs: &[Vec<f32>], outputs: &mut [Vec<f32>], frames: u32) {
        for (channel, output) in outputs.iter_mut().enumerate() {
            for frame in 0..frames as usize {
                let input = inputs.first().map_or(0.0, |input| input[frame]);
                output[frame] = (channel as u32 * 100 + frame as u32) as f32 + input;
            }
        }
    }
}

#[test]
fn null_backend_matches_the_cpp() {
    let mut out = String::new();
    let sink: Arc<dyn AudioSink> = Arc::new(Sink);
    let device =
        |name: &str, rates: &[f64], sizes: &[u32], channels: u32| Device { name: name.to_string(), rates: rates.to_vec(), sizes: sizes.to_vec(), channels };
    let backend = NullBackend::new(
        vec![device("Out", &[44100.0, 48000.0, 96000.0], &[64, 128, 256, 512], 2)],
        vec![device("In", &[48000.0, 96000.0], &[128, 256], 4)],
        false,
    );
    print_list(&mut out, &backend, false);
    print_list(&mut out, &backend, true);
    for (name, input) in [("Out", false), ("", false), ("out", false), ("missing", false), ("In", true)] {
        write!(out, "describe {} {} ", u8::from(input), hex_encode(name.as_bytes())).unwrap();
        print_caps(&mut out, backend.describe(name, input));
    }

    let mut request = StreamRequest::default();
    let mut stream = open(&backend, &request, sink.clone(), &mut out);
    if let Some(null) = stream.as_mut() {
        let started = null.start();
        let playing = backend.playing();
        writeln!(out, "start {} {}", hex_encode(started.as_bytes()), u8::from(playing.is_some())).unwrap();
        let mut playing = playing.expect("started stream is announced");
        print_playing_render(&mut out, &mut playing);
        print_playing_render(&mut out, &mut playing);
    }
    drop(stream);
    writeln!(out, "playing {}", u8::from(backend.playing().is_some())).unwrap();

    request = StreamRequest {
        output: "Out".to_string(),
        input: "In".to_string(),
        output_channels: 1,
        input_channels: 3,
        rate: 96000.0,
        frames: 256,
        ..StreamRequest::default()
    };
    let mut second = open(&backend, &request, sink.clone(), &mut out);
    if let Some(second) = second.as_mut() {
        print_render(&mut out, second);
    }

    request = StreamRequest { output_channels: 3, exact_channels: true, ..StreamRequest::default() };
    drop(open(&backend, &request, sink.clone(), &mut out));
    request = StreamRequest { output: "missing".to_string(), ..StreamRequest::default() };
    drop(open(&backend, &request, sink.clone(), &mut out));
    request = StreamRequest { input_channels: 1, input: "missing".to_string(), ..StreamRequest::default() };
    drop(open(&backend, &request, sink.clone(), &mut out));
    backend.set_refuse(|name| if name == "Out" { format!("refused {name}") } else { String::new() });
    request = StreamRequest::default();
    drop(open(&backend, &request, sink.clone(), &mut out));
    backend.clear_refuse();

    writeln!(out, "generation {}", backend.generation()).unwrap();
    backend.change(vec![device("New", &[96000.0], &[256], 1)]);
    writeln!(out, "generation {}", backend.generation()).unwrap();
    print_list(&mut out, &backend, false);
    write!(out, "describe 0 {} ", hex_encode(b"Out")).unwrap();
    print_caps(&mut out, backend.describe("Out", false));
    write!(out, "describe 0 {} ", hex_encode(b"New")).unwrap();
    print_caps(&mut out, backend.describe("New", false));

    backend.set_midi(
        vec![MidiPortInfo { identifier: "in-id".to_string(), name: "In MIDI".to_string() }],
        vec![MidiPortInfo { identifier: "out-id".to_string(), name: "Out MIDI".to_string() }],
    );
    writeln!(out, "midi-generation {}", backend.midi_generation()).unwrap();
    writeln!(out, "midi-ports {} {}", backend.midi_ports(true).len(), backend.midi_ports(false).len()).unwrap();
    let received = Arc::new(Mutex::new(Vec::<u8>::new()));
    let callback_received = received.clone();
    let receive: MidiReceive = Arc::new(move |bytes| callback_received.lock().unwrap().extend_from_slice(bytes));
    let input = backend.open_midi_input("in-id", receive);
    let output = backend.open_midi_output("out-id");
    backend.feed("in-id", &[0x90, 0x3c, 0x40]);
    backend.feed("unknown", &[0xff]);
    output.send(&[0xf8, 0x00]);
    writeln!(out, "received {}", hex_bytes(&received.lock().unwrap())).unwrap();
    let sent = backend.sent();
    write!(out, "sent {}", sent.len()).unwrap();
    for message in sent {
        write!(out, " {} {}", hex_encode(message.identifier.as_bytes()), hex_bytes(&message.bytes)).unwrap();
    }
    out.push('\n');
    drop(input);
    backend.feed("in-id", &[0x80]);
    writeln!(out, "received-after-close {}", hex_bytes(&received.lock().unwrap())).unwrap();

    let empty_name = NullBackend::new(vec![device("", &[48000.0], &[128], 1)], Vec::new(), false);
    request = StreamRequest::default();
    let mut empty = open(&empty_name, &request, sink.clone(), &mut out);
    if let Some(empty) = empty.as_mut() {
        print_render(&mut out, empty);
    }

    let degenerate = NullBackend::new(vec![device("ZeroRate", &[0.0], &[128], 1), device("NoChannels", &[48000.0], &[128], 0)], Vec::new(), false);
    request = StreamRequest { output: "ZeroRate".to_string(), ..StreamRequest::default() };
    let mut zero_rate = open(&degenerate, &request, sink.clone(), &mut out);
    if let Some(zero_rate) = zero_rate.as_mut() {
        print_render(&mut out, zero_rate);
    }
    request.output = "NoChannels".to_string();
    drop(open(&degenerate, &request, sink, &mut out));
    let paced = NullBackend::new(vec![device("Paced", &[48000.0], &[2], 1)], Vec::new(), true);
    request = StreamRequest { output: "Paced".to_string(), ..StreamRequest::default() };
    let mut paced_stream = paced.open(&request, Arc::new(Sink)).expect("paced differential stream opens");
    assert_eq!(paced_stream.start(), "");
    let mut playing = paced.playing().expect("started stream is announced");
    playing.freeze();
    playing.render();
    write!(out, "paced-freeze").unwrap();
    let info = playing.info();
    for frame in 0..info.frames {
        let output = playing.output(0).expect("frozen output channel");
        write!(out, " {}", output.get(frame as usize).expect("requested frame").to_bits()).unwrap();
    }
    out.push('\n');
    assert_eq!(out, run_oracle(), "null backend differential");
}

#[test]
fn degenerate_streams_and_allocation_overflow_do_not_panic() {
    let sink: Arc<dyn AudioSink> = Arc::new(Sink);
    let backend = NullBackend::new(
        vec![
            Device { name: "Empty".to_string(), rates: Vec::new(), sizes: Vec::new(), channels: 0 },
            Device { name: "ZeroFrames".to_string(), rates: vec![0.0], sizes: vec![0], channels: 1 },
            Device { name: "ZeroChannels".to_string(), rates: vec![48000.0], sizes: vec![128], channels: 0 },
        ],
        Vec::new(),
        false,
    );
    for (name, rate, frames, outputs) in [("Empty", 0.0f64, 0, 0), ("ZeroFrames", 0.0f64, 0, 1), ("ZeroChannels", 48000.0f64, 128, 0)] {
        let request = StreamRequest { output: name.to_string(), ..StreamRequest::default() };
        let mut stream = backend.open(&request, sink.clone()).expect("degenerate device opens safely");
        let info = stream.info();
        assert_eq!(info.rate.to_bits(), rate.to_bits());
        assert_eq!(info.frames, frames);
        assert_eq!(info.output_channels, outputs);
        assert!(stream.render().is_empty());
        assert_eq!(stream.stats().callbacks, 1);
        assert_eq!(stream.last_error(), "");
        assert!(stream.output(u32::MAX).is_none());
        assert_eq!(stream.start(), "");
        assert!(backend.playing().is_some());
        stream.freeze();
    }

    let huge = NullBackend::new(vec![Device { name: "Huge".to_string(), rates: vec![48000.0], sizes: vec![u32::MAX], channels: u32::MAX }], Vec::new(), false);
    let request = StreamRequest { output: "Huge".to_string(), ..StreamRequest::default() };
    assert!(huge.open(&request, sink.clone()).is_err());
    let empty = NullBackend::default();
    assert!(empty.open(&StreamRequest::default(), sink).is_err());
}

#[test]
fn channel_count_bound_precedes_zero_frame_reservations() {
    let sink: Arc<dyn AudioSink> = Arc::new(Sink);
    // The first case is small enough to mutation-test without allocating huge metadata;
    // u32::MAX proves the zero-frame case is rejected before either reservation or loop.
    for channels in [MAX_AUDIO_CHANNELS + 1, u32::MAX] {
        let backend = NullBackend::new(
            vec![Device { name: "Hostile".to_string(), rates: vec![48000.0], sizes: vec![0], channels }],
            Vec::new(),
            false,
        );
        let request = StreamRequest { output: "Hostile".to_string(), ..StreamRequest::default() };
        assert!(backend.open(&request, sink.clone()).is_err(), "accepted {channels} output channels");
    }

    let backend = NullBackend::new(
        vec![Device { name: "No output".to_string(), rates: vec![48000.0], sizes: vec![0], channels: 0 }],
        vec![Device { name: "Hostile input".to_string(), rates: vec![48000.0], sizes: vec![0], channels: u32::MAX }],
        false,
    );
    let request = StreamRequest { input_channels: u32::MAX, ..StreamRequest::default() };
    assert!(backend.open(&request, sink).is_err(), "accepted u32::MAX input channels");
}

#[test]
fn paced_stream_runs_and_freezes_without_sharing_buffers() {
    let backend = NullBackend::new(vec![Device { name: "Paced".to_string(), rates: vec![48000.0], sizes: vec![1], channels: 1 }], Vec::new(), true);
    let sink: Arc<dyn AudioSink> = Arc::new(Sink);
    let request = StreamRequest { output: "Paced".to_string(), ..StreamRequest::default() };
    let mut stream = backend.open(&request, sink).expect("paced stream opens");
    assert_eq!(stream.start(), "");
    let mut playing = backend.playing().expect("started stream is announced");
    for _ in 0..100 {
        if playing.stats().callbacks != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    playing.freeze();
    assert!(playing.stats().callbacks > 0);
    let callbacks = playing.stats().callbacks;
    assert!(!playing.render().is_empty());
    assert_eq!(playing.output(0).expect("retained output channel"), &[0.0]);
    assert_eq!(playing.stats().callbacks, callbacks + 1);
    drop(playing);
    // Dropping the handle returns the same buffers to the original stream as well.
    assert_eq!(stream.render(), &[0.0]);
    drop(stream);
    assert!(backend.playing().is_none());

    let zero_rate = NullBackend::new(vec![Device { name: "ZeroRate".to_string(), rates: vec![0.0], sizes: vec![1], channels: 1 }], Vec::new(), true);
    let request = StreamRequest { output: "ZeroRate".to_string(), ..StreamRequest::default() };
    let mut stream = zero_rate.open(&request, Arc::new(Sink)).expect("zero-rate paced stream opens");
    assert_eq!(stream.start(), "");
    std::thread::sleep(std::time::Duration::from_millis(1));
    stream.freeze();
}

#[test]
fn midi_empty_identifiers_and_close_are_safe() {
    let backend = NullBackend::default();
    let received = Arc::new(Mutex::new(Vec::<u8>::new()));
    let callback_received = received.clone();
    let receive: MidiReceive = Arc::new(move |bytes| callback_received.lock().unwrap().extend_from_slice(bytes));
    let input = backend.open_midi_input("", receive);
    backend.feed("", &[1]);
    backend.feed("unknown", &[2]);
    assert_eq!(received.lock().unwrap().as_slice(), &[1]);
    drop(input);
    backend.feed("", &[3]);
    assert_eq!(received.lock().unwrap().as_slice(), &[1]);
    let output = backend.open_midi_output("");
    output.send(&[]);
    let sent = backend.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].identifier, "");
    assert!(sent[0].bytes.is_empty());
}
