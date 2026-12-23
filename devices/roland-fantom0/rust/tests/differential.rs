// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The message link's Rust port against the C++ (devices/roland-fantom0/src/BmcLink.h): the same bytes
// through both, every decoded frame, key and MIDI message and every encoded byte compared. The C++ side
// is tests/bmc_link_oracle.cpp, built here once with the system C++ compiler; nothing touches a device.
//
// The link has no checksum (docs/fantom-0.md, "The message link": "a stream with no delimiter and no
// checksum"), so the "bad checksum" cases are its header plausibility and its code-index agreement.

use oscairn_fantom_link::{
    input_name, key as decode_key, lamp as lamp_frame, lamp_on, linux_up, midi, Frame, Lamps, Parser, LOCAL_OFF, PANEL_START, SELECTOR3, SOURCES,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered (tests/recorded/differential.txt, core/test-support/recorded.rs); it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/differential.txt"));

/// The oracle, built once: the C++ parser and encoders as a program reading records from stdin.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("../tests/bmc_link_oracle.cpp");
    let link = manifest.join("../src/BmcLink.cpp"); // bmcInputName
    let include = manifest.join("../src");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("bmc-link-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O0", "-pthread", "-I"])
        .arg(&include)
        .arg(&source)
        .arg(&link)
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

/// The oracle's output for `input` on stdin, in `mode` with `chunk` as its second argument.
fn run(mode: &str, input: &[u8], chunk: usize) -> String {
    CPP.text([mode.as_bytes(), b"\0", chunk.to_string().as_bytes(), b"\0", input].concat(), || ask_cpp(mode, input, chunk))
}

