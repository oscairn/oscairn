// SPDX-License-Identifier: AGPL-3.0-or-later
//
// MidiStream against the C++ (hosts/audio/MidiStream.h): the same byte streams, fed in the same chunks, every
// message compared byte for byte. The C++'s answers are recorded (tests/recorded/midi_stream.txt); nothing touches
// a device.

use oscairn_audio_host::midi_stream::{MidiStream, MAX_SYSEX};
use std::fmt::Write;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/midi_stream.txt"));

fn run_oracle(input: &[u8], chunk: usize) -> String {
    CPP.text([chunk.to_string().as_bytes(), b"\n", input].concat())
}

fn record(stream: &[u8]) -> Vec<u8> {
    let mut out = (stream.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(stream);
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

fn rust_output(streams: &[Vec<u8>], chunk: usize) -> String {
    let mut out = String::new();
    for stream in streams {
        let mut parser = MidiStream::new();
        for at in (0..stream.len()).step_by(chunk.max(1)) {
            let end = (at + chunk).min(stream.len());
            parser.feed(&stream[at..end], |message| {
                out.push_str(&hex(message));
                out.push('\n');
            });
        }
        out.push_str("end\n");
    }
    out
}

fn differential(name: &str, streams: &[Vec<u8>], chunk: usize) {
    let mut input = Vec::new();
    for stream in streams {
        input.extend_from_slice(&record(stream));
    }
    let expected = run_oracle(&input, chunk);
    let want = rust_output(streams, chunk);
    assert!(expected == want, "{name} (chunk {chunk}):\n--- C++\n{expected}\n--- Rust\n{want}");
}

fn reference_cases() -> Vec<Vec<u8>> {
    vec![
        // hosts/audio/midi_stream_test.cpp.
        vec![0x90, 60, 100, 62, 101, 64, 0],
        vec![0xC3, 5, 6, 0xD0, 70, 71],
        vec![0x90, 0xF8, 60, 0xFE, 100, 61, 0xF8, 90],
        vec![0xB0, 1, 64, 2, 3],
        vec![0xF0, 0x7E, 0x7F, 0x06, 0xF8, 0x01, 0xF7],
        vec![0x90, 60, 100, 0xF0, 1, 0xF7, 61, 100],
        vec![0x12, 0x34, 0xF7, 0x80, 60, 0],
        vec![0x90, 60, 0xB0, 7, 100],
        vec![0xF0, 1, 2, 0x90, 60, 100],
        vec![0xF2, 0x10, 0x20, 0xF1, 0x33, 0xF6, 0xF3, 4, 5],
        vec![0xF4, 1, 0xF5, 2, 0xE0, 0, 64],
        // Empty and garbage-only streams.
        vec![],
        vec![0x00, 0x7F, 0x80],
        // SysEx at and past the limit, cut short, and recovery.
        {
            let mut fits = vec![0x11; MAX_SYSEX];
            fits[0] = 0xF0;
            *fits.last_mut().unwrap() = 0xF7;
            fits
        },
        {
            let mut long = vec![0x11; MAX_SYSEX];
            long[0] = 0xF0;
            long.push(0xF7);
            long
        },
        {
            // A SysEx cut short by another status, then running status after it.
            let mut s = vec![0xF0];
            s.extend(std::iter::repeat_n(0x22, MAX_SYSEX - 1));
            s.extend_from_slice(&[0xF8, 0x90, 60, 100, 61, 101]);
            s
        },
        // Every status byte and both data extremes, plus realtime inside a message and SysEx.
        (0u8..=255).collect(),
        vec![0xF0, 0xF7, 0xF7, 0x90, 0x00, 0x7F, 0x7F, 0x00, 0x80, 0x7F, 0x7F],
        vec![0x90, 0xF8, 0xF9, 0xFA, 0xFB, 0xFC, 0xFD, 0xFE, 0xFF, 60, 100],
    ]
}

#[test]
fn midi_stream_matches_the_cpp_in_every_chunking() {
    let streams = reference_cases();
    for chunk in [1usize, 2, 3, 7, 64, 4096] {
        differential("reference cases", &streams, chunk);
    }
}

#[test]
fn midi_stream_matches_the_cpp_on_randomized_streams() {
    let mut state = 0x1234_5678_9ABC_DEF0u64;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 32) as u32
    };
    let mut streams = Vec::new();
    for i in 0..80 {
        let len = (next() % 700) as usize;
        let mut stream = Vec::with_capacity(len);
        for _ in 0..len {
            let r = next() % 100;
            let byte = if r < 30 {
                // Bias toward status bytes and realtime/end markers.
                let statuses = [0x80u8, 0x90, 0xA0, 0xB0, 0xC0, 0xD0, 0xE0, 0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xFE, 0xFF];
                statuses[(next() as usize) % statuses.len()] | ((next() % 16) as u8 & if r < 10 { 0 } else { 0x0F })
            } else if r < 60 {
                (next() % 128) as u8
            } else {
                (next() % 256) as u8
            };
            stream.push(byte);
        }
        // Every tenth stream gets a SysEx near the size limit.
        if i % 10 == 0 {
            stream = vec![0xF0];
            let data_len = (MAX_SYSEX - 2 + (next() % 5) as usize).min(MAX_SYSEX + 2);
            for _ in 0..data_len {
                stream.push((next() % 128) as u8);
            }
            stream.push(0xF7);
            stream.extend_from_slice(&[0x90, 60, 100, 62, 0]);
        }
        streams.push(stream);
    }
    for chunk in [1usize, 3, 17, 128, 4096] {
        differential("randomized streams", &streams, chunk);
    }
}
