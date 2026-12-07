// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The message link reader's routing (BmcLink.cpp's `BmcLinkReader::frame`, `deliver` and `release`)
// against the C++: the same frames through the real C++ reader on a pty (tests/bmc_link_oracle.cpp's
// `reader` mode) and through the Rust `Parser` and `LinkRouter`, compared line by line. The C++ side is
// built here once with the system C++ compiler, the same build as tests/differential.rs; nothing here
// touches a device: the pty is the device, and the clock is the caller's.

use oscairn_fantom_link::{Frame, LinkRouter, Parser};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

/// The oracle, built once: the C++ reader and the link as a program reading records from stdin.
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

/// The oracle's output for `input` on stdin in its `reader` mode.
fn run(input: &[u8]) -> String {
    let mut child = Command::new(&*ORACLE)
        .arg("reader")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("runs the oracle");
    // Written on its own thread: the oracle writes to the pty as it reads, and its output pipe is not
    // read until it ends.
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

/// A 12-byte short frame: the payload in bytes 4 to 10 (at most seven), its count in byte 11 (as
/// tests/differential.rs makes them).
fn short_frame(kind: u8, from: u8, to: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![kind << 1, from, to, 0, 0, 0, 0, 0, 0, 0, 0, payload.len() as u8];
    let n = payload.len().min(7);
    f[4..4 + n].copy_from_slice(&payload[..n]);
    f
}

/// The same 12 bytes as a frame's raw header, for a `Frame` built by hand.
fn short_frame_raw(kind: u8, from: u8, to: u8, payload: &[u8]) -> [u8; 16] {
    let mut raw = [0u8; 16];
    raw[..12].copy_from_slice(&short_frame(kind, from, to, payload));
    raw
}

/// A key as the keyboard sends it: with Local Switch on, the note Roland's engine plays for it in each of
/// `zones` zones (a MIDI word each, on the zone's channel), then the key's own frame; with it off (zones 0),
/// the key's own frame alone (the C++ test's `key`, tests/differential.rs's `key_frame`).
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

/// A long frame of `length` bytes of `fill` (tests/differential.rs's `long_frame`).
fn long_frame(length: u32, fill: u8) -> Vec<u8> {
    let mut f =
        vec![9 << 1 | 1, 0xE1, 0x60, 9, 0x10, 0x20, 0x30, 0x40, 0, 0, 0, 0, length as u8, (length >> 8) as u8, (length >> 16) as u8, (length >> 24) as u8];
    f.resize(16 + length as usize, fill);
    for (i, b) in f[16..].iter_mut().enumerate() {
        *b = fill.wrapping_add((i as u32).wrapping_mul(7) as u8);
    }
    f
}

/// The frames both sides are given, one record each (a 4-byte big-endian length and the bytes): keys on
/// and off, a velocity-0 note-on, the sustain pedal down and up, the sound engine's status, Roland's zone
/// notes, a MIDI word from every source but the keys, ten unknown frames, and keys and a pedal left held
/// so the release at the end has work.
fn frames() -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    let mut record = |f: Vec<u8>| {
        let mut r = (f.len() as u32).to_be_bytes().to_vec();
        r.extend_from_slice(&f);
        all.push(r);
    };
    record(key_frame(true, 60, 100, 3)); // the zones' words are dropped, the key's own frame is not
    record(key_frame(false, 60, 40, 0));
    record(short_frame(6, 0x02, 0x60, &[0x88, 62, 0, 0])); // a velocity-0 note-on: not held
    record(short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 64, 127])); // the sustain pedal down
    record(short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 64, 0])); // and up
    record(long_frame(112, 0)); // the sound engine's status
    for (source, channel) in [0x81u8, 0xA1, 0xB2, 0xC8, 0xD8].iter().zip(0u8..) {
        record(short_frame(3, *source, 0x61, &[0x0B, 0xB0 | channel, 7, 99]));
    }
    record(short_frame(3, 0x81, 0x61, &[0x0C, 0xC0, 5, 0])); // a program change: two bytes, not three
    for _ in 0..10 {
        record(short_frame(5, 0x02, 0x60, &[1, 2])); // unknown, ten a second
    }
    record(key_frame(true, 65, 80, 0)); // left held
    record(key_frame(true, 67, 90, 0)); // and this one
    record(short_frame(3, 0x81, 0x61, &[0x0B, 0xB0, 64, 127])); // and the pedal down
    all
}