/// What the C++ answers: the oracle, run.
fn ask_cpp(mode: &str, input: &[u8], chunk: usize) -> String {
    let mut child = Command::new(&*ORACLE)
        .arg(mode)
        .arg(chunk.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("runs the oracle");
    // Written on its own thread: a large input's records fill the oracle's output pipe while it is still being written.
    let mut stdin = child.stdin.take().expect("the oracle's stdin");
    let input = input.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child.wait_with_output().expect("waits for the oracle");
    writer.join().expect("writes the oracle's stdin").expect("writes the oracle's stdin");
    assert!(out.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A record of `stream` for the oracle's `parse` mode: a 4-byte big-endian length and the bytes.
fn record(stream: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(stream.len() + 4);
    out.extend_from_slice(&(stream.len() as u32).to_be_bytes());
    out.extend_from_slice(stream);
    out
}

/// What the Rust parser prints for `stream` fed `chunk` bytes at a time, in the oracle's format.
fn parse_lines(stream: &[u8], chunk: usize) -> String {
    let mut parser = Parser::new();
    let mut out = String::new();
    for at in (0..stream.len()).step_by(chunk) {
        parser.feed(&stream[at..(at + chunk).min(stream.len())], |f: &Frame| {
            out.push_str(&format!(
                "frame {} {} {} {} {} {}\n",
                if f.is_long { 1 } else { 0 },
                f.kind(),
                f.from(),
                f.to(),
                f.length,
                hex(&f.raw[..if f.is_long { 16 } else { 12 }])
            ));
            let mut m = [0u8; 3];
            if decode_key(f, &mut m) != 0 {
                out.push_str(&format!("key {}\n", hex(&m)));
            }
            if midi(f, &mut m) != 0 {
                out.push_str(&format!("midi {}\n", hex(&m)));
            }
        });
    }
    let s = parser.stats();
    out.push_str(&format!("stats {} {} {}\nend\n", s.frames, s.skipped, s.lost));
    out
}

/// The same records through both, `chunk` bytes at a time, compared line by line.
fn differential(name: &str, streams: &[Vec<u8>], chunk: usize) -> String {
    let mut input = Vec::new();
    for stream in streams {
        input.extend_from_slice(&record(stream));
    }
    let expected = run("parse", &input, chunk);
    let mut want = String::new();
    for stream in streams {
        want.push_str(&parse_lines(stream, chunk));
    }
    assert!(expected == want, "{name} (chunk {chunk}):\n--- C++\n{expected}\n--- Rust\n{want}");
    expected
}

/// A 12-byte short frame: the payload in bytes 4 to 10 (at most seven), its count in byte 11 (which may
/// claim more, for the implausible-count cases).
fn short_frame(kind: u8, from: u8, to: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![kind << 1, from, to, 0, 0, 0, 0, 0, 0, 0, 0, payload.len() as u8];
    let n = payload.len().min(7);
    f[4..4 + n].copy_from_slice(&payload[..n]);
    f
}

/// A key as the keyboard sends it: with Local Switch on, the note Roland's engine plays for it in each of
/// `zones` zones (a MIDI word each, on the zone's channel), then the key's own frame; with it off (zones 0),
/// the key's own frame alone (the C++ test's `key`).
fn key_frame(on: bool, note: u8, velocity: u8, zones: usize) -> Vec<u8> {
    let mut all = Vec::new();
    for z in 0..zones {
        let mut f = short_frame(3, 0x02, 0x61, &[if on { 0x29 } else { 0x28 }, if on { 0x90 } else { 0x80 } | z as u8, note, velocity]);
        f[8] = note; // a stale byte past the count, as a unit leaves there
        all.extend_from_slice(&f);
    }
    all.extend_from_slice(&short_frame(6, 0x02, 0x60, &[if on { 0x88 } else { 0x87 }, note, 0, velocity]));
    all
}

fn long_frame(length: u32, fill: u8) -> Vec<u8> {
    let mut f =
        vec![9 << 1 | 1, 0xE1, 0x60, 9, 0x10, 0x20, 0x30, 0x40, 0, 0, 0, 0, length as u8, (length >> 8) as u8, (length >> 16) as u8, (length >> 24) as u8];
    f.resize(16 + length as usize, fill);
    for (i, b) in f[16..].iter_mut().enumerate() {
        *b = fill.wrapping_add((i as u32).wrapping_mul(7) as u8);
    }
    f
}

fn join(parts: &[&[u8]]) -> Vec<u8> {
    let mut all = Vec::new();
    for p in parts {
        all.extend_from_slice(p);
    }
    all
}

/// The C++ test's parser cases, and the edges: split frames, a bad code index, an empty stream, and long
/// frames of the awkward lengths (past the lookahead, past `maxLong`, and empty).
#[test]
fn the_parser_decodes_the_same_streams_as_the_cpp() {
    let played = join(&[
        &key_frame(true, 60, 100, 3),
        &long_frame(112, 0),
        &key_frame(false, 60, 40, 3),
        &long_frame(3000, 0x80),
        &key_frame(true, 64, 1, 3),
        &long_frame(0, 0),
        &key_frame(false, 64, 127, 3),
    ]);
    let quiet = join(&[
        &long_frame(112, 0),
        &key_frame(true, 60, 100, 0),
        &long_frame(112, 0),
        &key_frame(false, 60, 40, 0),
        &long_frame(112, 0),
        &key_frame(true, 64, 1, 0),
        &key_frame(false, 64, 127, 0),
        &long_frame(112, 0),
    ]);
    let mut garbage = short_frame(3, 0x02, 0x61, &[0x29, 0x91]);
    garbage.extend((0..300).map(|i| (i * 37 + 11) as u8));
    let mut absurd = long_frame(0, 0);
    absurd[12..16].copy_from_slice(&[0xFF; 4]);
    // A long frame of the longest length the search may place itself on, and one byte past it; a long
    // frame of `maxLong` and one past it; an empty long frame; a short frame of every count.
    let mut edge = Vec::new();
    for length in [0u32, 1, 15, 16, 17, 32, 4095, 4096, 4097, 65535, 1 << 20, (1 << 20) + 1, 0xFFFF_FFFF] {
        let mut h = long_frame(0, 0);
        h[12..16].copy_from_slice(&length.to_le_bytes());
        edge.extend_from_slice(&h);
        edge.extend_from_slice(&key_frame(true, 60, 100, 0));
    }
    for count in 0..=8u8 {
        edge.extend_from_slice(&short_frame(3, 0x81, 0x61, &vec![0xB0, 7, 99, 0, 0, 0, 0, 0][..count as usize]));
    }
    // A code index that disagrees with its status, a status that is not a channel message, a data byte
    // above 0x7F, and a panel word whose first byte has bit 7 clear.
    edge.extend_from_slice(&short_frame(3, 0x81, 0x61, &[0x09, 0xB0, 7, 99]));
    edge.extend_from_slice(&short_frame(3, 0x81, 0x61, &[0x0F, 0xF0, 7, 99]));
    edge.extend_from_slice(&short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 0x80, 99]));
    edge.extend_from_slice(&short_frame(6, 0x02, 0x60, &[0x08, 60, 0, 100]));
    edge.extend_from_slice(&short_frame(6, 0x02, 0x60, &[0x88, 0x80, 0, 100]));
    edge.extend_from_slice(&short_frame(6, 0x02, 0x60, &[0x88, 60, 0, 0x80]));
    let streams = vec![
        played.clone(),
        quiet,
        garbage,
        join(&[&key_frame(true, 60, 100, 0), &absurd, &key_frame(false, 60, 40, 0), &key_frame(true, 64, 1, 0)]),
        edge,
        Vec::new(),
        // Placed, then a short frame claiming eight payload bytes: the place is lost there.
        join(&[&key_frame(true, 60, 100, 0), &short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 7, 99, 0, 0, 0, 0]), &key_frame(false, 60, 40, 0)]),
        // A long frame of exactly `maxLong`, first as the header after the frame the search places itself on,
        // then followed: it is a frame, its payload skipped, and the key after it decoded.
        join(&[&key_frame(true, 60, 100, 0), &long_frame(1 << 20, 0x55), &key_frame(false, 60, 40, 0), &key_frame(true, 64, 1, 0)]),
        // A panel word whose first byte has bit 7 clear is no place to start, though a plausible header follows it.
        join(&[&short_frame(6, 0x02, 0x60, &[0x08, 60, 0, 100]), &key_frame(true, 60, 100, 0), &key_frame(false, 60, 40, 0)]),
    ];
    for chunk in [1usize, 5, 7, 13, 64, 4096] {
        let out = differential("the parser", &streams, chunk);
        // The streams are real frames: the C++ decodes the keys and the zones' MIDI words in them.
        for line in ["key 903c64", "key 803c28", "key 904001", "key 80407f", "midi 903c64", "midi 923c64"] {
            assert!(out.contains(line), "the C++ decoded no \"{line}\" (chunk {chunk}):\n{out}");
        }
    }
    // Starting at every byte of the stream: whatever is found is the stream's own tail, never a place lost.
    let starts: Vec<Vec<u8>> = (0..played.len()).map(|at| played[at..].to_vec()).collect();
    differential("started at every byte", &starts, 7);
}

