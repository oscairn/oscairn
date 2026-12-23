// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The panel reader's Rust port against the C++ (devices/roland-fantom0/src/panel_reader.cpp):
// the same messages, map changes, malformed streams and socket lifecycle through both, every
// event field, log line and count compared. The C++ side is tests/panel_reader_oracle.cpp, built
// here once with the system C++ compiler; nothing touches a device.
//
// The shipped map (panels/fantom-07.json) is the map both read. The reader differential keeps
// at most ten unknown messages so every one is logged without the rate limit's suffix, and its
// only same-direction encoder turns are two back-to-back messages in one write, read in
// microseconds by both readers (well inside kTurnFastGap), so the real steady clock cannot make
// the two differ.

use oscairn_fantom_link::{Action, InputKind, Kind, PanelEvent, PanelMap, PanelReader, StreamStats};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered on this system (tests/recorded/panel_reader-macos.txt or -linux.txt, core/test-support/recorded.rs); it is built and asked only
/// with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(if cfg!(target_os = "macos") {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/panel_reader-macos.txt")
} else {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/panel_reader-linux.txt")
});

/// The oracle, built once: the C++ PanelReader reading a pipe or serving a stand-in holder.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("../tests/panel_reader_oracle.cpp");
    let reader = manifest.join("../src/panel_reader.cpp");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("panel-reader-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let mut build = Command::new(cxx);
    build.args(["-std=c++20", "-O0", "-pthread"]);
    for include in [
        "../include",
        "../../../core/control/include",
        "../../../core/engine/include",
        "../../../core/plugin-host/include",
        "../../../core/clap-host/third_party/clap/include",
        "../../../core/clap-ext/include",
        "../../../core/control/src",
    ] {
        build.arg("-I").arg(manifest.join(include));
    }
    build.arg("-isystem").arg(manifest.join("../../../core/control/third_party"));
    let built = build.arg(&source).arg(&reader).arg("-o").arg(&out).output().expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

fn map_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../panels/fantom-07.json")
}

fn shipped_map() -> PanelMap {
    let text = std::fs::read_to_string(map_path()).expect("reads the shipped map");
    PanelMap::parse(&text).expect("parses the shipped map")
}

fn shipped_json() -> String {
    std::fs::read_to_string(map_path()).expect("reads the shipped map")
}

/// The custom map used for a mid-stream map replacement: the shipped layout, a different
/// analogDeadband, and names and navigation that differ from the shipped map (upper-case text
/// included, so the exact control bytes are compared, not a case-folded match).
fn custom_map_json() -> String {
    r#"{"format":"oscairn.panel-map","version":1,"protocol":"roland-i2c-slave",
        "layout":{"kind":{"bytes":[0],"mask":31},"kinds":{"encoder":3,"analog":4,"switchOn":2,"switchOff":1},
                  "id":{"parts":[{"byte":2,"bits":3},{"byte":1,"bits":7}]},
                  "analogId":{"parts":[{"byte":2,"bits":2},{"byte":1,"bits":7}]},
                  "value":{"parts":[{"byte":2,"shift":2,"bits":5},{"byte":3,"bits":7}]},
                  "delta":{"parts":[{"byte":2,"shift":3,"bits":4},{"byte":3,"bits":4}],"signed":true},
                  "analogMax":1023,"encoderStep":0.007874,"analogDeadband":2},
        "controls":[{"kind":"analog","id":9,"control":"Fader:UPPER","max":127},
                    {"kind":"encoder","id":6,"control":"DIAL","navigate":{"action":"move","pane":2}},
                    {"kind":"switch","id":62,"control":"ENTER","navigate":{"action":"confirm"}}]}"#
        .to_string()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn kind_int(k: Kind) -> i32 {
    match k {
        Kind::Unknown => 0,
        Kind::Encoder => 1,
        Kind::Analog => 2,
        Kind::SwitchOn => 3,
        Kind::SwitchOff => 4,
    }
}

fn input_int(k: InputKind) -> i32 {
    match k {
        InputKind::Absolute => 0,
        InputKind::Relative => 1,
        InputKind::Switch => 2,
    }
}

