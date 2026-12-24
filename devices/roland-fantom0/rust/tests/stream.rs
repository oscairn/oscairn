// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The panel byte stream's Rust port against the C++ (devices/roland-fantom0/src/panel_reader.cpp's
// PanelReader::bytes): the same map and byte streams through both, every event, log line and count
// compared. The C++ side is tests/panel_stream_oracle.cpp, built here once with the system C++
// compiler; nothing touches a device.
//
// The map is the shipped one (panels/fantom-07.json), read by the C++ PanelMap::parse and printed to
// the Rust test, so the Rust PanelStream uses the parser's real output and not a hand-written map.
//
// The C++ reader's log window and turn acceleration read the real steady clock. The differential
// streams keep the C++ deterministic: at most ten unknown messages (so every one is logged, never the
// "after N not shown" suffix), and an encoder's navigation turns alternate direction, except for one
// stream of two turns the same way, which the C++ reader needs microseconds to read and so takes
// inside its 50 ms kTurnFastGap, as the Rust's zero gap does. The 11th-and-later unknown path and the
// suffix are tested on the Rust alone below, with `now` stepping across a second, following
// panel_reader.cpp's `PanelReader::bytes` (the `logged_`/`hidden_`/`window_` lines).

use oscairn_fantom_link::{Action, Control, Field, Kind, Navigation, PanelEvent, PanelMap, PanelStream, Part, StreamStats};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered (tests/recorded/stream.txt, core/test-support/recorded.rs); it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/stream.txt"));

/// The oracle, built once: the C++ map parser and PanelReader as a program reading the map from a file
/// and a byte stream from stdin.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("../tests/panel_stream_oracle.cpp");
    let reader = manifest.join("../src/panel_reader.cpp"); // PanelMap::parse, decode, PanelReader, TurnAcceleration
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("panel-stream-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let mut build = Command::new(cxx);
    build.args(["-std=c++20", "-O0", "-pthread"]);
    // panel_reader.h's own include, then the control, engine and clap headers it reaches (the same set
    // the build gives panel_reader.cpp), and JsonInput.h's own directory and its json.h.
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

/// The shipped map, which the oracle reads with the C++ parser.
fn map_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../panels/fantom-07.json")
}

/// The oracle's output for `input` on stdin, in `mode`.
fn run(mode: &str, input: &[u8]) -> String {
    CPP.text([mode.as_bytes(), b"\0", map_path().to_string_lossy().as_bytes(), b"\0", input].concat(), || ask_cpp(mode, input))
}

/// What the C++ answers: the oracle, run.
fn ask_cpp(mode: &str, input: &[u8]) -> String {
    let mut child =
        Command::new(&*ORACLE).arg(mode).arg(map_path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
    // Written on its own thread: a large input fills the oracle's output pipe while it is still being written.
    let mut stdin = child.stdin.take().expect("the oracle's stdin");
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        stdin.write_all(&input)
    });
    let out = child.wait_with_output().expect("waits for the oracle");
    writer.join().expect("writes the oracle's stdin").expect("writes the oracle's stdin");
    assert!(out.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
}

/// One field as the oracle prints it: `bytes ...` or `parts ...`, then `sign`.
fn parse_field(line: &str) -> Field {
    let mut f = Field::default();
    let mut tokens = line.split_whitespace();
    match tokens.next().expect("a field's form") {
        "bytes" => {
            while let Some(token) = tokens.next() {
                match token {
                    "bits" => f.bits = tokens.next().expect("bits").parse().expect("bits"),
                    "shift" => f.shift = tokens.next().expect("shift").parse().expect("shift"),
                    "mask" => f.mask = tokens.next().expect("mask").parse().expect("mask"),
                    "sign" => f.sign = tokens.next().expect("sign") == "1",
                    byte => f.bytes.push(byte.parse().expect("a byte index")),
                }
            }
        }
        "parts" => {
            while let Some(token) = tokens.next() {
                if token == "sign" {
                    f.sign = tokens.next().expect("sign") == "1";
                } else {
                    let part: Vec<&str> = token.split(':').collect();
                    f.parts.push(Part {
                        byte: part[0].parse().expect("a part's byte"),
                        shift: part[1].parse().expect("a part's shift"),
                        bits: part[2].parse().expect("a part's bits"),
                    });
                }
            }
        }
        other => panic!("unknown field form {other}"),
    }
    f
}

