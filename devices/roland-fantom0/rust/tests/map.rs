// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The panel map's JSON reader against the C++ (devices/roland-fantom0/src/panel_reader.cpp's
// PanelMap::parse): the same input through both, the whole output compared. The C++ side is
// tests/panel_oracle.cpp's `parse` mode, built here once with the system C++ compiler; nothing touches
// a device.
//
// The shipped map (panels/fantom-07.json) and the hostile variants below are fed to both. `parse` takes
// `&str`, so the invalid UTF-8 cases are refused at that boundary with the C++'s own text.

use oscairn_fantom_link::{Field, Kind, PanelMap};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered (tests/recorded/map.txt, core/test-support/recorded.rs); it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/map.txt"));

/// The oracle, built once: the C++ map reader as a program reading one map from stdin.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("../tests/panel_oracle.cpp");
    let reader = manifest.join("../src/panel_reader.cpp"); // PanelMap::parse, decode, TurnAcceleration
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("map-oracle");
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

/// The shipped map, which both parsers read.
fn map_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../panels/fantom-07.json")
}

/// The oracle's output for `input` on stdin (its `parse` mode).
fn run(input: &[u8]) -> String {
    CPP.text(input, || ask_cpp(input))
}

/// What the C++ answers: the oracle, run.
fn ask_cpp(input: &[u8]) -> String {
    let mut child = Command::new(&*ORACLE).arg("parse").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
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

/// `printf("%.17g", v)`: 17 significant digits, the exponent form only past the %f range, trailing
/// zeros stripped.
fn fmt_g17(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let neg = v < 0.0;
    let e = format!("{:.16e}", v.abs());
    let (mantissa, exponent) = e.split_once('e').expect("the exponent form");
    let exponent: i32 = exponent.parse().expect("the exponent");
    let mut digits = String::with_capacity(17);
    for c in mantissa.chars() {
        if c != '.' {
            digits.push(c);
        }
    }
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if (-4..17).contains(&exponent) {
        // The %f form, with the point after the first digit for a negative exponent.
        if exponent < 0 {
            out.push_str("0.");
            for _ in 0..(-exponent - 1) {
                out.push('0');
            }
            out.push_str(&digits);
        } else {
            let point = (exponent + 1) as usize;
            if point >= digits.len() {
                out.push_str(&digits);
                for _ in 0..(point - digits.len()) {
                    out.push('0');
                }
            } else {
                out.push_str(&digits[..point]);
                out.push('.');
                out.push_str(&digits[point..]);
            }
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        let magnitude = exponent.unsigned_abs();
        if magnitude < 10 {
            out.push('0');
        }
        out.push_str(&magnitude.to_string());
    }
    out
}

/// One field as the oracle prints it: `bytes ...` or `parts ...`, then `sign`.
fn field(f: &Field) -> String {
    let mut out = String::new();
    if f.parts.is_empty() {
        out.push_str("bytes");
        for b in &f.bytes {
            out.push_str(&format!(" {b}"));
        }
        out.push_str(&format!(" bits {} shift {} mask {} sign {}\n", f.bits, f.shift, f.mask, i32::from(f.sign)));
    } else {
        out.push_str("parts");
        for p in &f.parts {
            out.push_str(&format!(" {}:{}:{}", p.byte, p.shift, p.bits));
        }
        out.push_str(&format!(" sign {}\n", i32::from(f.sign)));
    }
    out
}

/// The map as the oracle's `parse` mode prints it.
fn render(map: &PanelMap) -> String {
    let mut out = String::from("map\n");
    out.push_str("kind ");
    out.push_str(&field(&map.kind));
    out.push_str(&format!("kinds {} {} {} {}\n", map.kinds[0], map.kinds[1], map.kinds[2], map.kinds[3]));
    if map.analog_id.bytes.is_empty() && map.analog_id.parts.is_empty() {
        out.push_str("analog unset\n");
    } else {
        out.push_str("analog ");
        out.push_str(&field(&map.analog_id));
    }
    out.push_str("id ");
    out.push_str(&field(&map.id));
    out.push_str("value ");
    out.push_str(&field(&map.value));
    out.push_str("delta ");
    out.push_str(&field(&map.delta));
    out.push_str(&format!("analogmax {}\n", map.analog_max));
    out.push_str(&format!("encoderstep {}\n", fmt_g17(map.encoder_step)));
    out.push_str(&format!("analogdeadband {}\n", map.analog_deadband));
    out.push_str(&format!("estimated {}\n", map.estimated.len()));
    for e in &map.estimated {
        out.push_str(&format!("estimated {e}\n"));
    }
    for c in &map.controls {
        out.push_str(&format!("control {} {} {} {} {} {}", i32::from(c.mapped), c.kind as i32, c.id, c.max, fmt_g17(c.step), i32::from(c.invert)));
        if let Some(nav) = c.navigate {
            out.push_str(&format!(" nav {} {} {}", nav.action as i32, nav.pane, nav.steps));
        }
        out.push_str(&format!(" lamp {}", c.lamp.map_or(-1, i32::from)));
        out.push_str(" lamps");
        for (color, level) in &c.lamps {
            out.push_str(&format!(" {color}={level}"));
        }
        out.push(' ');

        out.push_str(&c.control);
        out.push('\n');
    }
    out
}

/// The shipped map with `from` replaced once by `to`.
fn changed(text: &str, from: &str, to: &str) -> Vec<u8> {
    assert!(text.contains(from), "the shipped map does not hold {from:?}");
    text.replacen(from, to, 1).into_bytes()
}

/// The shipped map with the layout object replaced by `to`.
fn layout(text: &str, to: &str) -> Vec<u8> {
    let start = text.find("\"layout\": {").expect("the layout");
    let end = text.find("\n  },\n  \"controls\"").expect("the layout's end") + "\n  },".len();
    let mut out = String::from(&text[..start]);
    out.push_str(to);
    out.push_str(&text[end..]);
    out.into_bytes()
}

/// The shipped map with the controls array replaced by `to`.
fn controls(text: &str, to: &str) -> Vec<u8> {
    let start = text.find("\"controls\": [").expect("the controls");
    let end = text.find("\n  ]\n}").expect("the controls' end") + "\n  ]".len();
    let mut out = String::from(&text[..start]);
    out.push_str(to);
    out.push_str(&text[end..]);
    out.into_bytes()
}

/// The shipped map with `extra` first in the controls list.
fn with_controls(text: &str, extra: &str) -> Vec<u8> {
    changed(text, "\"controls\": [\n", &format!("\"controls\": [\n    {extra},\n"))
}

/// `n` nested lists as the version's value: the depth the preflight counts, the root included.
fn nested(text: &str, n: usize) -> Vec<u8> {
    changed(text, "\"version\": 1,", &format!("\"version\": {}{},", "[".repeat(n), "]".repeat(n)))
}

/// The shipped map, then one case per line of the C++'s refusals and limits: every require's case, the
/// string and size limits, the nesting limit, the number forms, the escapes, the UTF-8 and the
/// duplicate keys.
fn cases() -> Vec<Vec<u8>> {
    let text = std::fs::read_to_string(map_path()).expect("the shipped map");
    let mut cases = vec![text.clone().into_bytes()];
    // The map's own fields: missing, extra, wrong type, and each limit just inside and just past.
    cases.push(changed(&text, "\"format\": \"oscairn.panel-map\",\n", ""));
    cases.push(changed(&text, "{\n", "{\n  \"extra\": 1,\n"));
    cases.push(changed(&text, "\"format\": \"oscairn.panel-map\"", "\"format\": \"oscairn.panel\""));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": \"1\","));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 0,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 2,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 1.0,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 1e0,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": -0,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 1e400,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 0x10,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 01,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 1.,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": .5,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": +1,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 1e,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": -,"));
    cases.push(changed(&text, "\"protocol\": \"roland-i2c-slave\",", "\"protocol\": \"roland-i2c\","));
    cases.push(changed(&text, "\"protocol\": \"roland-i2c-slave\",\n", ""));
    cases.push(changed(&text, "\"protocol\": \"roland-i2c-slave\",", "\"protocol\": \"roland-i2c-slave\", \"estimated\": [\"layout\", \"controls\", \"layout\"],"));
    cases.push(changed(&text, "\"protocol\": \"roland-i2c-slave\",", "\"protocol\": \"roland-i2c-slave\", \"estimated\": [\"other\"],"));
    cases.push(changed(&text, "\"protocol\": \"roland-i2c-slave\",", "\"protocol\": \"roland-i2c-slave\", \"estimated\": \"layout\","));
    cases.push(changed(&text, "\"protocol\": \"roland-i2c-slave\",", "\"protocol\": \"roland-i2c-slave\", \"estimated\": [\"layout\", \"controls\"],"));
    // The layout: missing, extra, wrong type, and each field's limits.
    cases.push(layout(&text, "\"layout\": 5,"));
    cases.push(changed(&text, "\"layout\": {\n", "\"layout\": {\n    \"extra\": 1,\n"));
    cases.push(changed(&text, "    \"kind\": { \"bytes\": [0], \"mask\": 31 },\n", ""));
    cases.push(changed(&text, "\"kind\": { \"bytes\": [0], \"mask\": 31 }", "\"kind\": 5"));
    cases.push(changed(&text, "\"bytes\": [0]", "\"bytes\": [0, 1, 2, 3, 0]"));
    cases.push(changed(&text, "\"bytes\": [0]", "\"bytes\": []"));
    cases.push(changed(&text, "\"kind\": { \"bytes\": [0], \"mask\": 31 }", "\"kind\": { \"bytes\": [0], \"parts\": [ { \"byte\": 0, \"bits\": 8 } ] }"));
    cases.push(changed(&text, "{ \"byte\": 2, \"bits\": 3 }", "{ \"byte\": 4, \"bits\": 3 }"));
    cases.push(changed(&text, "{ \"byte\": 1, \"bits\": 7 }", "{ \"byte\": 1, \"shift\": 8, \"bits\": 7 }"));
    cases.push(changed(&text, "{ \"byte\": 1, \"bits\": 7 }", "{ \"byte\": 1, \"shift\": 1, \"bits\": 8 }"));
    cases.push(changed(&text, "{ \"byte\": 1, \"bits\": 7 }", "{ \"byte\": 1, \"bits\": 0 }"));
    cases.push(changed(&text, "{ \"byte\": 1, \"bits\": 7 }", "{ \"byte\": 1, \"bits\": 9 }"));
    cases.push(changed(&text, "\"parts\": [ { \"byte\": 2, \"bits\": 3 }, { \"byte\": 1, \"bits\": 7 } ]", "\"parts\": []"));
    cases.push(changed(&text, "\"mask\": 31", "\"bits\": 0, \"mask\": 31"));
    cases.push(changed(&text, "\"mask\": 31", "\"bits\": 9, \"mask\": 31"));
    cases.push(changed(&text, "\"mask\": 31", "\"shift\": 32, \"mask\": 31"));
    cases.push(changed(&text, "\"mask\": 31", "\"mask\": 0"));
    cases.push(changed(&text, "\"mask\": 31", "\"mask\": 4294967296"));
    cases.push(changed(&text, "\"signed\": true", "\"signed\": 1"));
    cases.push(changed(&text, "\"mask\": 31", "\"mask\": 5, \"signed\": true"));
    cases.push(changed(&text, "\"signed\": true", "\"signed\": false"));
    cases.push(changed(&text, "\"kinds\": { \"encoder\": 3, \"analog\": 4, \"switchOn\": 2, \"switchOff\": 1 }", "\"kinds\": { \"encoder\": 3, \"analog\": 4, \"switchOn\": 2 }"));
    cases.push(changed(&text, "\"kinds\": { \"encoder\": 3, \"analog\": 4, \"switchOn\": 2, \"switchOff\": 1 }", "\"kinds\": { \"encoder\": 3, \"analog\": 3, \"switchOn\": 2, \"switchOff\": 1 }"));
    cases.push(changed(&text, "\"kinds\": { \"encoder\": 3, \"analog\": 4, \"switchOn\": 2, \"switchOff\": 1 }", "\"kinds\": { \"encoder\": 4294967296, \"analog\": 4, \"switchOn\": 2, \"switchOff\": 1 }"));
    cases.push(changed(&text, "\"kinds\": { \"encoder\": 3, \"analog\": 4, \"switchOn\": 2, \"switchOff\": 1 }", "\"kinds\": { \"encoder\": 3, \"analog\": 4, \"switchOn\": 2, \"switchOff\": 1, \"extra\": 0 }"));
    cases.push(changed(&text, "\"analogMax\": 1023,", "\"analogMax\": 0,"));
    cases.push(changed(&text, "\"analogMax\": 1023,", "\"analogMax\": 4294967296,"));
    cases.push(changed(&text, "\"encoderStep\": 0.007874,", "\"encoderStep\": 0.0000001,"));
    cases.push(changed(&text, "\"encoderStep\": 0.007874,", "\"encoderStep\": 1.5,"));
    cases.push(changed(&text, "\"encoderStep\": 0.007874,", "\"encoderStep\": 1e-6,"));
    cases.push(changed(&text, "\"analogDeadband\": 1", "\"analogDeadband\": 4096"));
    cases.push(changed(&text, "\"analogDeadband\": 1", "\"analogDeadband\": -1"));
    // The controls: not a list, too long, and each entry's fields and limits.
    cases.push(controls(&text, "\"controls\": {}"));
    // 1024 controls (the most) and 1025, without a trailing comma, which json.h refuses before the count.
    for n in [1024, 1025] {
        let entries: Vec<String> = (0..n).map(|id| format!("    {{ \"kind\": \"switch\", \"id\": {id}, \"control\": \"b:{id}\" }}")).collect();
        cases.push(controls(&text, &format!("\"controls\": [\n{}\n  ]", entries.join(",\n"))));
    }
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023, \"extra\": 1 }"));
    cases.push(changed(&text, "\"kind\": \"analog\"", "\"kind\": \"button\""));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"max\": 1023 }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\" }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 0 }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 4294967296 }"));
    cases.push(changed(&text, "{ \"kind\": \"encoder\", \"id\": 0, \"control\": \"screen:1\", \"navigate\": { \"action\": \"move\", \"pane\": 0 } }", "{ \"kind\": \"encoder\", \"id\": 0, \"control\": \"screen:1\", \"max\": 5, \"navigate\": { \"action\": \"move\", \"pane\": 0 } }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023, \"step\": 0.5 }"));
    cases.push(changed(&text, "{ \"kind\": \"encoder\", \"id\": 1, \"control\": \"screen:2\" }", "{ \"kind\": \"encoder\", \"id\": 1, \"control\": \"screen:2\", \"step\": 0 }"));
    cases.push(changed(&text, "{ \"kind\": \"encoder\", \"id\": 1, \"control\": \"screen:2\" }", "{ \"kind\": \"encoder\", \"id\": 1, \"control\": \"screen:2\", \"step\": 1.5 }"));
    cases.push(changed(&text, "{ \"kind\": \"encoder\", \"id\": 1, \"control\": \"screen:2\" }", "{ \"kind\": \"encoder\", \"id\": 1, \"control\": \"screen:2\", \"invert\": true }"));
    cases.push(changed(&text, "\"invert\": true", "\"invert\": 1"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023, \"invert\": true, \"navigate\": { \"action\": \"move\" } }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023, \"navigate\": { \"action\": \"move\" } }"));
    cases.push(changed(&text, "{ \"action\": \"move\", \"pane\": 0 }", "{ \"action\": \"move\", \"pane\": 0, \"extra\": 1 }"));
    cases.push(changed(&text, "{ \"action\": \"move\", \"pane\": 0 }", "{ \"action\": \"jump\", \"pane\": 0 }"));
    cases.push(changed(&text, "{ \"action\": \"move\", \"pane\": 0 }", "{ \"action\": \"confirm\", \"pane\": 0 }"));
    cases.push(changed(&text, "{ \"action\": \"move\", \"pane\": 0 }", "{ \"action\": \"move\", \"pane\": 16 }"));
    cases.push(changed(&text, "{ \"action\": \"move\", \"pane\": 0 }", "{ \"action\": \"move\", \"pane\": 0, \"steps\": 1 }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"navigate\": { \"action\": \"move\", \"steps\": 0 } }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"navigate\": { \"action\": \"move\", \"steps\": 65 } }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"navigate\": { \"action\": \"move\", \"steps\": 64 } }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"navigate\": { \"action\": \"confirm\", \"steps\": 1 } }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"navigate\": { \"action\": \"apps\", \"steps\": 1 } }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"navigate\": { \"action\": \"apps\" } }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023, \"lamp\": 1 }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"lamp\": 1024 }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"lamp\": 1023 }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"lamps\": 5 }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"lamps\": { \"yellow\": 1 } }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"lamps\": { \"red\": 1, \"red\": 2 } }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"lamps\": {} }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"lamps\": { \"red\": 1024 } }"));
    cases.push(with_controls(&text, "{ \"kind\": \"switch\", \"id\": 200, \"control\": \"b:1\", \"lamps\": { \"red\": 1, \"green\": 2, \"blue\": 3 } }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 4294967296, \"control\": \"wheel:1\", \"max\": 1023 }"));
    cases.push(changed(&text, "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 }", "{ \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:1\", \"max\": 1023 },\n    { \"kind\": \"analog\", \"id\": 5, \"control\": \"wheel:9\", \"max\": 1023 }"));
    // The string limits, the escapes and the UTF-8.
    cases.push(changed(&text, "\"control\": \"wheel:1\"", &format!("\"control\": \"{}\"", "a".repeat(256))));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", &format!("\"control\": \"{}\"", "a".repeat(257))));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", "\"control\": \"wheel:1\\u0000\""));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", "\"control\": \"wheel:1\\u0041\""));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", "\"control\": \"\\uD83D\\uDD25\""));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", "\"control\": \"\\uD800\""));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", "\"control\": \"\\uDC00\""));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", "\"control\": \"\\uD83D\""));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", "\"control\": \"\\u00\""));
    cases.push(changed(&text, "\"control\": \"wheel:1\"", "\"control\": \"a\\qb\""));
    // The nesting limit: the root is one, so 15 lists are 16 and 16 lists are 17.
    cases.push(nested(&text, 15));
    cases.push(nested(&text, 16));
    // The size limit, the empty input, the trailing text and the duplicate keys.
    let mut padded = text.clone().into_bytes();
    padded.resize(256 * 1024, b' ');
    cases.push(padded);
    let mut over = text.clone().into_bytes();
    over.resize(256 * 1024 + 1, b' ');
    cases.push(over);
    cases.push(Vec::new());
    cases.push(changed(&text, "}", "}x"));
    cases.push(changed(&text, "}", "} \n\t"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 1,\n  \"version\": 2,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 2,\n  \"version\": 1,"));
    cases.push(changed(&text, "\"version\": 1,", "\"version\": 1,\n  \"version\": \"x\","));
    // Invalid UTF-8: a byte that is never valid, an overlong form, a surrogate and a truncated
    // sequence, each inside a string.
    for bad in [&b"\xFF"[..], &b"\xC0\x80"[..], &b"\xED\xA0\x80"[..], &b"\xE2\x82"[..]] {
        let mut bytes = text.clone().into_bytes();
        let at = bytes.windows(9).position(|w| w == b"\"wheel:1\"").expect("the first control's name") + 1;
        bytes.splice(at..at, bad.iter().copied());
        cases.push(bytes);
    }
    // A raw NUL inside a string, which the preflight refuses.
    let mut nul = text.clone().into_bytes();
    let at = nul.windows(9).position(|w| w == b"\"wheel:1\"").expect("the first control's name") + 1;
    nul.insert(at, 0);
    cases.push(nul);
    cases
}

