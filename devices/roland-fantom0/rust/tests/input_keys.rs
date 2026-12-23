// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The gpio keys' Rust port against the C++ (devices/roland-fantom0/src/InputKeys.cpp): the same byte
// stream through both, every control played compared at full precision. The C++ side is
// tests/input_keys_oracle.cpp, built here once with the system C++ compiler; nothing touches a
// device.
//
// The stream is records of a 4-byte big-endian length and that many bytes, as the other oracles
// read. Each stream is fed in chunks (a chunk that splits a record is the case the reader must
// join), and the C++ and Rust outputs are compared line by line: "control kind value" with the
// value at full precision, then "end".
use oscairn_fantom_link::{ControlInput, InputKeys, InputKind, KeyReader, KEY_EVENT_SIZE as EVENT_SIZE};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered on this system (tests/recorded/input_keys-macos.txt or -linux.txt, core/test-support/recorded.rs); it is built and asked only
/// with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(if cfg!(target_os = "macos") {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/input_keys-macos.txt")
} else {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/input_keys-linux.txt")
});

/// The oracle, built once: the C++ InputKeys as a program reading records from stdin.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("../tests/input_keys_oracle.cpp");
    let keys = manifest.join("../src/InputKeys.cpp");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("input-keys-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let mut build = Command::new(cxx);
    build.args(["-std=c++20", "-O0", "-pthread"]);
    // InputKeys.h's own include, then the control, engine, plugin-host and clap headers it reaches
    // (the same set the build gives InputKeys.cpp).
    for include in ["../src", "../../../core/control/include", "../../../core/engine/include", "../../../core/plugin-host/include", "../../../core/clap-host/third_party/clap/include", "../../../core/clap-ext/include"] {
        build.arg("-I").arg(manifest.join(include));
    }
    // InputKeys.cpp is Linux-only (<linux/input.h>); off Linux a minimal ABI stand-in is used, so the
    // oracle builds and runs where the test runs. On Linux the system header is used.
    if !cfg!(target_os = "linux") {
        build.arg("-I").arg(manifest.join("../tests/keys_shim"));
    }
    let built = build.arg(&source).arg(&keys).arg("-o").arg(&out).output().expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

/// The oracle's output for `input` on stdin, fed in chunks of `chunk` bytes.
fn run(input: &[u8], chunk: usize) -> String {
    CPP.text([chunk.to_string().as_bytes(), b"\0", input].concat(), || ask_cpp(input, chunk))
}

/// What the C++ answers: the oracle, run.
fn ask_cpp(input: &[u8], chunk: usize) -> String {
    let mut child = Command::new(&*ORACLE).arg(chunk.to_string()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
    // Written on its own thread: a large input's records fill the oracle's output pipe while it is still being written.
    let mut stdin = child.stdin.take().expect("the oracle's stdin");
    let input = input.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child.wait_with_output().expect("waits for the oracle");
    writer.join().expect("writes the oracle's stdin").expect("writes the oracle's stdin");
    assert!(out.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
}

/// A record of `stream` for the oracle: a 4-byte big-endian length and the bytes.
fn record(stream: &[u8]) -> Vec<u8> {
    let mut out = (stream.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(stream);
    out
}

/// The same map the C++ test uses (tests/input_keys_test.cpp): 157 write, 139 menu, 152 tempo.
fn keys() -> BTreeMap<u16, String> {
    [(157u16, "write".to_string()), (139, "menu".to_string()), (152, "tempo".to_string())].into_iter().collect()
}

/// One `input_event` record as evdev gives it: a 16-byte timeval (zero), then type, code and value
/// little-endian, 24 bytes (InputKeys.cpp's `input_event`; `sizeof` is 24 on the unit).
fn event(kind: u16, code: u16, value: i32) -> Vec<u8> {
    let mut out = vec![0u8; 16];
    out.extend_from_slice(&kind.to_ne_bytes());
    out.extend_from_slice(&code.to_ne_bytes());
    out.extend_from_slice(&value.to_ne_bytes());
    assert_eq!(out.len(), EVENT_SIZE);
    out
}

/// The same records through both, `chunk` bytes at a time, compared line by line.
fn differential(name: &str, streams: &[Vec<u8>], chunk: usize) -> usize {
    let mut input = Vec::new();
    for stream in streams {
        input.extend_from_slice(&record(stream));
    }
    let expected = run(&input, chunk);
    // The Rust side, printed to a buffer the same way the oracle's lines are.
    let mut want = String::new();
    let mut played = 0;
    for stream in streams {
        let mut reader = KeyReader::new(keys(), |control: &str, in_: ControlInput| {
            played += 1;
            let kind = match in_.kind {
                InputKind::Switch => "Switch",
                InputKind::Absolute => "Absolute",
                InputKind::Relative => "Relative",
            };
            want.push_str(&format!("{control} {kind} {}\n", in_.value));
        });
        for at in (0..stream.len()).step_by(chunk.max(1)) {
            reader.feed(&stream[at..(at + chunk).min(stream.len())]);
        }
        want.push_str("end\n");
    }
    assert!(expected == want, "{name} (chunk {chunk}):\n--- C++\n{expected}\n--- Rust\n{want}");
    played
}

/// The C++ test's cases (tests/input_keys_test.cpp): MENU pressed, repeated and let go; a key with
/// no function and a scan code passed over; TEMPO split across two reads; TEMPO let go and WRITE
/// pressed and let go. Plus the edges: an empty stream, a burst, out-of-range values, garbage.
#[test]
fn the_keys_play_the_same_controls_as_the_cpp() {
    let syn = event(0, 0, 0); // EV_SYN, SYN_REPORT
    // More records than the C++'s 16-event buffer, then a tail cut short.
    let mut burst = Vec::new();
    for i in 0..40 {
        burst.extend_from_slice(&event(1, [139u16, 152, 157][i % 3], (i % 2) as i32));
    }
    burst.extend_from_slice(&[0u8; EVENT_SIZE - 1]);
    let streams: Vec<Vec<u8>> = vec![
        // The C++ test's own sequence.
        [&event(1, 139, 1)[..], &syn, &event(1, 139, 2), &syn, &event(1, 139, 0), &syn].concat(),
        [&event(1, 30, 1)[..], &syn, &event(4, 4, 139)].concat(), // a key with no function, a scan code
        [&syn[..], &event(1, 152, 0), &event(1, 157, 1), &event(1, 157, 0), &syn].concat(),
        vec![], // empty
        // Press, repeat and release pairs for every mapped key.
        [&event(1, 157, 1)[..], &event(1, 157, 2), &event(1, 157, 0), &event(1, 139, 1), &event(1, 139, 2), &event(1, 139, 0), &event(1, 152, 1), &event(1, 152, 2), &event(1, 152, 0)].concat(),
        // A value above 1 is passed over; a negative value is not (the C++ only rejects value > 1).
        [&event(1, 139, 3)[..], &event(1, 139, -1), &event(1, 152, i32::MIN)].concat(),
        // Non-key event types and unmapped codes at record boundaries.
        [&event(0, 139, 1)[..], &event(4, 139, 1), &event(1, 0, 1), &event(1, 65535, 0)].concat(),
        // Truncated records: a partial record at the end is dropped; a whole one before it plays.
        vec![0u8; EVENT_SIZE - 1],
        [&event(1, 139, 1)[..], &[0u8; EVENT_SIZE - 1][..]].concat(),
        // A burst longer than the C++'s 16-event buffer, with a tail cut short.
        burst,
    ];
    for chunk in [1usize, 10, EVENT_SIZE, 4096] {
        assert!(differential("the C++ test's cases", &streams, chunk) > 0);
    }
}

/// At least 200 generated hostile inputs: garbage bytes, truncated messages, out-of-range values,
/// bursts. Fed in awkward chunks so records are split and joined. Well-formed records are placed on
/// record boundaries so mapped presses and releases reach the play callback among the garbage.
#[test]
fn hostile_streams_play_the_same_as_the_cpp() {
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut streams: Vec<Vec<u8>> = Vec::new();
    for _ in 0..200 {
        let len = (next() % 200) as usize;
        let mut stream = vec![0u8; len];
        for b in &mut stream {
            *b = (next() & 0xFF) as u8;
        }
        // Half the streams carry a well-formed key record on a record boundary, so the filter and
        // map are exercised among the garbage.
        if next() & 1 == 0 {
            let code = (next() % 200) as u16; // mostly unmapped, sometimes 139/152/157
            let code = if next() % 3 == 0 { [139u16, 152, 157][(next() % 3) as usize] } else { code };
            let value = (next() % 4) as i32; // 0, 1, 2 (autorepeat), 3 (out of range)
            let e = event(1, code, value);
            let at = ((next() as usize) % (len / EVENT_SIZE + 1)) * EVENT_SIZE;
            stream.splice(at..at, e);
        }
        streams.push(stream);
    }
    let mut played = 0;
    for chunk in [1usize, 7, EVENT_SIZE - 1, EVENT_SIZE, EVENT_SIZE + 1, 4096] {
        played += differential("hostile", &streams, chunk);
    }
    assert!(played > 0, "the hostile streams never reached a mapped key press or release");
}

/// The reader's thread (`InputKeys`) on a pipe: the C++'s controls, chunks and all, until the pipe ends.
#[test]
fn the_thread_plays_a_pipe_as_the_cpp_does() {
    let mut stream = Vec::new();
    for i in 0..40 {
        stream.extend_from_slice(&event(1, [139u16, 152, 157, 30][i % 4], (i % 3) as i32));
    }
    stream.extend_from_slice(&[1; EVENT_SIZE - 1]); // cut short
    for chunk in [7, 4096] {
        let expected = run(&record(&stream), chunk);
        let (reader, mut writer) = std::io::pipe().expect("a pipe");
        let (send, heard) = std::sync::mpsc::channel();
        let keys = InputKeys::from_file(std::os::fd::OwnedFd::from(reader).into(), keys(), move |control: &str, input: ControlInput| {
            send.send(format!("{control} {:?} {}\n", input.kind, input.value)).expect("the test listens");
        });
        for part in stream.chunks(chunk) {
            writer.write_all(part).expect("writes the pipe");
        }
        drop(writer);
        // Ends as the thread does, which lets go of the sender.
        let mut got: String = heard.iter().collect();
        got.push_str("end\n");
        assert_eq!(got, expected, "chunk {chunk}");
        drop(keys);
    }
}

/// Dropped with its pipe still open and nothing coming, the reader stops.
#[test]
fn a_waiting_reader_stops() {
    let (reader, _writer) = std::io::pipe().expect("a pipe");
    let keys = InputKeys::from_file(std::os::fd::OwnedFd::from(reader).into(), keys(), |_: &str, _: ControlInput| {});
    std::thread::sleep(std::time::Duration::from_millis(50));
    let asked = std::time::Instant::now();
    drop(keys);
    assert!(asked.elapsed() < std::time::Duration::from_secs(1));
}

/// A device that is not there is said once while it is looked for each second, as the C++ says it; a
/// file that is no input device is passed over. (No test here has a real input device to find.)
#[test]
fn a_missing_device_is_said_as_the_cpp_says_it() {
    let folder = recorded::folder("input-keys");
    std::fs::create_dir_all(&folder).expect("a folder");
    std::fs::write(folder.join("event0"), "gpio-keys").expect("a file");
    let folder_text = folder.to_str().expect("UTF-8");
    let expected = CPP.text(["find\0".as_bytes(), folder_text.as_bytes()].concat(), || {
        String::from_utf8_lossy(&Command::new(&*ORACLE).args(["find", folder_text]).output().expect("runs the oracle").stdout).into_owned()
    });
    let (send, said) = std::sync::mpsc::channel();
    let log = move |line: &str| send.send(format!("{line}\n")).expect("the test listens");
    let reader = InputKeys::open("gpio-keys", keys(), |_: &str, _: ControlInput| {}, log, folder_text);
    std::thread::sleep(std::time::Duration::from_millis(1300));
    drop(reader);
    std::fs::remove_dir_all(&folder).expect("removes the folder");
    let said: String = said.iter().collect();
    assert_eq!(said, expected);
    assert_eq!(said.lines().count(), 1, "{said}");
}