/// The map as the oracle prints it (its `map` mode).
fn parse_map(text: &str) -> PanelMap {
    let mut map = PanelMap {
        kind: Field::default(),
        kinds: [0; 4],
        analog_id: Field::default(),
        id: Field::default(),
        value: Field::default(),
        delta: Field::default(),
        analog_max: 0,
        encoder_step: 0.0,
        analog_deadband: 0,
        controls: Vec::new(),
        estimated: Vec::new(),
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("kind ") {
            map.kind = parse_field(rest);
        } else if let Some(rest) = line.strip_prefix("kinds ") {
            let codes: Vec<i64> = rest.split_whitespace().map(|c| c.parse().expect("a kind code")).collect();
            map.kinds = [codes[0], codes[1], codes[2], codes[3]];
        } else if line == "analog unset" {
        } else if let Some(rest) = line.strip_prefix("analog ") {
            map.analog_id = parse_field(rest);
        } else if let Some(rest) = line.strip_prefix("id ") {
            map.id = parse_field(rest);
        } else if let Some(rest) = line.strip_prefix("value ") {
            map.value = parse_field(rest);
        } else if let Some(rest) = line.strip_prefix("delta ") {
            map.delta = parse_field(rest);
        } else if let Some(rest) = line.strip_prefix("analogmax ") {
            map.analog_max = rest.parse().expect("analogMax");
        } else if let Some(rest) = line.strip_prefix("encoderstep ") {
            map.encoder_step = f64::from_bits(rest.parse().expect("encoderStep"));
        } else if let Some(rest) = line.strip_prefix("analogdeadband ") {
            map.analog_deadband = rest.parse().expect("analogDeadband");
        } else if let Some(rest) = line.strip_prefix("control ") {
            let mut tokens = rest.splitn(7, ' ');
            let mapped = tokens.next().expect("mapped") == "1";
            let kind = match tokens.next().expect("a control's kind") {
                "0" => Kind::Unknown,
                "1" => Kind::Encoder,
                "2" => Kind::Analog,
                "3" => Kind::SwitchOn,
                _ => Kind::SwitchOff,
            };
            let id = tokens.next().expect("a control's id").parse().expect("a control's id");
            let max = tokens.next().expect("a control's max").parse().expect("a control's max");
            let step = f64::from_bits(tokens.next().expect("a control's step").parse().expect("a control's step"));
            let invert = tokens.next().expect("a control's invert") == "1";
            let rest = tokens.next().expect("a control's navigation or name");
            let (navigate, control) = if let Some(nav) = rest.strip_prefix("nav ") {
                let mut nav = nav.splitn(4, ' ');
                let action = match nav.next().expect("a navigation's action") {
                    "0" => Action::Move,
                    "1" => Action::Confirm,
                    "2" => Action::Cancel,
                    "3" => Action::Step,
                    _ => Action::Apps,
                };
                let pane = nav.next().expect("a navigation's pane").parse().expect("a navigation's pane");
                let steps = nav.next().expect("a navigation's steps").parse().expect("a navigation's steps");
                (Some(Navigation { action, pane, steps }), nav.next().expect("a control's name").to_string())
            } else {
                (None, rest.to_string())
            };
            map.controls.push(Control { kind, id, control, max, step, invert, navigate, lamp: None, lamps: std::collections::BTreeMap::new(), mapped });
        } else {
            panic!("unknown map line {line}");
        }
    }
    map
}