/// The C++ test's `bmcKey` and `bmcMidi` cases, and their edges, through both.
#[test]
fn the_frames_decode_the_same_as_the_cpp() {
    let mut word = short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 7, 99]);
    word.resize(16, 0); // a frame's whole header, as the oracle reads it
    let mut frames = vec![word.clone()];
    let mut changed = word.clone();
    changed[4] = 0x0C;
    changed[5] = 0xC2;
    frames.push(changed);
    let mut changed = word.clone();
    changed[4] = 0x0E;
    changed[5] = 0xE0;
    frames.push(changed);
    let mut changed = word.clone();
    changed[4] = 0x09;
    changed[5] = 0xB0;
    frames.push(changed);
    let mut changed = word.clone();
    changed[0] = 6 << 1;
    changed[4] = 0x0B;
    frames.push(changed);
    // A key's own frame (kind 6 from 0x02), its off, and the same panel word from elsewhere.
    let mut key = word.clone();
    key[0] = 6 << 1;
    key[1] = 0x02;
    key[4] = 0x88;
    key[5] = 70;
    key[6] = 0;
    key[7] = 33;
    frames.push(key.clone());
    let mut changed = key.clone();
    changed[4] = 0x87;
    frames.push(changed);
    let mut changed = key.clone();
    changed[1] = 0x75;
    frames.push(changed);
    // The edges: a length that is not 4, a long frame, a code index of 0xF, a status of 0xF0 and 0xFE, a
    // data byte above 0x7F, a key's note or velocity above 0x7F, and a key frame of the wrong length.
    let mut other = word.clone();
    other[11] = 0;
    frames.push(other);
    let mut other = word.clone();
    other[11] = 5;
    frames.push(other);
    let mut other = word.clone();
    other[0] |= 1;
    frames.push(other);
    let mut other = word.clone();
    other[4] = 0x0F;
    other[5] = 0xF0;
    frames.push(other);
    let mut other = word.clone();
    other[4] = 0x0E;
    other[5] = 0xFE;
    frames.push(other);
    let mut other = word.clone();
    other[4] = 0x0B;
    other[5] = 0xB0;
    other[6] = 0x80;
    frames.push(other);
    let mut other = key.clone();
    other[5] = 0x80;
    frames.push(other);
    let mut other = key.clone();
    other[7] = 0x80;
    frames.push(other);

    let mut input = Vec::new();
    for f in &frames {
        input.extend_from_slice(&f[..16]);
        input.extend_from_slice(&4u32.to_ne_bytes());
    }
    let expected = run("frame", &input, 0);
    assert!(expected.contains("key 904621\nkey 804621\n"), "the C++ decoded the key and its off:\n{expected}");
    let mut want = String::new();
    for f in &frames {
        let frame = Frame { raw: f[..16].try_into().unwrap(), is_long: f[0] & 1 != 0, length: 4 };
        let mut out = [0u8; 3];
        if decode_key(&frame, &mut out) != 0 {
            want.push_str(&format!("key {}\n", hex(&out)));
        } else if midi(&frame, &mut out) != 0 {
            want.push_str(&format!("midi {}\n", hex(&out)));
        } else {
            want.push_str("none\n");
        }
    }
    assert!(expected == want, "the frames:\n--- C++\n{expected}\n--- Rust\n{want}");
}