fn action_int(a: Action) -> i32 {
    match a {
        Action::Move => 0,
        Action::Confirm => 1,
        Action::Cancel => 2,
        Action::Step => 3,
    }
}

fn event_line(e: &PanelEvent) -> String {
    let (flag, action, pane, steps) = match &e.navigation {
        Some(n) => (1, action_int(n.action), n.pane, n.steps),
        None => (0, 0, 0, 0),
    };
    format!(
        "event {:02x}{:02x}{:02x}{:02x} {} {} {} {} {:016x} {} {} {} {} {} {}\n",
        e.raw[0],
        e.raw[1],
        e.raw[2],
        e.raw[3],
        kind_int(e.kind),
        e.id,
        e.value,
        input_int(e.input.kind),
        e.input.value.to_bits(),
        i32::from(e.chatter),
        flag,
        action,
        pane,
        steps,
        hex(e.control.as_bytes())
    )
}

fn result_text(events: &[PanelEvent], logs: &[String], stats: StreamStats) -> String {
    let mut out = String::new();
    for e in events {
        out.push_str(&event_line(e));
    }
    for line in logs {
        out.push_str(&format!("log {line}\n"));
    }
    out.push_str(&format!("counts {} {} {}\n", stats.messages, stats.skipped, stats.unknown));
    out
}

/// The framing counters the oracle waits on (panel_reader.cpp's PanelReader::bytes framing): a
/// start byte drops a cut-short message (each of its bytes counted skipped); bytes before a start
/// are skipped; four bytes make a message.
#[derive(Default)]
struct Framing {
    have: usize,
    messages: u64,
    skipped: u64,
}

impl Framing {
    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b & 0x80 != 0 {
                self.skipped += self.have as u64;
                self.have = 0;
            } else if self.have == 0 {
                self.skipped += 1;
                continue;
            }
            self.have += 1;
            if self.have == 4 {
                self.have = 0;
                self.messages += 1;
            }
        }
    }
}

enum Step {
    Bytes(Vec<u8>),
    Map(String),
}

/// Build the oracle's stdin records and each step's expected framing targets, together, so the
/// two runs wait at exactly the same points.
fn oracle_records(steps: &[Step]) -> (Vec<u8>, Vec<Option<(u64, u64)>>) {
    let mut records = Vec::new();
    let mut targets = Vec::new();
    let mut framing = Framing::default();
    for step in steps {
        match step {
            Step::Bytes(bytes) => {
                framing.feed(bytes);
                records.push(b'b');
                records.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                records.extend_from_slice(bytes);
                records.extend_from_slice(&framing.messages.to_be_bytes());
                records.extend_from_slice(&framing.skipped.to_be_bytes());
                records.extend_from_slice(&0u64.to_be_bytes());
                targets.push(Some((framing.messages, framing.skipped)));
            }
            Step::Map(json) => {
                assert_eq!(framing.have, 0, "a map change is not made in the middle of a message");
                records.push(b'm');
                records.extend_from_slice(&(json.len() as u32).to_be_bytes());
                records.extend_from_slice(json.as_bytes());
                targets.push(None);
            }
        }
    }
    records.push(b'e');
    records.extend_from_slice(&framing.messages.to_be_bytes());
    records.extend_from_slice(&framing.skipped.to_be_bytes());
    records.extend_from_slice(&0u64.to_be_bytes());
    (records, targets)
}

fn run_oracle(mode: &str, records: &[u8], extra: Option<&str>) -> String {
    CPP.text([mode.as_bytes(), b"\0", map_path().to_string_lossy().as_bytes(), b"\0", extra.unwrap_or("-").as_bytes(), b"\0", records].concat(), || ask_cpp(mode, records, extra))
}