/// The shipped map and every hostile variant through both, the whole output compared.
#[test]
fn the_map_reads_the_same_json_as_the_cpp() {
    let cases = cases();
    assert!(cases.len() >= 40, "the hostile cases: {}", cases.len());
    for input in &cases {
        let expected = run(input);
        // `parse` takes `&str`: invalid UTF-8 never reaches it, and is refused at the boundary with
        // the C++'s own text.
        let rust = match std::str::from_utf8(input) {
            Ok(text) => match PanelMap::parse(text) {
                Ok(map) => render(&map),
                Err(e) => format!("refused {e}\n"),
            },
            Err(_) => "refused panel map: Invalid UTF-8\n".to_string(),
        };
        assert_eq!(expected, rust, "the input {:?}", String::from_utf8_lossy(&input[..input.len().min(200)]));
    }
    // The oracle read every case: the shipped map's own fields are in its output.
    let shipped = run(&cases[0]);
    assert!(shipped.starts_with("map\nkind bytes 0 bits 8 shift 0 mask 31 sign 0\n"), "the C++ parsed the shipped map:\n{}", shipped.lines().take(3).collect::<Vec<_>>().join("\n"));
    assert!(shipped.contains("control 1 2 5 1023 0 0 lamp -1 lamps wheel:1"), "the C++ parsed a control:\n{}", shipped.lines().take(12).collect::<Vec<_>>().join("\n"));
    // The Rust reader accepts the shipped map and refuses a broken one.
    let text = String::from_utf8(cases[0].clone()).unwrap();
    assert_eq!(PanelMap::parse("").unwrap_err(), "panel map: not valid JSON", "the Rust refuses the empty input");
    let map = PanelMap::parse(&text).unwrap();
    assert_eq!(map.kinds, [3, 4, 2, 1], "the shipped map's kind codes");
    assert_eq!(map.controls.len(), 137, "the shipped map's controls");
    assert_eq!(map.analog_deadband, 1, "the shipped map's analogDeadband");
    assert_eq!(map.controls[0].kind, Kind::Analog, "the first control's kind");
}
