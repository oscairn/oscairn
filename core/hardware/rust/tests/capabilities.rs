// SPDX-License-Identifier: AGPL-3.0-or-later
// #23 stage 9's differential for the capabilities reader: the C++ `fromProfile`
// (core/hardware/src/capabilities.cpp) as a program reading one profile from stdin
// (tests/capabilities_oracle.cpp, built here with the system C++ compiler and the include folders
// capabilities.cpp needs, json.h from core/control/third_party where it includes it), and the Rust
// port (src/capabilities.rs) printing the same result in the same format. Every field is compared,
// floats as %.17g, so a difference in a check, a limit, a refusal text or a value fails here.

use oscairn_hardware_timeline::capabilities::{from_profile_bytes, Capabilities};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

#[path = "../../../test-support/recorded.rs"]
mod recorded;
/// What the C++ answered; it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/capabilities.txt"));

/// The oracle, built once: the C++ reader as a program reading a profile from stdin.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("tests/capabilities_oracle.cpp");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("capabilities-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    // capabilities.cpp includes <oscairn/hardware.h> (which includes kick_clap/Host.h and the clap
    // headers) and "sheredom/json.h"; these are the include folders core/CMakeLists.txt gives the
    // oscairn_hardware target.
    let core = manifest.join("../..");
    let built = Command::new(cxx)
        .args(["-std=c++17", "-O0", "-pthread"])
        .arg("-I")
        .arg(core.join("hardware/include"))
        .arg("-I")
        .arg(core.join("control/third_party"))
        .arg("-I")
        .arg(core.join("plugin-host/include"))
        .arg("-I")
        .arg(core.join("clap-host/third_party/clap/include"))
        .arg("-I")
        .arg(core.join("clap-ext/include"))
        .arg(&source)
        .arg(core.join("hardware/src/capabilities.cpp"))
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

/// The oracle's output for `profile` on stdin.
fn oracle(profile: &[u8]) -> String {
    CPP.text(profile, || ask_cpp(profile))
}

fn ask_cpp(profile: &[u8]) -> String {
    let mut child = Command::new(&*ORACLE).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
    let mut stdin = child.stdin.take().expect("the oracle's stdin");
    let profile = profile.to_vec();
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        stdin.write_all(&profile)
    });
    let out = child.wait_with_output().expect("waits for the oracle");
    writer.join().expect("writes the oracle's stdin").expect("writes the oracle's stdin");
    assert!(out.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
}

