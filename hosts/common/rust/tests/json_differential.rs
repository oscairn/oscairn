// SPDX-License-Identifier: AGPL-3.0-or-later
// Differential for hosts/common/Json.h: every value and serialized byte is compared with C++.

use oscairn_hosts_common::json::{self, Kind, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered; it is built and asked only with OSCAIRN_ORACLE set.
/// A number past an int's range is another int on x86-64 than on arm64, in both languages.
static CPP: recorded::Recorded = recorded::Recorded::new(if cfg!(target_arch = "x86_64") {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/json-x86_64.txt")
} else {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/json-arm64.txt")
});

static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("hosts-common-json-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O0", "-I"])
        .arg(manifest.join(".."))
        .arg("-I")
        .arg(root.join("core/control/third_party"))
        .arg(manifest.join("tests/json_oracle.cpp"))
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn kind(value: &Value) -> i32 {
    match value.kind() {
        Kind::Void => 0,
        Kind::Bool => 1,
        Kind::Int => 2,
        Kind::Double => 3,
        Kind::String => 4,
        Kind::Array => 5,
        Kind::Object => 6,
    }
}

enum DumpItem<'a> {
    Value(&'a Value),
    Name(&'a [u8]),
    Write(&'a Value),
}

fn dump(value: &Value, out: &mut String) {
    let mut pending = vec![DumpItem::Value(value)];
    while let Some(item) = pending.pop() {
        match item {
            DumpItem::Name(name) => out.push_str(&format!("name {}\n", hex(name))),
            DumpItem::Write(value) => {
                let mut encoded = Vec::new();
                json::write(value, &mut encoded);
                out.push_str(&format!("write {}\nend\n", hex(&encoded)));
            }
            DumpItem::Value(value) => {
                out.push_str(&format!("kind {}\n", kind(value)));
                match value.kind() {
                    Kind::Bool => out.push_str(&format!("bool {}\n", i32::from(value.as_bool()))),
                    Kind::Int | Kind::Double => {
                        out.push_str(&format!("number {} int {} text {}\n", value.as_double().to_bits(), value.as_int(), hex(&value.to_bytes())))
                    }
                    Kind::String => out.push_str(&format!("string {}\n", hex(&value.to_bytes()))),
                    Kind::Array => {
                        out.push_str(&format!("size {}\n", value.size()));
                        pending.push(DumpItem::Write(value));
                        for item in value.items().iter().rev() {
                            pending.push(DumpItem::Value(item));
                        }
                        continue;
                    }
                    Kind::Object => {
                        out.push_str(&format!("members {}\n", value.members().len()));
                        pending.push(DumpItem::Write(value));
                        for member in value.members().iter().rev() {
                            pending.push(DumpItem::Value(&member.value));
                            pending.push(DumpItem::Name(&member.name));
                        }
                        continue;
                    }
                    Kind::Void => {}
                }
                pending.push(DumpItem::Write(value));
            }
        }
    }
}

fn framed(cases: &[Vec<u8>]) -> Vec<u8> {
    let mut input = Vec::new();
    for case in cases {
        input.extend_from_slice(&(case.len() as u32).to_ne_bytes());
        input.extend_from_slice(case);
    }
    input
}

fn run(cases: &[Vec<u8>]) -> String {
    let input = framed(cases);
    CPP.text(&input, || ask_cpp(&input))
}

fn ask_cpp(input: &[u8]) -> String {
    let mut child = Command::new(&*ORACLE).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
    child.stdin.take().expect("the oracle's stdin").write_all(input).expect("writes the oracle's input");
    let output = child.wait_with_output().expect("waits for the oracle");
    assert!(output.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("the oracle's output is ASCII")
}

fn rust(cases: &[Vec<u8>]) -> String {
    let mut out = String::new();
    for case in cases {
        match json::parse(case) {
            Ok(value) => dump(&value, &mut out),
            Err(_) => out.push_str("error\nend\n"),
        }
    }
    out
}

#[test]
fn json_matches_cpp() {
    let cases: Vec<&[u8]> = vec![
        b"{}",
        b"[]",
        b" { \"a\" : [true,false,null,1,-2,1.5,1e3], \"a\":\"last\" } ",
        b"{\"s\":\"quote\\\" slash\\\\ solidus\\/ b\\b f\\f n\\n r\\r t\\t\"}",
        b"{\"s\":\"\\u0041\\u00e9\\u20ac\\ud83d\\udd25\"}",
        b"{\"s\":\"raw\x01\x7f\x80\xff\"}",
        b"{\"n\":-2147483648}",
        b"{\"n\":2147483647}",
        b"{\"n\":2147483648}",
        b"{\"n\":-2147483649}",
        b"{\"n\":-0}",
        b"{\"n\":0.000001}",
        b"{\"n\":1000000}",
        b"{\"n\":1e20}",
        b"{\"n\":1e-20}",
        b"{\"n\":1e999}",
        b"{\"n\":1e-999}",
        b"{\"n\":1e4}",
        b"{\"n\":1e5}",
        b"{\"n\":1e6}",
        b"{\"n\":1e7}",
        b"{\"n\":1e-4}",
        b"{\"n\":1e-5}",
        b"{\"n\":1e-6}",
        b"{\"n\":1.2e6}",
        b"{\"n\":1.2e-6}",
        b"{\"n\":1.2345678901234567}",
        b"{\"n\":2.2250738585072014e-308}",
        b"{\"n\":1.7976931348623157e308}",
        b"{\"n\":0.0001}",
        b"{\"n\":0.00001}",
        b"{\"n\":100000.0}",
        b"{\"n\":10000.0}",
        b"{\"n\":1200000.0}",
        b"{\"n\":123456789.0}",
        b"",
        b"null",
        b"true",
        b"{} x",
        b"[1,]",
        b"{\"a\":1,}",
        b"[01]",
        b"[1.]",
        b"[.1]",
        b"[1e]",
        b"[1e+2x]",
        b"{\"a\" 1}",
        b"{\"a\":1 \"b\":2}",
        b"{\"s\":\"\\uD800\"}",
        b"{\"s\":\"\\uDC00\"}",
        b"{\"s\":\"\\uD800\\u0041\"}",
        b"{\"s\":\"\\x\"}",
        b"{\"s\":\"unterminated}",
        b"{\"s\":\"line\nbreak\"}",
        b"{\"s\":\"nul\0byte\"}",
        b"[[[[[1]]]]]",
    ];
    let cases: Vec<Vec<u8>> = cases.into_iter().map(|case| case.to_vec()).collect();
    let expected = run(&cases);
    let actual = rust(&cases);
    assert!(expected == actual, "JSON differential:\n--- C++\n{expected}\n--- Rust\n{actual}");
}

#[test]
fn double_cast_matches_cpp_at_int_boundaries() {
    // Json.h:34 casts to int on x86; truncation happens before the range check.
    let cases: Vec<Vec<u8>> = vec![
        b"{\"n\":2147483647.5}".to_vec(),
        b"{\"n\":2147483647.999999}".to_vec(),
        b"{\"n\":2147483648.0}".to_vec(),
        b"{\"n\":-2147483648.5}".to_vec(),
        b"{\"n\":-2147483649.0}".to_vec(),
    ];
    assert_eq!(run(&cases), rust(&cases), "x86 int-cast boundary differential");
}

#[test]
fn deeply_nested_input_does_not_overflow_the_rust_stack() {
    let mut case = vec![b'['; 2048];
    case.extend_from_slice(b"0");
    case.extend(std::iter::repeat_n(b']', 2048));
    // Each depth's text again within the next: megabytes, recorded as their hash.
    let summary = |out: String| format!("{} {:016x}", out.len(), recorded::hash(out.as_bytes()));
    let expected = CPP.text("deeply nested", || summary(ask_cpp(&framed(&[case.clone()]))));
    assert_eq!(expected, summary(rust(&[case])));
}