/// Every encoded frame and name through both, byte for byte.
#[test]
fn the_encoding_is_the_same_as_the_cpp() {
    let mut lines = vec!["localoff".to_string(), "panelstart".to_string(), "selector3".to_string()];
    for value in [0u32, 1, 0x0403_0201, 0xFFFF_FFFF] {
        lines.push(format!("linuxup {value}"));
    }
    for (lamp, level) in [(1u16, 150u8), (1, 0), (131, 150), (1, 60), (1, 120), (0, 0), (1023, 255), (1023, 0), (128, 1), (127, 1)] {
        lines.push(format!("lamp {lamp} {level}"));
    }
    for (lamp, on) in [(1u16, 1u8), (1, 0), (131, 1), (1023, 0), (1024, 1)] {
        lines.push(format!("lampon {lamp} {on}"));
    }
    for input in [0usize, 1, 5] {
        lines.push(format!("inputname {input}"));
    }
    let mut input = lines.join("\n");
    input.push('\n');
    let expected = run("encode", input.as_bytes(), 0);
    let mut want = String::new();
    for line in &lines {
        if line == "localoff" {
            want.push_str(&format!("{}\n", hex(&LOCAL_OFF)));
        } else if line == "panelstart" {
            want.push_str(&format!("{}\n", hex(&PANEL_START)));
        } else if line == "selector3" {
            want.push_str(&format!("{}\n", hex(&SELECTOR3)));
        } else if let Some(value) = line.strip_prefix("linuxup ") {
            want.push_str(&format!("{}\n", hex(&linux_up(value.parse().unwrap()))));
        } else if let Some(rest) = line.strip_prefix("lamp ") {
            let (lamp, level) = rest.split_once(' ').unwrap();
            want.push_str(&format!("{}\n", hex(&lamp_frame(lamp.parse().unwrap(), level.parse().unwrap()))));
        } else if let Some(rest) = line.strip_prefix("lampon ") {
            let (lamp, on) = rest.split_once(' ').unwrap();
            want.push_str(&format!("{}\n", hex(&lamp_on(lamp.parse().unwrap(), on.parse::<u8>().unwrap() != 0))));
        } else if let Some(input) = line.strip_prefix("inputname ") {
            want.push_str(&format!("{}\n", input_name(input.parse().unwrap())));
        }
    }
    assert!(expected == want, "the encoding:\n--- C++\n{expected}\n--- Rust\n{want}");
    assert_eq!(SOURCES, [0x02, 0x81, 0xA1, 0xB2, 0xC8, 0xD8], "the sources, as the C++ lists them");
}