/// C's %.17g: 17 significant digits, %f when the exponent is -4 or more and less than 17, else %e,
/// with trailing zeros removed.
fn g17(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let sci = format!("{:.16e}", x); // 17 significant digits, e.g. "4.8000000000000000e7"
    let (mantissa, exponent) = sci.split_once('e').expect("the scientific form has an exponent");
    let exponent: i32 = exponent.parse().expect("the exponent is a number");
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if (-4..17).contains(&exponent) {
        let decimals = (16 - exponent).max(0) as usize;
        let mut fixed = format!("{:.*}", decimals, x.abs());
        if fixed.contains('.') {
            while fixed.ends_with('0') {
                fixed.pop();
            }
            if fixed.ends_with('.') {
                fixed.pop();
            }
        }
        out.push_str(&fixed);
    } else {
        let mut mantissa = format!("{}.{}", &digits[..1], &digits[1..]);
        while mantissa.ends_with('0') {
            mantissa.pop();
        }
        if mantissa.ends_with('.') {
            mantissa.pop();
        }
        out.push_str(&mantissa);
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

fn optional_f64(tag: &str, value: Option<f64>, out: &mut String) {
    match value {
        Some(v) => out.push_str(&format!(" {tag}={}", g17(v))),
        None => out.push_str(&format!(" {tag}=-")),
    }
}

fn optional_u32(tag: &str, value: Option<u32>, out: &mut String) {
    match value {
        Some(v) => out.push_str(&format!(" {tag}={v}")),
        None => out.push_str(&format!(" {tag}=-")),
    }
}

fn optional_u64(tag: &str, value: Option<u64>, out: &mut String) {
    match value {
        Some(v) => out.push_str(&format!(" {tag}={v}")),
        None => out.push_str(&format!(" {tag}=-")),
    }
}

fn field(tag: &str, value: &str, out: &mut String) {
    out.push_str(&format!("{tag} {}:", value.len()));
    out.push_str(value);
}

fn evidence(value: oscairn_hardware_timeline::capabilities::Evidence) -> &'static str {
    match value {
        oscairn_hardware_timeline::capabilities::Evidence::Measured => "measured",
        oscairn_hardware_timeline::capabilities::Evidence::Documented => "documented",
    }
}

/// The Rust reader's result in the oracle's format.
fn rust(capabilities: &Capabilities) -> String {
    let mut out = String::new();
    out.push_str(&format!("clocks {}\n", capabilities.clocks.len()));
    for d in &capabilities.clocks {
        field("clock", &d.id, &mut out);
        out.push_str(&format!(" rate={}", g17(d.rate)));
        optional_f64("drift", d.drift_ppm, &mut out);
        optional_u32("lead", d.lead_micros, &mut out);
        optional_u32("queue", d.queue, &mut out);
        out.push_str(&format!(" cancel={} evidence={}\n", d.cancel as u8, evidence(d.evidence)));
    }
    out.push_str(&format!("accelerators {}\n", capabilities.accelerators.len()));
    for a in &capabilities.accelerators {
        field("accelerator", &a.id, &mut out);
        out.push_str(" kind=");
        field("", &a.kind, &mut out);
        out.push_str(" abi=");
        field("", &a.abi, &mut out);
        out.push_str(" device=");
        field("", &a.device, &mut out);
        out.push_str(" firmware=");
        field("", &a.firmware.id, &mut out);
        out.push('/');
        field("", &a.firmware.version, &mut out);
        out.push_str(&format!(" operations={} banks={} regions={}", a.operations.len(), a.banks.len(), a.regions.len()));
        optional_u32("voices", a.voices, &mut out);
        optional_u32("parts", a.parts, &mut out);
        optional_u64("memory", a.memory, &mut out);
        out.push_str(" clock=");
        field("", &a.clock, &mut out);
        out.push_str(&format!(" pipeline={} offline={} evidence={}\n", a.pipeline_frames, a.offline as u8, evidence(a.evidence)));
        for o in &a.operations {
            out.push_str("operation ");
            field("", o, &mut out);
            out.push('\n');
        }
        for b in &a.banks {
            out.push_str("bank ");
            field("", b, &mut out);
            out.push('\n');
        }
        for r in &a.regions {
            out.push_str("region ");
            field("", r, &mut out);
            out.push('\n');
        }
    }
    out
}

/// The same bytes through both, the whole output compared.
fn check(profile: &[u8]) {
    let expected = oracle(profile);
    let actual = match from_profile_bytes(profile) {
        Ok(capabilities) => rust(&capabilities),
        Err(why) => format!("refused {why}\n"),
    };
    assert_eq!(actual, expected, "the Rust reader differs for {:?}", String::from_utf8_lossy(profile));
}

/// Every profile the repo ships, read from the repo by a path relative to CARGO_MANIFEST_DIR, and
/// the simulated accelerator's profile, through both.
#[test]
fn the_shipped_profiles_match() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut profiles: Vec<PathBuf> = std::fs::read_dir(root.join("hosts/common/profiles"))
        .expect("the shipped profiles")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .collect();
    profiles.sort();
    assert!(profiles.len() >= 8, "the shipped profiles are missing: {:?}", profiles);
    profiles.push(root.join("core/hardware/tests/simulated-profile.json"));
    for path in &profiles {
        let bytes = std::fs::read(path).expect("reads the profile");
        check(&bytes);
    }
}

