// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The extractor (src/extract.rs) answers what the C++ it replaced (core/plugin-host/src/extract.cpp, deleted with #24)
// answered: tests/extract-answers.txt holds the C++'s answer to every input made here, a line each, compared whole.
//
// The inputs are the audio files core/control/tests/extractors.cpp uses and generated hostile ones: every truncation,
// oversized lengths, doubled chunks, tags that run past the end, text that is not UTF-8, and files that are only a
// header. The extractor writes nothing, so the folder the inputs are in is compared before and after.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_package::extract::extract;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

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
    info[12] = 1 << 1;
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

/// A directory of our own, each test's another (they run side by side in one process), removed at the end.
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("oscairn-extract-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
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
                let (size, modified) =
                    std::fs::metadata(&path).map(|m| (m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH))).unwrap_or((0, std::time::UNIX_EPOCH));
                out.push((path, size, modified));
            }
        }
    }
    out.sort();
    out
}

/// Every input, by a name its recorded answer has too.
fn inputs() -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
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
    out.extend(fixtures.iter().map(|(name, bytes)| ((*name).to_owned(), bytes.clone())));

    // Generated hostile files: a fixed seed, so a failure is repeatable.
    let mut state = 0x243f6a8885a308d3u64;
    let mut next = move || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };
    let bases: Vec<Vec<u8>> = fixtures.iter().map(|(_, b)| b.clone()).collect();
    for (index, base) in bases.iter().enumerate() {
        // Every truncation of the small ones, and a spread of the larger ones.
        let step = if base.len() <= 600 { 1 } else { 97 };
        for at in (0..base.len()).step_by(step) {
            out.push((format!("h/{index}-{at}.bin"), base[..at].to_vec()));
        }
        // A byte changed, a chunk length overwritten, a chunk doubled, a chunk emptied.
        for n in 0..24 {
            let mut changed = base.clone();
            if changed.is_empty() {
                continue;
            }
            let at = (next() as usize) % changed.len();
            changed[at] = next() as u8;
            out.push((format!("h/{index}-x{n}-{at}.bin"), changed));
        }
        for (at, value) in [(4usize, 0xffffffffu32), (4, 0x7fffffff), (8, 0x00ffffff), (12, 0xfffffff0)] {
            if base.len() >= at + 4 {
                let mut changed = base.clone();
                changed[at..at + 4].copy_from_slice(&le(value, 4));
                out.push((format!("h/{index}-l{at}-{value}.bin"), changed));
            }
        }
        let doubled = [base.clone(), base.clone()].concat();
        out.push((format!("h/{index}-double.bin"), doubled));
        let zeroed = [base.clone(), Vec::new(), base.clone()].concat();
        out.push((format!("h/{index}-zero.bin"), zeroed));
    }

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
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&le(body.len() as u32, 4));
        file.extend_from_slice(&body);
        out.push((format!("h/list-{size}.wav"), file));
    }
    // Text at the C++'s 256-byte limit, and one byte over it.
    for len in [256usize, 257, 300] {
        let title = "a".repeat(len);
        out.push((format!("h/title-{len}.wav"), wav(&title, &audio)));
    }
    // Audio longer than the buffer it is hashed through, not a multiple of it.
    let long: Vec<u8> = (0..(5usize << 19) + 3).map(|i| (i % 251) as u8).collect();
    out.push(("h/long.wav".to_owned(), wav("Long", &long)));
    // An AIFF's audio starting at its chunk's last byte, at its end, and past it, where the file goes on.
    for offset in [3999u32, 4000, 4001] {
        let mut file = aiff("One", &audio);
        let at = file.windows(4).position(|w| w == b"SSND").unwrap() + 8;
        file[at..at + 4].copy_from_slice(&be(offset, 4));
        file.extend_from_slice(b"xxxxxxxxxxxxxxxx");
        out.push((format!("h/ssnd-{offset}.aiff"), file));
    }
    out
}

/// An answer as one line of the recorded file: its text escaped, or `refused`.
fn line(name: &str, answer: Option<&[u8]>) -> String {
    format!("{name}\t{}", answer.map_or_else(|| "refused".to_owned(), |a| a.escape_ascii().to_string()))
}

#[test]
fn the_extractor_answers_what_the_cpp_did() {
    let scratch = Scratch::new();
    let files: Vec<(String, PathBuf)> = inputs().into_iter().map(|(name, bytes)| (name.clone(), scratch.file(&name, &bytes))).collect();
    let before = tree(&scratch.0);
    let got: Vec<String> = files.iter().map(|(name, path)| line(name, extract("audio", path).ok().as_deref())).collect();
    let want: Vec<&str> = include_str!("extract-answers.txt").lines().collect();
    for (got, want) in got.iter().zip(&want) {
        assert_eq!(got, want, "not the C++'s recorded answer");
    }
    assert_eq!(got.len(), want.len(), "an input without its recorded answer, or an answer without its input");
    assert_eq!(before, tree(&scratch.0), "the extractor wrote something");
    // An extractor it does not have.
    assert!(extract("nope", &scratch.file("one.wav", &wav("One", &[0; 4]))).is_err());
}

/// #875: a take past 4 GiB is RF64, its sizes in the ds64 chunk. The same audio has the same identity and length.
#[test]
fn an_rf64_file_is_read_by_its_64_bit_sizes() {
    let scratch = Scratch::new();
    let audio = [7u8; 400];
    let plain = wav("One", &audio);
    let mut large = b"RF64\xff\xff\xff\xffWAVEds64".to_vec();
    large.extend(le(28, 4));
    for size in [plain.len() as u32 + 28, audio.len() as u32, 100] {
        large.extend(u64::from(size).to_le_bytes());
    }
    large.extend(le(0, 4));
    let sized = [b"data".to_vec(), le(400, 4)].concat();
    let at = plain.windows(8).position(|w| w == sized).unwrap();
    large.extend(&plain[12..at + 4]);
    large.extend([0xff; 4]);
    large.extend(audio);
    large.extend(b"LIST\x04\0\0\0more"); // after the audio, and not of it
    let answer = |name: &str, bytes: &[u8]| extract("audio", &scratch.file(name, bytes)).unwrap();
    assert_eq!(answer("large.wav", &large).escape_ascii().to_string(), answer("plain.wav", &plain).escape_ascii().to_string());
}