/// What the C++ answers: the oracle, run.
fn ask_cpp(mode: &str, records: &[u8], extra: Option<&str>) -> String {
    let mut command = Command::new(&*ORACLE);
    command.arg(mode).arg(map_path());
    if let Some(extra) = extra {
        command.arg(extra);
    }
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
    let mut stdin = child.stdin.take().expect("the oracle's stdin");
    let input = records.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child.wait_with_output().expect("waits for the oracle");
    writer.join().expect("writes the oracle's stdin").expect("writes the oracle's stdin");
    assert!(out.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
}

fn wait_stats(reader: &PanelReader, messages: u64, skipped: u64) -> bool {
    for _ in 0..5000 {
        let s = reader.stats();
        if s.messages >= messages && s.skipped >= skipped {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

/// Run `steps` through the Rust PanelReader on a socket pair, waiting at the same framing targets
/// as the oracle, and print the same lines from its real stats.
fn rust_reader_result(steps: &[Step], targets: &[Option<(u64, u64)>]) -> String {
    let initial = shipped_map();
    let (reader_stream, mut writer) = UnixStream::pair().expect("a socket pair");
    let events = Arc::new(Mutex::new(Vec::<PanelEvent>::new()));
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink_events = Arc::clone(&events);
    let sink_logs = Arc::clone(&logs);
    let reader = PanelReader::from_fd(
        reader_stream.as_raw_fd(),
        initial,
        move |e| sink_events.lock().unwrap().push(e),
        move |line| sink_logs.lock().unwrap().push(line.to_string()),
    );
    let mut framing = Framing::default();
    for (step, target) in steps.iter().zip(targets) {
        match step {
            Step::Bytes(bytes) => {
                framing.feed(bytes);
                writer.write_all(bytes).expect("writes the socket");
                let (messages, skipped) = target.expect("a byte step has a framing target");
                assert!(wait_stats(&reader, messages, skipped), "the Rust reader did not reach its counts {messages}/{skipped}");
            }
            Step::Map(json) => {
                assert_eq!(framing.have, 0, "a map change is not made in the middle of a message");
                reader.set_map(PanelMap::parse(json).expect("parses the step's map"));
            }
        }
    }
    let final_target = targets.iter().rev().find_map(|t| *t).unwrap_or((0, 0));
    assert!(wait_stats(&reader, final_target.0, final_target.1), "the Rust reader did not reach its final counts");
    // The sink and log run just after the counts increment; give the last message time to land.
    std::thread::sleep(Duration::from_millis(50));
    let stats = reader.stats();
    drop(writer);
    drop(reader);
    let events = events.lock().unwrap();
    let logs = logs.lock().unwrap();
    result_text(&events, &logs, stats)
}

fn compare(name: &str, rust: &str, cpp: &str) {
    if rust == cpp {
        return;
    }
    let rust_lines: Vec<&str> = rust.lines().collect();
    let cpp_lines: Vec<&str> = cpp.lines().collect();
    for (i, (r, c)) in rust_lines.iter().zip(cpp_lines.iter()).enumerate() {
        if r != c {
            panic!("{name}: line {} differs\nrust: {r}\ncpp:  {c}", i + 1);
        }
    }
    panic!(
        "{name}: outputs differ in length: rust {} lines, cpp {} lines\nrust tail: {:?}\ncpp tail: {:?}",
        rust_lines.len(),
        cpp_lines.len(),
        rust_lines.last(),
        cpp_lines.last()
    );
}
/// Set a field's bits in `message` (panel_reader.h's `PanelMap::Field`), the `parts` form the
/// shipped and custom maps use.
fn set_field(field: &oscairn_fantom_link::Field, message: &mut [u8; 4], value: i64) {
    if field.parts.is_empty() {
        return;
    }
    let width: u32 = field.parts.iter().map(|p| u32::from(p.bits)).sum();
    let mask: u64 = if width >= 64 { u64::MAX } else { (1u64 << width) - 1 };
    let v = (value as u64) & mask;
    let mut shift = width;
    for p in &field.parts {
        shift -= u32::from(p.bits);
        let part = ((v >> shift) & ((1u64 << p.bits) - 1)) as u8;
        let byte = &mut message[p.byte as usize];
        *byte = (*byte & !(((1u8 << p.bits) - 1) << p.shift)) | (part << p.shift);
    }
}

/// A message of `kind`, `id` and `value`, built from the map's own fields.
fn message(map: &PanelMap, kind: Kind, id: u32, value: i64) -> [u8; 4] {
    let mut m = [0u8; 4];
    let code = map.kinds[match kind {
        Kind::Encoder => 0,
        Kind::Analog => 1,
        Kind::SwitchOn => 2,
        Kind::SwitchOff => 3,
        Kind::Unknown => 0,
    }];
    m[0] = 0x80 | (code as u8 & 0x1F);
    let own = kind == Kind::Analog && !(map.analog_id.bytes.is_empty() && map.analog_id.parts.is_empty());
    set_field(if own { &map.analog_id } else { &map.id }, &mut m, i64::from(id));
    if kind == Kind::Encoder {
        set_field(&map.delta, &mut m, value);
    } else {
        set_field(&map.value, &mut m, value);
    }
    m
}

/// Every mapped control's kind at its value edges, with alternating encoder directions so no
/// same-direction turn can depend on the wall clock.
fn sample_control_messages(map: &PanelMap) -> Vec<[u8; 4]> {
    let mut messages = Vec::new();
    for c in &map.controls {
        if !c.mapped || c.kind == Kind::Unknown {
            continue;
        }
        match c.kind {
            Kind::Analog => {
                let max = if c.max > 0 { c.max } else { map.analog_max };
                for v in [0, 1, max / 2, (max - 1).max(0), max] {
                    messages.push(message(map, Kind::Analog, c.id, v));
                }
            }
            Kind::Encoder => {
                for d in [-8, 1, -1, 7] {
                    messages.push(message(map, Kind::Encoder, c.id, d));
                }
            }
            _ => {
                messages.push(message(map, Kind::SwitchOn, c.id, 0));
                messages.push(message(map, Kind::SwitchOff, c.id, 0));
            }
        }
    }
    messages
}

fn push_message_chunks(steps: &mut Vec<Step>, messages: &[[u8; 4]], per_chunk: usize) {
    for chunk in messages.chunks(per_chunk) {
        let mut bytes = Vec::with_capacity(chunk.len() * 4);
        for m in chunk {
            bytes.extend_from_slice(m);
        }
        steps.push(Step::Bytes(bytes));
    }
}

fn build_reader_steps() -> Vec<Step> {
    let map = shipped_map();
    let mut steps = Vec::new();

    // An empty write is a no-op.
    steps.push(Step::Bytes(Vec::new()));

    // Analog deadband and its ends: fader 1's values, then a 0-to-1023 axis at both ends.
    let mut deadband = Vec::new();
    for v in [500, 501, 500, 502, 503, 504, 0, 1, 127, 126, 127] {
        deadband.extend_from_slice(&message(&map, Kind::Analog, 9, v));
    }
    for v in [0, 1, 1022, 1023, 512, 513, 514] {
        deadband.extend_from_slice(&message(&map, Kind::Analog, 7, v));
    }
    for v in [0, 1, 1022, 1023] {
        deadband.extend_from_slice(&message(&map, Kind::Analog, 6, v));
    }
    steps.push(Step::Bytes(deadband));

    // Every mapped control, button, encoder, dial, fader, wheel, lever and pad, at its edges.
    let controls = sample_control_messages(&map);
    assert!(controls.len() > 200, "the shipped map has the panel's controls");
    push_message_chunks(&mut steps, &controls, 16);

    // Two turns of the VALUE dial the same way back to back: opposite to sample_control_messages's
    // last +7 so turn acceleration starts fresh regardless of elapsed time, then fast so two steps.
    let fast = [message(&map, Kind::Encoder, 6, -1), message(&map, Kind::Encoder, 6, -1)];
    let mut fast_bytes = Vec::new();
    for m in fast {
        fast_bytes.extend_from_slice(&m);
    }
    steps.push(Step::Bytes(fast_bytes));

    // Garbage, a message cut short by a new start, and a message cut across writes.
    steps.push(Step::Bytes(vec![0x01, 0x02, 0x7f]));
    steps.push(Step::Bytes(vec![0x84, 0x09]));
    steps.push(Step::Bytes(vec![0x84, 0x09, 0x00, 0x7d]));
    steps.push(Step::Bytes(vec![0x00, 0x7f, 0x84, 0x09, 0x00, 0x64]));
    for b in message(&map, Kind::Analog, 9, 300) {
        steps.push(Step::Bytes(vec![b]));
    }

    // Unknown kinds and IDs: four in all, each logged once.
    steps.push(Step::Bytes(vec![0x85, 0x00, 0x00, 0x00]));
    steps.push(Step::Bytes(message(&map, Kind::Analog, 120, 500).to_vec()));
    steps.push(Step::Bytes(message(&map, Kind::Encoder, 120, 1).to_vec()));
    steps.push(Step::Bytes(message(&map, Kind::SwitchOn, 125, 0).to_vec()));

    // Replace the map mid-stream: new names, deadband, navigation and kinds, then back again.
    let custom_json = custom_map_json();
    let custom = PanelMap::parse(&custom_json).expect("parses the custom map");
    steps.push(Step::Map(custom_json));
    let mut custom_messages = Vec::new();
    for v in [500, 501, 502, 503] {
        custom_messages.extend_from_slice(&message(&custom, Kind::Analog, 9, v));
    }
    custom_messages.extend_from_slice(&message(&custom, Kind::Encoder, 6, 1));
    custom_messages.extend_from_slice(&message(&custom, Kind::Encoder, 6, -1));
    custom_messages.extend_from_slice(&message(&custom, Kind::SwitchOn, 62, 0));
    custom_messages.extend_from_slice(&message(&custom, Kind::SwitchOff, 62, 0));
    custom_messages.extend_from_slice(&message(&custom, Kind::Analog, 50, 100));
    steps.push(Step::Bytes(custom_messages));
    steps.push(Step::Map(shipped_json()));
    let mut back = Vec::new();
    for v in [300, 301, 127] {
        back.extend_from_slice(&message(&map, Kind::Analog, 9, v));
    }
    back.extend_from_slice(&message(&map, Kind::SwitchOn, 62, 0));
    back.extend_from_slice(&message(&map, Kind::SwitchOff, 62, 0));
    steps.push(Step::Bytes(back));

    // Trailing partial bytes: read but not a message.
    steps.push(Step::Bytes(vec![0x84, 0x09]));

    steps
}

#[test]
fn the_panel_reader_reads_the_same_streams_as_the_cpp() {
    let steps = build_reader_steps();
    let (records, targets) = oracle_records(&steps);
    let cpp = run_oracle("reader", &records, None);
    let rust = rust_reader_result(&steps, &targets);
    compare("reader", &rust, &cpp);
    assert!(cpp.lines().filter(|l| l.starts_with("event ")).count() > 200, "the streams decoded the panel's controls");
    assert!(cpp.lines().any(|l| l.starts_with("log unknown message ")), "the unknown messages were logged");
    assert!(cpp.contains("counts "), "the oracle printed the counts");
}

#[test]
fn an_empty_stream_has_no_events_or_counts() {
    let steps: Vec<Step> = Vec::new();
    let (records, targets) = oracle_records(&steps);
    let cpp = run_oracle("reader", &records, None);
    let rust = rust_reader_result(&steps, &targets);
    compare("empty", &rust, &cpp);
    assert_eq!(rust, "counts 0 0 0\n");
}

fn analog(id: i32, value: i32) -> [u8; 4] {
    [0x80 | 4, (id & 0x7F) as u8, (((value >> 7) << 2) | (id >> 7)) as u8, (value & 0x7F) as u8]
}

fn count_log(logs: &[String], needle: &str) -> usize {
    logs.iter().filter(|l| l.contains(needle)).count()
}

fn wait_log(logs: &Arc<Mutex<Vec<String>>>, pred: impl Fn(&[String]) -> bool) -> bool {
    for _ in 0..5000 {
        {
            let guard = logs.lock().unwrap();
            if pred(&guard) {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

fn wait_events(events: &Arc<Mutex<Vec<PanelEvent>>>, n: usize) -> bool {
    for _ in 0..5000 {
        if events.lock().unwrap().len() >= n {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

#[test]
fn the_panel_reader_reattaches_and_resets_like_the_cpp() {
    let path = recorded::folder("panel-reader-lifecycle");
    let path_text = path.to_str().expect("the temporary path is UTF-8").to_string();
    let _ = std::fs::remove_file(&path);

    // The C++ oracle runs the same scenario on the same path first.
    let cpp = run_oracle("lifecycle", &[], Some(&path_text));

    let map = shipped_map();
    let events = Arc::new(Mutex::new(Vec::<PanelEvent>::new()));
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink_events = Arc::clone(&events);
    let sink_logs = Arc::clone(&logs);
    let reader = PanelReader::from_socket(
        path_text.clone(),
        map,
        move |e| sink_events.lock().unwrap().push(e),
        move |line| sink_logs.lock().unwrap().push(line.to_string()),
        None,
    );

    // 1. No holder: said once, then tries again each second.
    assert!(wait_log(&logs, |l| count_log(l, "no panel holder at ") == 1), "the reader reports no holder once");
    // 2. A holder appears; the reader attaches after its pause and says so.
    let listener = UnixListener::bind(&path).expect("binds the stand-in holder");
    let (mut c1, _) = listener.accept().expect("accepts the reader");
    assert!(wait_log(&logs, |l| count_log(l, "attached to the panel holder at ") == 1), "the reader reports its attach");
    // 3. One message held: the connection is then held.
    c1.write_all(&analog(9, 500)).expect("writes the first message");
    assert!(wait_events(&events, 1), "the first message arrives");
    // 4. A message cut short by the connection ending; the partial bytes are dropped.
    c1.write_all(&[0x84, 0x09]).expect("writes the partial message");
    drop(c1);
    assert!(wait_log(&logs, |l| count_log(l, "ended; attaching again") == 1), "the reader reports the end");
    // 5. A second connection sends a complete message: the old partial bytes are not joined to it.
    let (mut c2, _) = listener.accept().expect("accepts the reader's reattach");
    assert!(wait_log(&logs, |l| count_log(l, "attached to the panel holder at ") == 2), "the reader reports its second attach");
    c2.write_all(&analog(9, 200)).expect("writes the second message");
    assert!(wait_events(&events, 2), "the second message arrives");
    // 6. The holder ends the connection.
    drop(c2);
    assert!(wait_log(&logs, |l| count_log(l, "ended; attaching again") == 2), "the reader reports the second end");
    // 7. A holder that turns the reader away at once: said once.
    let (c3, _) = listener.accept().expect("accepts the reader's third attach");
    drop(c3);
    assert!(wait_log(&logs, |l| count_log(l, "at once") == 1), "the reader reports being turned away once");
    // 8. Kept on the next try, a message says it attached, once.
    let (mut c4, _) = listener.accept().expect("accepts the reader's fourth attach");
    c4.write_all(&analog(9, 100)).expect("writes the third message");
    assert!(wait_events(&events, 3), "the third message arrives");
    assert!(wait_log(&logs, |l| count_log(l, "attached to the panel holder at ") == 4), "the reader reports its fourth attach");
    let stats = reader.stats();
    // Stop while the connection is open: its end is not seen.
    drop(reader);
    drop(c4);
    drop(listener);
    let _ = std::fs::remove_file(&path);

    let rust = result_text(&events.lock().unwrap(), &logs.lock().unwrap(), stats);
    compare("lifecycle", &rust, &cpp);
    let events_guard = events.lock().unwrap();
    assert_eq!(events_guard.len(), 3, "three messages across the reattaches");
    assert_eq!(events_guard.iter().map(|e| e.value).collect::<Vec<_>>(), vec![500, 200, 100]);
    assert!(events_guard.iter().all(|e| e.control == "fader:1" && e.kind == Kind::Analog), "the reattached messages decode as fader:1");
    assert_eq!(stats.messages, 3);
    assert_eq!(stats.skipped, 0);
    assert_eq!(stats.unknown, 0);
    let logs_guard = logs.lock().unwrap();
    assert_eq!(count_log(&logs_guard, "no panel holder at "), 1);
    assert_eq!(count_log(&logs_guard, "attached to the panel holder at "), 4);
    assert_eq!(count_log(&logs_guard, "ended; attaching again"), 2);
    assert_eq!(count_log(&logs_guard, "at once"), 1);
}