/// The hostile variants: each check's case, each limit just inside and just past, an empty list, a
/// bad identifier or version, a duplicate key, nesting, invalid UTF-8, empty input, and the JSON
/// reader's own edges (numbers, escapes, trailing text).
#[test]
fn the_hostile_variants_match() {
    let clock = |id: &str, rate: &str| format!(r#"{{"id":"{id}","rate":{rate}}}"#);
    let accelerator = |id: &str| format!(r#"{{"id":"{id}","kind":"dsp","abi":"fam/1","operations":["fam.op/1"]}}"#);
    let hardware = |clocks: &str, accelerators: &str| format!(r#"{{"hardware":{{"clocks":{clocks},"accelerators":{accelerators}}}}}"#);
    let mut cases: Vec<Vec<u8>> = vec![Vec::new()]; // the empty input
    cases.push(b"   \n\t ".to_vec()); // whitespace only
    cases.push(b"null".to_vec());
    cases.push(b"true".to_vec());
    cases.push(b"5".to_vec());
    cases.push(b"\"text\"".to_vec());
    cases.push(b"[]".to_vec());
    cases.push(b"{}".to_vec());
    cases.push(b"{\"hardware\":null}".to_vec());
    cases.push(b"{\"hardware\":[]}".to_vec());
    cases.push(b"{\"hardware\":{}} trailing".to_vec());
    cases.push(b"{\"hardware\":{}}".to_vec());
    cases.push(b"{\"hardware\":{\"clocks\":[]}}".to_vec());
    cases.push(b"{\"hardware\":{\"clocks\":[{}]}}".to_vec());
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\",\"rate\":1}]}}".to_vec());
    // Numbers: 1e0, -0, 1.0, 1e400, 0x10, 1., .5, 01, -.
    for rate in
        ["1e0", "-0", "1.0", "1e400", "0x10", "1.", ".5", "01", "-", "1e", "1e+", "1E5", "1e-5", "1e17", "1e16", "0.1", "123456789012345678901234567890"]
    {
        cases.push(hardware(&clock("c", rate), "[]").into_bytes());
    }
    // Strings: an escaped tab, a raw tab, a raw NUL, a raw 0x01, a raw CR, a raw LF, an escaped
    // newline, a \u BMP escape, a \u surrogate pair (both rejected in id and decoded in device),
    // a double high surrogate, a lone high surrogate, a lone low surrogate, bad hex, a short \u,
    // a raw 0x7f, a raw 0xC3.
    cases.push(br#"{"hardware":{"clocks":[{"id":"a\tb","rate":1}]}}"#.to_vec());
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\tb\",\"rate\":1}]}}".to_vec()); // a raw tab
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\x00b\",\"rate\":1}]}}".to_vec()); // a raw NUL
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\xc4\x80b\",\"rate\":1}]}}".to_vec()); // a raw U+0100
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\x01b\",\"rate\":1}]}}".to_vec()); // a raw 0x01
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\rb\",\"rate\":1}]}}".to_vec()); // a raw CR
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\nb\",\"rate\":1}]}}".to_vec()); // a raw LF
    cases.push(br#"{"hardware":{"clocks":[{"id":"a\nb","rate":1}]}}"#.to_vec()); // an escaped newline
    cases.push(br#"{"hardware":{"clocks":[{"id":"\u0100","rate":1}]}}"#.to_vec()); // a \u BMP escape
    cases.push(br#"{"hardware":{"clocks":[{"id":"\uD83D\uDE00","rate":1}]}}"#.to_vec()); // a \u surrogate pair
    cases.push(br#"{"hardware":{"accelerators":[{"id":"a","kind":"dsp","abi":"fam/1","operations":["fam.op/1"],"device":"\u0100-\uD83D\uDE00"}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"accelerators":[{"id":"a","kind":"dsp","abi":"fam/1","operations":["fam.op/1"],"device":"\uD800\uD800\uDC00"}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"\ud800","rate":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"\udc00","rate":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"\u00zz","rate":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"\u00","rate":1}]}}"#.to_vec());
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\x7fb\",\"rate\":1}]}}".to_vec());
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"a\xC3b\",\"rate\":1}]}}".to_vec()); // invalid UTF-8
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"\xC3\x28\",\"rate\":1}]}}".to_vec()); // invalid UTF-8
    cases.push(b"{\"hardware\":{\"clocks\":[{\"id\":\"\xED\xA0\x80\",\"rate\":1}]}}".to_vec()); // a UTF-8 encoded surrogate
                                                                                                // A duplicate key: the first of the two is the one member returns.
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","id":"b","rate":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":1,"rate":2}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"hardware":{},"clocks":[]}}"#.to_vec());
    // Nesting: the reader has no depth limit, so both read this and refuse the field.
    cases.push(format!("{}{}{}", "{\"hardware\":{\"clocks\":", "[".repeat(1000), "]".repeat(1000) + "}}").into_bytes());
    // A missing key, an extra key, a wrong type.
    cases.push(br#"{"hardware":{"unknown":1}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":{}}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[[]]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":1,"rate":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":"1"}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a"}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"rate":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"audio","rate":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a b","rate":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":0}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":-1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":1,"driftPpm":-1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":1,"driftPpm":-0.0}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":1,"cancel":1}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":1,"evidence":"other"}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":1,"evidence":""}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":1,"evidence":"measured"}]}}"#.to_vec());
    cases.push(br#"{"hardware":{"clocks":[{"id":"a","rate":1,"extra":1}]}}"#.to_vec());
    // Each limit, just inside (distinct IDs, accepted) and just past (refused).
    let clocks = |count: usize| format!("[{}]", (0..count).map(|i| clock(&format!("c{i}"), "1")).collect::<Vec<_>>().join(","));
    cases.push(hardware(&clocks(16), "[]").into_bytes());
    cases.push(hardware(&clocks(17), "[]").into_bytes());
    cases.push(hardware("[]", &format!("[{}]", (0..16).map(|i| accelerator(&format!("a{i}"))).collect::<Vec<_>>().join(","))).into_bytes());
    cases.push(hardware("[]", &format!("[{}]", (0..17).map(|i| accelerator(&format!("a{i}"))).collect::<Vec<_>>().join(","))).into_bytes());
    cases.push(hardware("[]", &format!("[{}]", accelerator("a"))).into_bytes());
    cases.push(hardware("[]", &format!("[{},{}]", accelerator("a"), accelerator("a"))).into_bytes());
    // A clock id 63 and 64 characters.
    cases.push(hardware(&format!("[{{\"id\":\"{}\",\"rate\":1}}]", "a".repeat(63)), "[]").into_bytes());
    cases.push(hardware(&format!("[{{\"id\":\"{}\",\"rate\":1}}]", "a".repeat(64)), "[]").into_bytes());
    // leadMicros and queue, just inside and just past.
    cases.push(hardware(&clock("c", "1").replace("}", ",\"leadMicros\":10000000}"), "[]").into_bytes());
    cases.push(hardware(&clock("c", "1").replace("}", ",\"leadMicros\":10000001}"), "[]").into_bytes());
    cases.push(hardware(&clock("c", "1").replace("}", ",\"queue\":1048576}"), "[]").into_bytes());
    cases.push(hardware(&clock("c", "1").replace("}", ",\"queue\":1048577}"), "[]").into_bytes());
    cases.push(hardware(&clock("c", "1").replace("}", ",\"leadMicros\":-1}"), "[]").into_bytes());
    cases.push(hardware(&clock("c", "1").replace("}", ",\"leadMicros\":1.5}"), "[]").into_bytes());
    // The accelerator's fields: a missing key, an extra key, a wrong type, a bad kind, abi, version,
    // an empty operations list, a bad operation, each length limit, voices, parts, memory, clock,
    // pipelineFrames, offline, evidence, firmware.
    let accel = |kind: &str, abi: &str, ops: &str, fields: &str| {
        hardware("[]", &format!("[{{\"id\":\"a\",\"kind\":{kind},\"abi\":{abi},\"operations\":{ops}{fields}}}]"))
    };
    let one = |fields: &str| accel("\"dsp\"", "\"fam/1\"", "[\"fam.op/1\"]", fields);
    cases.push(one("").into_bytes());
    cases.push(one(",\"unknown\":1").into_bytes());
    cases.push(accel("\"other\"", "\"fam/1\"", "[\"fam.op/1\"]", "").into_bytes());
    cases.push(accel("\"\"", "\"fam/1\"", "[\"fam.op/1\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam\"", "[\"fam.op/1\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"Fam/1\"", "[\"fam.op/1\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"/1\"", "[\"fam.op/1\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/\"", "[\"fam.op/1\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1/2\"", "[\"fam.op/1\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1\"", "[]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1\"", "[\"other.op/1\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1\"", "[\"fam.op\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1\"", "\"fam.op/1\"", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1\"", "[\"fam.op/1\",\"fam.op/1\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1\"", "[\"a\",\"b\"]", "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1\"", &format!("[{}]", (0..256).map(|i| format!("\"fam.op{i}/1\"")).collect::<Vec<_>>().join(",")), "").into_bytes());
    cases.push(accel("\"dsp\"", "\"fam/1\"", &format!("[{}]", (0..257).map(|i| format!("\"fam.op{i}/1\"")).collect::<Vec<_>>().join(",")), "").into_bytes());
    cases.push(one(",\"banks\":[\"a\",\"a\"]").into_bytes());
    cases.push(one(",\"banks\":[{}]").into_bytes());
    cases.push(one(",\"voices\":1000000").into_bytes());
    cases.push(one(",\"voices\":1000001").into_bytes());
    cases.push(one(",\"parts\":1024").into_bytes());
    cases.push(one(",\"parts\":1025").into_bytes());
    cases.push(one(",\"memory\":1125899906842624").into_bytes());
    cases.push(one(",\"memory\":1125899906842625").into_bytes());
    cases.push(one(",\"clock\":\"c\"").into_bytes());
    cases.push(hardware(&clock("c", "1"), "[{\"id\":\"a\",\"kind\":\"dsp\",\"abi\":\"fam/1\",\"operations\":[\"fam.op/1\"],\"clock\":\"c\"}]").into_bytes());
    cases.push(one(",\"pipelineFrames\":65536").into_bytes());
    cases.push(one(",\"pipelineFrames\":65537").into_bytes());
    cases.push(one(",\"offline\":1").into_bytes());
    cases.push(one(",\"evidence\":\"measured\"").into_bytes());
    cases.push(one(",\"evidence\":\"other\"").into_bytes());
    cases.push(one(",\"firmware\":{\"id\":\"f\"}").into_bytes());
    cases.push(one(",\"firmware\":{\"id\":\"f\",\"version\":\"1\",\"extra\":1}").into_bytes());
    cases.push(one(",\"firmware\":{\"id\":\"\",\"version\":\"1\"}").into_bytes());
    cases.push(one(",\"firmware\":[]").into_bytes());
    cases.push(one(",\"device\":\"\"").into_bytes());
    cases.push(one(&format!(",\"device\":\"{}\"", "d".repeat(128))).into_bytes());
    cases.push(one(&format!(",\"device\":\"{}\"", "d".repeat(129))).into_bytes());
    cases.push(hardware("[]", "[{\"id\":\"a\",\"kind\":\"dsp\",\"abi\":\"fam/1\",\"operations\":[\"fam.op/1\"],\"id\":\"b\"}]").into_bytes());

    assert!(cases.len() >= 30, "the hostile variants are too few: {}", cases.len());
    for case in &cases {
        check(case);
    }
}
