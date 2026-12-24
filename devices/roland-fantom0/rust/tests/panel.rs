// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The panel decoder's Rust port against the C++ (devices/roland-fantom0/src/panel_reader.cpp): the same
// map and messages through both, every PanelEvent field compared, and TurnAcceleration's steps against
// the C++'s on the same times. The C++ side is tests/panel_oracle.cpp, built here once with the system
// C++ compiler; nothing touches a device.
//
// The map is the shipped one (panels/fantom-07.json), read by the C++ PanelMap::parse and printed to the
// Rust test, so the Rust decodes with the parser's real output and not a hand-written map.

use oscairn_fantom_link::{decode, Action, Control, Field, InputKind, Kind, Navigation, PanelEvent, PanelMap, Part, TurnAcceleration, TURN_FAST_STEPS};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered (tests/recorded/panel.txt, core/test-support/recorded.rs); it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/panel.txt"));

/// The oracle, built once: the C++ decoder and the C++ map parser as a program reading the map from a
/// file and messages from stdin.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("../tests/panel_oracle.cpp");
    let reader = manifest.join("../src/panel_reader.cpp"); // PanelMap::parse, decode, TurnAcceleration
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("panel-oracle");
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
            map.controls.push(Control { kind, id, control, max, step, invert, navigate, lamp: None, lamps: BTreeMap::new(), mapped });
        } else {
            panic!("unknown map line {line}");
        }
    }
    map
}

/// A message as the oracle's `decode` mode prints it, and as the Rust `decode` prints it.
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
    let input = match e.input.kind {
        InputKind::Absolute => 0,
        InputKind::Relative => 1,
        InputKind::Switch => 2,
    };
    line.push_str(&format!(" {kind} {} {} {} {} {}", e.id, e.value, input, e.input.value.to_bits(), i32::from(e.chatter)));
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
/// edges (0, 1, the largest value their bits hold, the sign bit for a signed field) and every value of
/// the byte the ID's high bits sit in. A switch is tried as both of its kinds.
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

/// A small generator of its own (xorshift64*), so the random messages are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F486_5F1D_DD3B)
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 33) as u8
    }
}

/// Every message through both, compared line by line, all fields.
#[test]
fn the_panel_decodes_the_same_messages_as_the_cpp() {
    let map = parse_map(&run("map", &[]));
    assert_eq!(map.controls.len(), 137, "the shipped map's controls");
    assert_eq!(map.kinds, [3, 4, 2, 1], "the shipped map's kind codes");

    let mut messages = control_messages(&map);
    // Messages of no control: every kind at an ID the map names nothing for (1023, the top of the ID
    // field), and a kind code the map does not list.
    for code in [0u8, 5, 31] {
        for high in [0u8, 0xFF] {
            messages.push([0x80 | code, 0x7F, high, 0xFF]);
        }
    }
    // 20000 seeded random messages (the seed, so a failure can be replayed).
    let mut rng = Rng(0x5EED_1CE0);
    for _ in 0..20000 {
        messages.push([rng.byte(), rng.byte(), rng.byte(), rng.byte()]);
    }

    let mut input = Vec::with_capacity(messages.len() * 4);
    for message in &messages {
        input.extend_from_slice(message);
    }
    let expected = run("decode", &input);
    let mut want = String::new();
    for message in &messages {
        want.push_str(&event_line(&decode(&map, message)));
    }
    if expected != want {
        let cpp: Vec<&str> = expected.lines().collect();
        let rust: Vec<&str> = want.lines().collect();
        let at = cpp.iter().zip(&rust).position(|(a, b)| a != b).unwrap_or(cpp.len().min(rust.len()));
        let from = at.saturating_sub(2);
        panic!(
            "the messages differ at line {at}:\n--- C++\n{}\n--- Rust\n{}",
            cpp[from..(at + 2).min(cpp.len())].join("\n"),
            rust[from..(at + 2).min(rust.len())].join("\n")
        );
    }
    // The oracle ran the messages: a control's event and an unknown one are both in its output.
    assert!(expected.contains("event 8403"), "the C++ decoded a control's message:\n{}", expected.lines().take(4).collect::<Vec<_>>().join("\n"));
    assert!(expected.contains("event 1f"), "the C++ decoded an unknown message:\n{}", expected.lines().take(4).collect::<Vec<_>>().join("\n"));
}

/// TurnAcceleration through both (panel_reader.cpp's `TurnAcceleration::steps`): the same calls at the
/// same times, compared line by line.
#[test]
fn the_turn_acceleration_steps_the_same_as_the_cpp() {
    // One encoder inside the window and outside it, a direction change, two encoders interleaved, time 0,
    // and a gap longer than any window.
    let calls = [
        (1u32, 1i32, 0i64),
        (1, 1, 10_000_000),
        (1, 1, 60_000_000),
        (1, -1, 70_000_000),
        (1, -1, 75_000_000),
        (2, 1, 80_000_000),
        (1, 1, 90_000_000),
        (1, 1, 95_000_000),
        (3, 1, 0),
        (3, 1, 1_000_000_000),
        (3, 1, 1_000_000_005),
        (4, 0, 0),
        (4, 0, 100_000_000),
        // The window's edge: 1 ns inside it is fast, exactly 50 ms after the last is not.
        (5, 1, 2_000_000_000),
        (5, 1, 2_049_999_999),
        (5, 1, 2_099_999_999),
    ];
    let mut input = String::new();
    for &(id, direction, nanoseconds) in &calls {
        input.push_str(&format!("{id} {direction} {nanoseconds}\n"));
    }
    let expected = run("turns", input.as_bytes());
    let mut turns = TurnAcceleration::new();
    let mut want = String::new();
    for &(id, direction, nanoseconds) in &calls {
        want.push_str(&format!("{}\n", turns.steps(id, direction, Duration::from_nanos(nanoseconds as u64))));
    }
    assert!(expected == want, "the turns:\n--- C++\n{expected}\n--- Rust\n{want}");
    // The oracle ran the calls: the first of an encoder steps one, and a turn inside the window steps
    // `TURN_FAST_STEPS`.
    let first = expected.lines().next().expect("the first call");
    assert_eq!(first, "1", "the C++ steps a first turn by one");
    assert!(expected.lines().any(|line| line == TURN_FAST_STEPS.to_string()), "the C++ steps a turn inside the window by {TURN_FAST_STEPS}:\n{expected}");
    // The window is 50 ms (panel_reader.h's kTurnFastGap): 10 ms after a turn is inside it, 60 ms after
    // the one before is outside it.
    let lines: Vec<&str> = expected.lines().collect();
    assert_eq!(lines[1], TURN_FAST_STEPS.to_string(), "10 ms after a turn is inside the window");
    assert_eq!(lines[2], "1", "60 ms after a turn is outside the window");
}