/// What the Rust `LinkRouter` prints for `records`, in the oracle's `reader` format: every message (its
/// input and its bytes in hex), the log lines and the counts, with a release at the end as the C++ does
/// when the pty ends.
fn router_lines(records: &[Vec<u8>]) -> String {
    let mut parser = Parser::new();
    let mut router = LinkRouter::new();
    let mut out = String::new();
    for record in records {
        parser.feed(&record[4..], |f: &Frame| {
            router.frame(f, false, Duration::ZERO, |input, bytes| {
                out.push_str(&format!("message {input} {}\n", hex(bytes)));
            });
        });
    }
    router.release(|input, bytes| out.push_str(&format!("message {input} {}\n", hex(bytes))));
    for line in router.log() {
        out.push_str(&format!("log {line}\n"));
    }
    let s = router.stats();
    out.push_str(&format!("counts {} {} {}\n", s.messages, s.stale, s.unknown));
    out
}

/// The same frames through both, compared line by line.
#[test]
fn the_router_routes_the_same_frames_as_the_cpp() {
    let records = frames();
    let mut input = Vec::new();
    for record in &records {
        input.extend_from_slice(record);
    }
    let expected = run(&input);
    let want = router_lines(&records);
    assert!(expected == want, "the routing:\n--- C++\n{expected}\n--- Rust\n{want}");
}

/// The settling drop and the unknown log's per-second limit on the Rust alone, with the C++ lines they
/// follow: `if( settling_ ) { ++stale_; ++staleSinceOpen_; return; }` (BmcLink.cpp's `frame`), and
/// `if( !log_ || logged_ >= 10 ) { ++hidden_; return; }` with `" (after " + std::to_string( hidden_ ) +
/// " not shown)"` (the same).
#[test]
fn the_router_drops_what_settles_and_limits_the_unknown_log() {
    let mut router = LinkRouter::new();
    let mut heard: Vec<(usize, Vec<u8>)> = Vec::new();
    fn frame(router: &mut LinkRouter, f: &Frame, settling: bool, now: Duration, heard: &mut Vec<(usize, Vec<u8>)>) {
        router.frame(f, settling, now, |input, bytes| heard.push((input, bytes.to_vec())));
    }
    let key = Frame { raw: short_frame_raw(6, 0x02, 0x60, &[0x88, 60, 0, 100]), is_long: false, length: 4 };
    frame(&mut router, &key, true, Duration::ZERO, &mut heard); // settling: counted stale, dropped
    assert!(heard.is_empty(), "a message while settling is dropped");
    assert_eq!(router.stats().stale, 1, "and counted stale");
    assert_eq!(router.stats().messages, 0, "and not counted as a message");

    // Ten unknown frames in one second are logged; the next two are counted, not logged.
    let unknown = Frame { raw: short_frame_raw(5, 0x02, 0x60, &[1, 2]), is_long: false, length: 2 };
    for _ in 0..10 {
        frame(&mut router, &unknown, false, Duration::ZERO, &mut heard);
    }
    assert_eq!(router.log().len(), 10, "ten unknown frames a second are logged");
    assert!(router.log().iter().all(|line| !line.contains("not shown")), "and none of them hides any");
    frame(&mut router, &unknown, false, Duration::ZERO, &mut heard);
    frame(&mut router, &unknown, false, Duration::ZERO, &mut heard);
    assert_eq!(router.log().len(), 10, "the rest of the second is not logged");
    assert_eq!(router.stats().unknown, 12, "but all of it is counted unknown");
    assert_eq!(router.stats().messages, 0, "and nothing is delivered");

    // The next second logs again, with the count of the ones it hid.
    frame(&mut router, &unknown, false, Duration::from_secs(1), &mut heard);
    assert_eq!(router.log().len(), 11, "a new second logs again");
    assert!(router.log()[10].ends_with(" (after 2 not shown)"), "with the count of the ones it hid: {}", router.log()[10]);

    // A long frame that is not the sound engine's status is unknown, and is logged with its length, as
    // the C++'s "unknown long frame, N bytes:".
    let long = Frame { raw: {
        let mut raw = [0u8; 16];
        raw[..12].copy_from_slice(&[9 << 1 | 1, 0x02, 0x60, 9, 0x10, 0x20, 0x30, 0x40, 0, 0, 0, 0]);
        raw
    }, is_long: true, length: 112 };
    frame(&mut router, &long, false, Duration::from_secs(3), &mut heard);
    assert_eq!(router.log().len(), 12, "a new second logs the long frame");
    assert!(router.log()[11].starts_with("unknown long frame, 112 bytes:"), "with its length: {}", router.log()[11]);
    assert_eq!(router.stats().unknown, 14, "and it is counted unknown");
}