/// C's `%.17g` for the finite values `decode` produces: 17 significant digits, trailing zeros removed,
/// `%e` when the exponent is below -4 or at least 17, else `%f`. The input value is a double, and this
/// is how the oracle prints it.
fn g17(x: f64) -> String {
    if x.is_nan() {
        return "nan".to_string();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-inf".to_string() } else { "inf".to_string() };
    }
    // 17 significant digits, rounded, as Rust's scientific formatter gives them; the exponent is the
    // one C's %g would use to choose the style.
    let s = format!("{:.16e}", x);
    let (mantissa, exponent) = s.split_once('e').expect("a scientific form");
    let exp: i32 = exponent.parse().expect("an exponent");
    let (sign, mantissa) = if let Some(rest) = mantissa.strip_prefix('-') { ("-", rest) } else { ("", mantissa) };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if !(-4..17).contains(&exp) {
        // %e: the mantissa with trailing zeros (and a trailing point) removed, then the exponent.
        let mut mantissa = digits;
        while mantissa.ends_with('0') {
            mantissa.pop();
        }
        let exp_sign = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{mantissa}e{exp_sign}{:02}", exp.unsigned_abs());
    }
    // %f: place the point after the first exp + 1 digits (exp >= -4, so at least one zero after "0.").
    let point = exp + 1;
    let mut out = String::from(sign);
    if point <= 0 {
        out.push_str("0.");
        for _ in 0..(-point) {
            out.push('0');
        }
        out.push_str(&digits);
    } else if (point as usize) >= digits.len() {
        out.push_str(&digits);
        for _ in 0..(point as usize - digits.len()) {
            out.push('0');
        }
    } else {
        out.push_str(&digits[..point as usize]);
        out.push('.');
        out.push_str(&digits[point as usize..]);
    }
    // Strip trailing zeros, then a trailing point.
    if out.contains('.') {
        while out.ends_with('0') {
            out.pop();
        }
        if out.ends_with('.') {
            out.pop();
        }
    }
    out
}

/// A message as the oracle's `stream` mode prints it, and as the Rust `PanelStream` prints it.
fn event_line(e: &PanelEvent) -> String {
    let mut line = String::from("event ");
    for b in e.raw {
        line.push_str(&format!("{b:02x}"));
    }
    let kind = match e.kind {
        Kind::Unknown => 0,
        Kind::Encoder => 1,
        Kind::Analog => 2,
        Kind::SwitchOn => 3,
        Kind::SwitchOff => 4,
    };
    line.push_str(&format!(" {kind} {} {} {} {}", e.id, e.value, i32::from(e.chatter), g17(e.input.value)));
    match e.navigation {
        Some(nav) => {
            let action = match nav.action {
                Action::Move => 0,
                Action::Confirm => 1,
                Action::Cancel => 2,
                Action::Step => 3,
                Action::Apps => 4,
            };
            line.push_str(&format!(" 1 {action} {} {}", nav.pane, nav.steps));
        }
        None => line.push_str(" 0 0 0 0"),
    }
    line.push(' ');
    line.push_str(&e.control);
    line.push('\n');
    line
}

/// The messages the map's controls send, at each field's edges: for every control, every message of its
/// kind whose ID the map reads as that control, with the bytes the value and delta fields read over their
/// edges and every value of the byte the ID's high bits sit in. A switch is tried as both of its kinds.
fn control_messages(map: &PanelMap) -> Vec<[u8; 4]> {
    let mut messages = Vec::new();
    let edges = [0u8, 1, 2, 0x0F, 0x10, 0x7E, 0x7F, 0x80, 0x81, 0xFE, 0xFF];
    for c in &map.controls {
        if !c.mapped || c.kind == Kind::Unknown {
            continue;
        }
        let kinds: &[Kind] = match c.kind {
            Kind::Encoder => &[Kind::Encoder],
            Kind::Analog => &[Kind::Analog],
            _ => &[Kind::SwitchOn, Kind::SwitchOff],
        };
        for &kind in kinds {
            let code = map.kinds[match kind {
                Kind::Encoder => 0,
                Kind::Analog => 1,
                Kind::SwitchOn => 2,
                _ => 3,
            }];
            let own = kind == Kind::Analog && !(map.analog_id.bytes.is_empty() && map.analog_id.parts.is_empty());
            for high in 0u8..=255 {
                for &low in &edges {
                    let message = [0x80 | code as u8, c.id as u8 & 0x7F, high, low];
                    let id = (if own { map.analog_id.read(&message) } else { map.id.read(&message) }) as u32;
                    if id == c.id {
                        messages.push(message);
                    }
                }
            }
        }
    }
    messages
}

