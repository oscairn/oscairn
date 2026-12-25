// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The panel map's JSON reader against the C++ (devices/roland-fantom0/src/panel_reader.cpp's PanelMap::parse): the
// same input through both, the whole output compared. The C++'s answers are recorded (tests/recorded/map.txt);
// nothing touches a device.
//
// The map shipped then (tests/recorded/fantom-07.json) and the hostile variants below are fed to both. `parse` takes
// `&str`, so the invalid UTF-8 cases are refused at that boundary with the C++'s own text.

use oscairn_fantom_link::{Action, Field, Kind, Navigation, PanelMap};

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered (tests/recorded/map.txt, core/test-support/recorded.rs).
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/map.txt"));

/// The map shipped when the C++ answered, which both parsers read.
const MAP: &str = include_str!("recorded/fantom-07.json");

/// The oracle's output for `input` on stdin (its `parse` mode).
fn run(input: &[u8]) -> String {
    CPP.text(input)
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

/// That map, then one case per line of the C++'s refusals and limits: every require's case, the
/// string and size limits, the nesting limit, the number forms, the escapes, the UTF-8 and the
/// duplicate keys.
fn cases() -> Vec<Vec<u8>> {
    let text = MAP.to_owned();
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
    // Numbered buttons and BANK (#21): the number's limits and place, and what neither takes.
    for navigate in [
        r#"{ "action": "number", "number": 1 }"#,
        r#"{ "action": "number", "number": 16 }"#,
        r#"{ "action": "number", "number": 0 }"#,
        r#"{ "action": "number", "number": 17 }"#,
        r#"{ "action": "number", "number": 1.5 }"#,
        r#"{ "action": "number" }"#,
        r#"{ "action": "number", "number": 1, "pane": 0 }"#,
        r#"{ "action": "number", "number": 1, "steps": 1 }"#,
        r#"{ "action": "bank" }"#,
        r#"{ "action": "bank", "number": 1 }"#,
        r#"{ "action": "bank", "pane": 0 }"#,
        r#"{ "action": "confirm", "number": 1 }"#,
    ] {
        cases.push(with_controls(&text, &format!(r#"{{ "kind": "switch", "id": 200, "control": "b:1", "navigate": {navigate} }}"#)));
    }
    cases.push(changed(&text, "{ \"action\": \"move\", \"pane\": 0 }", "{ \"action\": \"number\", \"number\": 1 }"));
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
        // The C++ was gone before `library` came (#275): its refusal names the actions it knew.
        let expected = run(input).replace("apps, number or bank", "apps, number, bank or library");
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

/// SINGLE TONE goes to the Library and back (#275); the action takes no steps and no number, as `apps`.
#[test]
fn the_shipped_map_goes_to_the_library() {
    let text = include_str!("../../panels/fantom-07.json");
    let map = PanelMap::parse(text).expect("the shipped map");
    let single = map.controls.iter().find(|c| c.control == "singleTone").expect("SINGLE TONE");
    assert!(single.mapped);
    assert_eq!(single.navigate, Some(Navigation { action: Action::Library, pane: -1, steps: 1 }));
    for more in [r#""steps": 1"#, r#""number": 1"#] {
        let bad = String::from_utf8(changed(text, r#"{ "action": "library" }"#, &format!(r#"{{ "action": "library", {more} }}"#))).unwrap();
        assert!(PanelMap::parse(&bad).is_err(), "{more}");
    }
}

/// CURSOR LEFT and RIGHT are the third pane's, which is the UI's top bar (#856): the only way there that leaves a list's
/// cursor where it is.
#[test]
fn the_shipped_map_reaches_the_top_bar() {
    let map = PanelMap::parse(include_str!("../../panels/fantom-07.json")).expect("the shipped map");
    let navigate = |name: &str| map.controls.iter().find(|c| c.control == name).and_then(|c| c.navigate);
    assert_eq!(navigate("cursorLeft"), Some(Navigation { action: Action::Move, pane: 2, steps: -1 }));
    assert_eq!(navigate("cursorRight"), Some(Navigation { action: Action::Move, pane: 2, steps: 1 }));
}

/// Where a sprung control rests (#860), which the C++ never read: the shipped map's, and what is refused.
#[test]
fn a_sprung_control_says_where_it_rests() {
    let text = include_str!("../../panels/fantom-07.json").to_owned();
    let rests = |text: &str| PanelMap::parse(text).map(|m| m.controls.into_iter().filter_map(|c| Some((c.control, c.rest?))).collect::<Vec<_>>());
    let shipped = [("wheel:1", 0.5), ("lever:1", 0.5), ("lever:2", 0.0), ("footswitch:1", 0.0)].map(|(c, r)| (c.to_string(), r));
    assert_eq!(rests(&text).unwrap(), shipped);
    let refused = |rest: &str| rests(&text.replacen("\"rest\": 0.5", rest, 1)).unwrap_err();
    assert!(refused("\"rest\": 1.5").contains("a control's rest"), "{}", refused("\"rest\": 1.5"));
    assert!(refused("\"rest\": \"up\"").contains("a control's rest"));
    let switch = String::from_utf8(with_controls(&text, r#"{ "kind": "switch", "id": 200, "control": "b:1", "rest": 0 }"#)).unwrap();
    assert!(rests(&switch).unwrap_err().contains("only an analog control has a rest"));
}