/// The lamps' frames through both (BmcLink.h's `BmcLamps`): the same script of calls, the same sends
/// failing, compared line by line. The C++ reads the steady clock, so every call is made at once and its
/// refill stays far below one token; the Rust is given the same near-zero time steps. A `sleep` line
/// waits on the real clock in the C++ and advances the Rust's time by as much.
#[test]
fn the_lamps_send_the_same_frames_as_the_cpp() {
    // Repeats, level changes, lamps 0, 1023 and 1024, a failed send then the same call again, and empty
    // calls, all at once (perSecond 200); then a burst past a bucket 5 deep (perSecond 5).
    let scripts = [
        "200\n1 150 1 150\n1 150\n1 0 1 0\n1 60\n1 60\n0 150\n1023 150\n1024 150\n1024 150\n1 150;0\n1 150\n\n1 0\n",
        "5\n1 150 2 150 3 150 4 150 5 150\n1 150 2 150 3 150 4 150 5 150\n6 150\n1 150 2 150 3 150 4 150 5 150\n",
        // The same lamp at two levels in one call sends both.
        "200\n2 10 2 20\n2 20\n",
        // The refill: a bucket 2 deep, emptied, then 750 ms refills 1.5 tokens, so a call needing two is
        // refused and one needing one is sent. A sleep that overruns by up to 250 ms gives the same result.
        "2\n1 150 2 150\n3 150\nsleep 750\n3 150 4 150\n3 150\n4 150\n",
    ];
    let mut all = String::new();
    for script in scripts {
        let expected = run("lamps", script.as_bytes(), 0);
        let want = lamps_lines(script);
        assert!(expected == want, "the lamps:\n--- C++\n{expected}\n--- Rust\n{want}");
        all.push_str(&expected);
    }
    // The oracle ran the calls: a refused call, a frame of lamp 1 lit (0c 00 75 00 85 01 48 16), and a
    // send that did not write (`-`) followed by the same call sending it.
    assert!(all.contains("\n-1\n") && all.contains("0c007500850148") && all.contains("0 -\n1 0c00750085014816"), "the C++ ran the calls:\n{all}");
}

/// What the Rust `Lamps` prints for `script`, in the oracle's `lamps` format.
fn lamps_lines(script: &str) -> String {
    let mut lines = script.lines();
    let per_second: f64 = lines.next().expect("the first line is perSecond").trim().parse().expect("perSecond");
    let ok = RefCell::new(VecDeque::<bool>::new());
    let frames = RefCell::new(Vec::<String>::new());
    let mut lamps = Lamps::new(
        |frame: &[u8; 12]| {
            let write = ok.borrow_mut().pop_front().unwrap_or(true);
            frames.borrow_mut().push(if write { hex(frame) } else { "-".into() });
            write
        },
        per_second,
    );
    let mut out = String::new();
    let mut now = 0.0;
    for line in lines {
        if let Some(ms) = line.strip_prefix("sleep ") {
            now += ms.parse::<f64>().expect("sleep milliseconds") / 1000.0;
            continue;
        }
        let (pairs, flags) = line.split_once(';').unwrap_or((line, ""));
        ok.borrow_mut().clear();
        ok.borrow_mut().extend(flags.split_whitespace().map(|flag| flag == "1"));
        frames.borrow_mut().clear();
        let set: Vec<(u16, u8)> =
            pairs.split_whitespace().collect::<Vec<_>>().chunks_exact(2).map(|pair| (pair[0].parse().unwrap(), pair[1].parse().unwrap())).collect();
        // Every call is at once, as the C++'s: a nanosecond a call keeps the refill far below one token.
        now += 1e-9;
        let sent = lamps.set(&set, now);
        out.push_str(&format!("{sent}"));
        for frame in frames.borrow().iter() {
            out.push_str(&format!(" {frame}"));
        }
        out.push('\n');
    }
    out
}