/// Set a field's bits in `message` to `value` (panel_reader.h's `PanelMap::Field`): the `parts` form
/// assigns each part's bits from the value, most significant part first; the `bytes` form is not used by
/// the shipped map's id, value or delta.
fn set_field(field: &Field, message: &mut [u8; 4], value: i64) {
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

/// A message of `kind`, `id` and `value` (the value field, or the encoder's delta), built from the map's
/// own fields so it decodes to that control.
fn message(map: &PanelMap, kind: Kind, id: u32, value: i64) -> [u8; 4] {
    let mut m = [0u8; 4];
    let code = map.kinds[match kind {
        Kind::Encoder => 0,
        Kind::Analog => 1,
        Kind::SwitchOn => 2,
        Kind::SwitchOff => 3,
        Kind::Unknown => 0,
    }];
    m[0] = 0x80 | (code as u8 & 0x1F); // the start byte, then the kind (the shipped map's kind mask is 31)
    let own = kind == Kind::Analog && !(map.analog_id.bytes.is_empty() && map.analog_id.parts.is_empty());
    set_field(if own { &map.analog_id } else { &map.id }, &mut m, i64::from(id));
    if kind == Kind::Encoder {
        set_field(&map.delta, &mut m, value);
    } else {
        set_field(&map.value, &mut m, value);
    }
    m
}

/// A control of `kind` from the map, with its id and max.
fn control(map: &PanelMap, kind: Kind) -> Control {
    map.controls.iter().find(|c| c.mapped && c.kind == kind).unwrap_or_else(|| panic!("the map has a control of kind {kind:?}")).clone()
}

/// The Rust `PanelStream`'s output for `parts` (each fed to `bytes` in turn), as the oracle prints it.
fn rust_output(map: &PanelMap, parts: &[Vec<u8>]) -> String {
    let mut stream = PanelStream::new();
    let mut events = Vec::new();
    for part in parts {
        stream.bytes(map, part, Duration::ZERO, |e| events.push(e));
    }
    let mut out = String::new();
    for e in &events {
        out.push_str(&event_line(e));
    }
    for line in stream.log() {
        out.push_str(&format!("log {line}\n"));
    }
    let s = stream.stats();
    out.push_str(&format!("counts {} {} {}\n", s.messages, s.skipped, s.unknown));
    out
}

/// Every stream through both, compared line by line, all fields.
#[test]
fn the_panel_stream_reads_the_same_streams_as_the_cpp() {
    let map = parse_map(&run("map", &[]));
    assert_eq!(map.controls.len(), 137, "the shipped map's controls");
    assert_eq!(map.kinds, [3, 4, 2, 1], "the shipped map's kind codes");
    assert_eq!(map.analog_deadband, 1, "the shipped map's analogDeadband");

    let analog = control(&map, Kind::Analog);
    let encoder = control(&map, Kind::Encoder);
    let switch = control(&map, Kind::SwitchOn);
    let analog_msg = |v: i64| message(&map, Kind::Analog, analog.id, v);
    let encoder_msg = |v: i64| message(&map, Kind::Encoder, encoder.id, v);
    let switch_on = message(&map, Kind::SwitchOn, switch.id, 0);
    let switch_off = message(&map, Kind::SwitchOff, switch.id, 0);

    // Every stream is a list of writes; the Rust side feeds each write to `bytes` in turn, the oracle
    // gets their concatenation. At most ten unknown messages a stream, so the C++'s per-second log is
    // not timing-dependent; an encoder's turns alternate, except for the same-direction pair below.
    let mut streams: Vec<Vec<Vec<u8>>> = Vec::new();

    // An empty stream.
    streams.push(vec![Vec::new()]);
    // Bytes before the first start byte: all skipped.
    streams.push(vec![vec![0x00, 0x01, 0x02, 0x03]]);
    // A message cut short by a new start byte: the three bytes before it are skipped.
    streams.push(vec![vec![0x84, 0x05, 0x00, 0x84, 0x05, 0x00, 0x00]]);
    // A stream split mid-message across two writes.
    {
        let m = analog_msg(300);
        streams.push(vec![m[..2].to_vec(), m[2..].to_vec()]);
    }
    // Every control kind: encoder, analog, switch on and switch off.
    streams.push(vec![encoder_msg(1).to_vec()]);
    streams.push(vec![analog_msg(300).to_vec()]);
    streams.push(vec![switch_on.to_vec()]);
    streams.push(vec![switch_off.to_vec()]);
    // An analog control moving forward, back by exactly the deadband, by the deadband plus one, sitting
    // still, and reaching 0 and its max, as one stream (the map's analogDeadband is 1).
    streams.push(vec![vec![
        analog_msg(100).to_vec(),
        analog_msg(200).to_vec(),
        analog_msg(199).to_vec(),
        analog_msg(197).to_vec(),
        analog_msg(197).to_vec(),
        analog_msg(0).to_vec(),
        analog_msg(analog.max).to_vec(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<u8>>()]);
    // An encoder's navigation turns that alternate direction for one id.
    {
        let mut stream: Vec<Vec<u8>> = Vec::new();
        for _ in 0..4 {
            stream.push(encoder_msg(1).to_vec());
            stream.push(encoder_msg(-1).to_vec());
        }
        streams.push(vec![stream.into_iter().flatten().collect::<Vec<u8>>()]);
    }
    // An encoder's navigation turns twice the same way: the second follows the first inside the C++'s
    // 50 ms kTurnFastGap (the reader needs microseconds for eight bytes) and the Rust's zero gap, so
    // both step four. This is the stream that shows the `turns_.steps` call (panel_reader.cpp's
    // `PanelReader::bytes`, the `turns_.steps` line); the alternating stream above steps one either way.
    streams.push(vec![vec![encoder_msg(1).to_vec(), encoder_msg(1).to_vec()].into_iter().flatten().collect::<Vec<u8>>()]);
    // Unknown ids: no more than ten in a stream.
    {
        let mut stream: Vec<u8> = Vec::new();
        for high in 0u8..5 {
            stream.extend_from_slice(&[0x80 | map.kinds[1] as u8, 0x7F, high, 0x00]);
        }
        streams.push(vec![stream]);
    }
    // A switch's press and release together.
    streams.push(vec![switch_on.to_vec(), switch_off.to_vec()]);
    // A cut message, then a good one.
    streams.push(vec![vec![0x84, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00]]);
    // A run of bytes before a start, then a message.
    streams.push(vec![vec![0x00, 0x00, 0x84, 0x05, 0x00, 0x00]]);

    // More streams from the map's real messages, so there are at least thirty: for each of several
    // controls, a stream of its own messages at the field edges (from `control_messages`).
    let real = control_messages(&map);
    for chunk in real.chunks(4) {
        if streams.len() >= 30 {
            break;
        }
        streams.push(vec![chunk.iter().flatten().copied().collect::<Vec<u8>>()]);
    }
    assert!(streams.len() >= 30, "at least thirty streams: {}", streams.len());

    for (i, parts) in streams.iter().enumerate() {
        let mut input = Vec::new();
        for part in parts {
            input.extend_from_slice(part);
        }
        let expected = run("stream", &input);
        let want = rust_output(&map, parts);
        assert!(expected == want, "stream {i} differs:\n--- C++\n{}\n--- Rust\n{}", expected, want);
    }

    // The oracle ran the streams: an event, a log line and the counts are all in its output.
    let sample = run("stream", &[]);
    assert!(sample.starts_with("counts 0 0 0\n"), "the empty stream's counts:\n{sample}");
    let one = run("stream", &[0x84, 0x05, 0x00, 0x00]);
    assert!(one.starts_with("event "), "the C++ decoded a message:\n{one}");
    assert!(one.contains("counts 1 0 0\n"), "the C++ counted the message:\n{one}");
}

/// The 11th-and-later unknown path and the "after N not shown" suffix, on the Rust alone: the C++'s
/// per-second log (panel_reader.cpp's `PanelReader::bytes`, the `logged_`/`hidden_`/`window_` lines) is
/// not timing-dependent, so this steps `now` across a second instead of reading the real clock.
#[test]
fn the_panel_stream_limits_the_unknown_log_to_ten_a_second() {
    let map = parse_map(&run("map", &[]));
    // Eleven unknown messages in one second: the first ten are logged, the eleventh is hidden.
    let mut stream = PanelStream::new();
    // A kind the map does not list (0), unknown whatever its other bytes, and its last byte 0x00, not
    // 0xFF (bit 7 set would be a start byte, and no message would ever complete). The id field's bytes
    // (byte 1's low 7 bits, byte 2's high 3 bits) would read 127, but decode returns before it for an
    // unknown kind (panel_reader.cpp's `decode`), so the event's id is 0, as the log line says.
    let unknown = [0x80, 0x7F, 0x00, 0x00];
    let mut events = 0;
    for _ in 0..11 {
        stream.bytes(&map, &unknown, Duration::ZERO, |_| events += 1);
    }
    assert_eq!(events, 11, "every message reaches the sink");
    assert_eq!(stream.log().len(), 10, "ten lines in the first second: {}", stream.log().len());
    assert!(stream.log()[0].contains("id 0"), "the unknown message's id is 0: {}", stream.log()[0]);
    assert!(!stream.log()[9].contains("not shown"), "the tenth line has no suffix: {}", stream.log()[9]);
    let s: StreamStats = stream.stats();
    assert_eq!((s.messages, s.unknown), (11, 11), "eleven messages, eleven unknown");

    // The next second: the window resets, the next unknown is logged with " after 1 not shown", and the
    // hidden count is cleared.
    stream.bytes(&map, &unknown, Duration::from_secs(1), |_| events += 1);
    assert_eq!(events, 12, "the twelfth message reaches the sink");
    assert_eq!(stream.log().len(), 11, "the new second logs again: {}", stream.log().len());
    assert!(stream.log()[10].ends_with(" after 1 not shown"), "the eleventh line carries the hidden count: {}", stream.log()[10]);

    // A further burst in the same second: the log already holds its ten lines (the C++ logs the twelfth
    // message of a second too: `logged_ < 10` fails only after the eleventh, panel_reader.cpp's
    // `PanelReader::bytes`, the `logged_`/`hidden_`/`window_` lines), so the next ten are logged and the
    // six after them are hidden; the next second's first line says how many.
    for _ in 0..15 {
        stream.bytes(&map, &unknown, Duration::from_secs(1), |_| events += 1);
    }
    assert_eq!(stream.log().len(), 20, "the rest of the second is hidden: {}", stream.log().len());
    stream.bytes(&map, &unknown, Duration::from_secs(2), |_| events += 1);
    assert!(stream.log()[20].ends_with(" after 6 not shown"), "the next second's first line counts the hidden: {}", stream.log()[20]);
    let s = stream.stats();
    assert_eq!((s.messages, s.unknown), (28, 28), "twenty-eight messages, twenty-eight unknown");
}
