// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The Rust port (core/package/rust/src/extract.rs) against the C++ (core/plugin-host/src/extract.cpp):
// the same file through both, every byte of the answer compared. The C++ side is tests/extract_oracle.cpp,
// built once here with the system C++ compiler (extract.cpp itself, with sha256File supplied), the way
// core/lv2-host/rust/tests/worker.rs builds its oracle; nothing opens a device.
//
// The inputs are the audio files the C++ tests use (core/control/tests/extractors.cpp, "Oscairn's audio
// extractor, in the scan helper") and generated hostile ones: every truncation, oversized lengths,
// duplicate and zero-length chunks, tags that run past the end, text that is not UTF-8, and files that
// are only a header. The extractor writes nothing, so the folder the inputs are in is compared before
// and after.

use oscairn_package::extract::extract;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

/// The oracle, built once: extract.cpp as a program answering `--extract <extractor> <file>`.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("tests/extract_oracle.cpp");
    let stub = manifest.join("tests/oracle-stub");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("extract-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O0"])
        .arg("-I")
        .arg(&stub)
        .arg(&source)
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(
        built.status.success(),
        "the oracle does not build:\n{}{}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    out
});

/// What the C++ answers for `path`: whether it answered, and its stdout.
fn oracle(path: &Path) -> (bool, Vec<u8>) {
    let out = Command::new(&*ORACLE)
        .args(["--extract", "audio"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .expect("runs the oracle");
    (out.status.success(), out.stdout)
}

/// The same file through both, every byte compared.
fn compare(path: &Path) {
    let (ok, want) = oracle(path);
    let got = extract("audio", path);
    assert_eq!(
        ok,
        got.is_ok(),
        "{}: the C++ answered {} and the Rust {:?}",
        path.display(),
        ok,
        got
    );
    if let Ok(got) = got {
        assert!(
            got == want,
            "{}: the answers differ\n--- C++\n{}\n--- Rust\n{}",
            path.display(),
            String::from_utf8_lossy(&want),
            String::from_utf8_lossy(&got)
        );
    }
}

// The fixtures of core/control/tests/extractors.cpp, byte for byte.
fn le(v: u32, n: usize) -> Vec<u8> {
    (0..n).map(|i| (v >> (8 * i)) as u8).collect()
}
fn be(v: u32, n: usize) -> Vec<u8> {
    (0..n).rev().map(|i| (v >> (8 * i)) as u8).collect()
}
fn wav(title: &str, audio: &[u8]) -> Vec<u8> {
    let mut info = b"INFOINAM".to_vec();
    info.extend_from_slice(&le(title.len() as u32 + 1, 4));
    info.extend_from_slice(title.as_bytes());
    info.push(0);
    if info.len() & 1 != 0 {
        info.push(0);
    }
    let mut body = b"WAVEfmt ".to_vec();
    body.extend_from_slice(&le(16, 4));
    body.extend_from_slice(&le(1, 2));
    body.extend_from_slice(&le(2, 2));
    body.extend_from_slice(&le(44100, 4));
    body.extend_from_slice(&le(44100 * 4, 4));
    body.extend_from_slice(&le(4, 2));
    body.extend_from_slice(&le(16, 2));
    body.extend_from_slice(b"LIST");
    body.extend_from_slice(&le(info.len() as u32, 4));
    body.extend_from_slice(&info);
    body.extend_from_slice(b"data");
    body.extend_from_slice(&le(audio.len() as u32, 4));
    body.extend_from_slice(audio);
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&le(body.len() as u32, 4));
    out.extend_from_slice(&body);
    out
}
fn aiff(title: &str, audio: &[u8]) -> Vec<u8> {
    // 44100 as an 80-bit extended number.
    let rate = [0x40u8, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0];
    let mut name = title.as_bytes().to_vec();
    if name.len() & 1 != 0 {
        name.push(0);
    }
    let mut body = b"AIFFCOMM".to_vec();
    body.extend_from_slice(&be(18, 4));
    body.extend_from_slice(&be(1, 2));
    body.extend_from_slice(&be((audio.len() / 2) as u32, 4));
    body.extend_from_slice(&be(16, 2));
    body.extend_from_slice(&rate);
    body.extend_from_slice(b"NAME");
    body.extend_from_slice(&be(title.len() as u32, 4));
    body.extend_from_slice(&name);
    body.extend_from_slice(b"SSND");
    body.extend_from_slice(&be(audio.len() as u32 + 8, 4));
    body.extend_from_slice(&be(0, 4));
    body.extend_from_slice(&be(0, 4));
    body.extend_from_slice(audio);
    let mut out = b"FORM".to_vec();
    out.extend_from_slice(&be(body.len() as u32, 4));
    out.extend_from_slice(&body);
    out
}
fn flac(title: &str, frames: &[u8]) -> Vec<u8> {
    // STREAMINFO: 48000 Hz, 2 channels, 16 bits, 96000 samples (2 seconds).
    let mut info = vec![0u8; 34];
    info[10] = 0x0b;
    info[11] = 0xb8;
    info[12] = 0x00 | (1 << 1) | 0;
    info[13] = 0xf0;
    info[14..18].copy_from_slice(&be(96000, 4));
    let comment = format!("TITLE={title}");
    let mut vorbis = le(6, 4);
    vorbis.extend_from_slice(b"Oscair");
    vorbis.extend_from_slice(&le(1, 4));
    vorbis.extend_from_slice(&le(comment.len() as u32, 4));
    vorbis.extend_from_slice(comment.as_bytes());
    let mut out = b"fLaC".to_vec();
    out.push(0);
    out.extend_from_slice(&be(34, 3));
    out.extend_from_slice(&info);
    out.push(0x84);
    out.extend_from_slice(&be(vorbis.len() as u32, 3));
    out.extend_from_slice(&vorbis);
    out.extend_from_slice(frames);
    out
}
fn mp3(title: &str, frames: &[u8], v1: bool) -> Vec<u8> {
    let text = [3u8].iter().copied().chain(title.bytes()).collect::<Vec<u8>>();
    let mut frame = b"TIT2".to_vec();
    frame.extend_from_slice(&be(text.len() as u32, 4));
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(&text);
    let mut out = b"ID3\x03\x00\x00".to_vec();
    out.extend_from_slice(&be(frame.len() as u32, 4));
    out.extend_from_slice(&frame);
    out.extend_from_slice(frames);
    if v1 {
        out.extend_from_slice(b"TAG");
        let mut field = title.as_bytes().to_vec();
        field.resize(30, 0);
        out.extend_from_slice(&field);
        out.extend_from_slice(&[0u8; 95]);
    }
    out
}

/// A directory of our own, removed at the end.
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Scratch {
        let path = std::env::temp_dir().join(format!("oscairn-extract-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("the scratch directory");
        Scratch(path)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("the parent directory");
        }
        std::fs::write(&path, bytes).expect("the file");
        path
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every file under `root`, with its length and modified time.
fn tree(root: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let (size, modified) = std::fs::metadata(&path)
                    .map(|m| (m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)))
                    .unwrap_or((0, std::time::UNIX_EPOCH));
                out.push((path, size, modified));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn the_rust_port_answers_what_the_cpp_does() {
    let scratch = Scratch::new();
    let audio = vec![0x11u8; 4000];
    let other = vec![0x22u8; 4000];
    let frames = [b"\xff\xfb\x90\x00".to_vec(), audio.clone()].concat();

    // Every fixture the C++ tests use.
    let fixtures: Vec<(&str, Vec<u8>)> = vec![
        ("a/one.wav", wav("One", &audio)),
        ("a/two.wav", wav("Second title", &audio)),
        ("a/three.wav", wav("One", &other)),
        ("a/one.aiff", aiff("One", &audio)),
        ("a/two.aiff", aiff("Two", &audio)),
        ("a/one.flac", flac("One", &audio)),
        ("a/two.flac", flac("A longer title", &audio)),
        ("a/one.mp3", mp3("One", &frames, false)),
        ("a/two.mp3", mp3("Two titles", &frames, true)),
        ("a/noise.wav", vec![0x7fu8; 100]),
        ("a/empty.wav", Vec::new()),
        ("a/short.wav", b"RIFF".to_vec()),
    ];
    for (name, bytes) in &fixtures {
        compare(&scratch.file(name, bytes));
    }

    // Generated hostile files: a fixed seed, so a failure is repeatable.
    let mut state = 0x243f6a8885a308d3u64;
    let mut next = move || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };
    let bases: Vec<Vec<u8>> = fixtures.iter().map(|(_, b)| b.clone()).collect();
    let mut hostile = 0;
    for (index, base) in bases.iter().enumerate() {
        // Every truncation of the small ones, and a spread of the larger ones.
        let step = if base.len() <= 600 { 1 } else { 97 };
        for at in (0..base.len()).step_by(step) {
            let path = scratch.file(&format!("h/{index}-{at}.bin"), &base[..at]);
            compare(&path);
            hostile += 1;
        }
        // A byte changed, a chunk length overwritten, a chunk doubled, a chunk emptied.
        for _ in 0..24 {
            let mut changed = base.clone();
            if changed.is_empty() {
                continue;
            }
            let at = (next() as usize) % changed.len();
            changed[at] = next() as u8;
            let path = scratch.file(&format!("h/{index}-x{at}.bin"), &changed);
            compare(&path);
            hostile += 1;
        }
        for (at, value) in [(4usize, 0xffffffffu32), (4, 0x7fffffff), (8, 0x00ffffff), (12, 0xfffffff0)] {
            if base.len() >= at + 4 {
                let mut changed = base.clone();
                changed[at..at + 4].copy_from_slice(&le(value, 4));
                let path = scratch.file(&format!("h/{index}-l{at}-{value}.bin"), &changed);
                compare(&path);
                hostile += 1;
            }
        }
        let doubled = [base.clone(), base.clone()].concat();
        compare(&scratch.file(&format!("h/{index}-double.bin"), &doubled));
        hostile += 1;
        let zeroed = [base.clone(), Vec::new(), base.clone()].concat();
        compare(&scratch.file(&format!("h/{index}-zero.bin"), &zeroed));
        hostile += 1;
    }
    assert!(hostile >= 200, "only {hostile} hostile files were generated");

    // A LIST chunk at the C++'s 1 MiB limit, one just over it and one just under it, each with an
    // INAM inside: the limit decides whether the title is read.
    for size in [1usize << 20, (1 << 20) + 1, (1 << 20) - 1] {
        let mut info = b"INFOINAM".to_vec();
        info.extend_from_slice(&le(4, 4));
        info.extend_from_slice(b"Name");
        info.resize(size, b'x');
        let mut body = b"WAVEfmt ".to_vec();
        body.extend_from_slice(&le(16, 4));
        body.extend_from_slice(&le(1, 2));
        body.extend_from_slice(&le(1, 2));
        body.extend_from_slice(&le(44100, 4));
        body.extend_from_slice(&le(44100 * 4, 4));
        body.extend_from_slice(&le(4, 2));
        body.extend_from_slice(&le(16, 2));
        body.extend_from_slice(b"LIST");
        body.extend_from_slice(&le(info.len() as u32, 4));
        body.extend_from_slice(&info);
        body.extend_from_slice(b"data");
        body.extend_from_slice(&le(4, 4));
        body.extend_from_slice(&[1, 2, 3, 4]);
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&le(body.len() as u32, 4));
        out.extend_from_slice(&body);
        compare(&scratch.file(&format!("h/list-{size}.wav"), &out));
        hostile += 1;
    }
    // Text at the C++'s 256-byte limit (extract.cpp:92), and one byte over it.
    for len in [256usize, 257, 300] {
        let title = "a".repeat(len);
        compare(&scratch.file(&format!("h/title-{len}.wav"), &wav(&title, &audio)));
        hostile += 1;
    }
    assert!(hostile >= 200, "only {hostile} hostile files were generated");

    // An extractor it does not have: both refuse.
    let path = scratch.file("a/one.wav", &wav("One", &audio));
    assert!(extract("nope", &path).is_err(), "the Rust refuses an extractor it does not have");
    let out = Command::new(&*ORACLE)
        .args(["--extract", "nope"])
        .arg(&path)
        .output()
        .expect("runs the oracle");
    assert!(!out.status.success(), "the C++ refuses an extractor it does not have");

    // Nothing is written: the extractor reads, so the folder is as it was.
    let before = tree(&scratch.0);
    compare(&path);
    assert_eq!(before, tree(&scratch.0), "the extractor wrote something");
}