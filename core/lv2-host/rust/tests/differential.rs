// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The URID map's Rust port (core/lv2-host/rust/src/lib.rs) against the C++ class
// (core/lv2-host/Urids.h): the same script through both, every result compared. The C++ side is
// tests/urid_oracle.cpp, built once here with the system C++ compiler and the LV2 headers in
// OSCAIRN_LV2_INCLUDE (lilv's include directories, separated by |; ctest sets it), else the system's;
// nothing opens a device.

use oscairn_lv2_urids::{map, unmap, Urids};
use std::ffi::CStr;
use std::os::raw::c_void;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

/// The oracle, built once: the C++ map as a program reading a script from stdin.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("tests/urid_oracle.cpp");
    let urids = manifest.join(".."); // Urids.h
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("urid-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let include = std::env::var("OSCAIRN_LV2_INCLUDE").unwrap_or_default();
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O0", "-pthread"])
        .args(include.split('|').filter(|dir| !dir.is_empty()).map(|dir| format!("-I{dir}")))
        .arg("-I")
        .arg(&urids)
        .arg(&source)
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

/// The oracle's output for `script` on stdin.
fn run(script: &str) -> String {
    let mut child = Command::new(&*ORACLE).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
    let mut stdin = child.stdin.take().expect("the oracle's stdin");
    let script = script.to_string();
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        stdin.write_all(script.as_bytes())
    });
    let out = child.wait_with_output().expect("waits for the oracle");
    writer.join().expect("writes the oracle's stdin").expect("writes the oracle's stdin");
    assert!(out.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
}

/// What the Rust map prints for `script`, in the oracle's format: one result per line.
fn rust_lines(script: &str) -> String {
    let urids = Urids::new();
    let handle = &urids as *const Urids as *mut c_void;
    let mut out = String::new();
    for line in script.lines() {
        if line == "N" {
            out.push_str(&format!("{}\n", unsafe { map(handle, std::ptr::null()) }));
        } else if line == "E" {
            out.push_str(&format!("{}\n", unsafe { map(handle, c"".as_ptr()) }));
        } else if let Some(uri) = line.strip_prefix("M ") {
            let mut buf = Vec::with_capacity(uri.len() + 1);
            buf.extend_from_slice(uri.as_bytes());
            buf.push(0);
            let id = unsafe { map(handle, buf.as_ptr().cast()) };
            out.push_str(&format!("{id}\n"));
        } else if let Some(hex) = line.strip_prefix("B ") {
            let mut buf: Vec<u8> = (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex")).collect();
            buf.push(0);
            out.push_str(&format!("{}\n", unsafe { map(handle, buf.as_ptr().cast()) }));
        } else if let Some(id) = line.strip_prefix("H ") {
            let text = unsafe { unmap(handle, id.parse().expect("an id")) };
            if text.is_null() {
                out.push_str("null\n");
            } else {
                out.extend(unsafe { CStr::from_ptr(text) }.to_bytes().iter().map(|b| format!("{b:02x}")));
                out.push('\n');
            }
        } else if let Some(id) = line.strip_prefix("U ") {
            let id: u32 = id.parse().expect("an id");
            let text = unsafe { unmap(handle, id) };
            if text.is_null() {
                out.push_str("null\n");
            } else {
                out.push_str(&unsafe { CStr::from_ptr(text) }.to_string_lossy());
                out.push('\n');
            }
        }
    }
    out
}

/// The same script through both, every result compared: repeated URIs, a null and an empty URI, unmap
/// of 0, of one past the last ID and of every ID, a 4096-character URI, and a URI that is not UTF-8
/// (the C++ maps any bytes).
#[test]
fn the_map_matches_the_cpp() {
    let long = "a".repeat(4096);
    let script = format!(
        "M urn:oscairn:test:a\n\
         M urn:oscairn:test:a\n\
         M urn:oscairn:test:b\n\
         N\n\
         E\n\
         M {long}\n\
         U 0\n\
         U 5\n\
         U 1\n\
         U 2\n\
         U 3\n\
         U 4\n\
         B 75726e3aff80\n\
         B 75726e3aff80\n\
         H 5\n"
    );
    let expected = run(&script);
    let want = rust_lines(&script);
    assert!(expected == want, "the map:\n--- C++\n{expected}\n--- Rust\n{want}");
    // The oracle ran the script: the repeated URI has one ID, the null maps to 0, and unmap of 5 (one
    // past the last ID, 4) is null while unmap of 4 is the 4096-character URI.
    let lines: Vec<&str> = expected.lines().collect();
    assert_eq!(lines.len(), 15, "one result per command:\n{expected}");
    assert_eq!(&lines[0..6], &["1", "1", "2", "0", "3", "4"], "the map's IDs:\n{expected}");
    assert_eq!(lines[6], "null", "unmap of 0:\n{expected}");
    assert_eq!(lines[7], "null", "unmap of one past the last ID:\n{expected}");
    assert_eq!(lines[8], "urn:oscairn:test:a", "unmap of 1:\n{expected}");
    assert_eq!(lines[9], "urn:oscairn:test:b", "unmap of 2:\n{expected}");
    assert_eq!(lines[10], "", "unmap of 3 is the empty URI:\n{expected}");
    assert_eq!(lines[11], long, "unmap of 4 is the 4096-character URI:\n{expected}");
    assert_eq!(&lines[12..15], &["5", "5", "75726e3aff80"], "a URI that is not UTF-8 maps and comes back:\n{expected}");
}

/// The recorded `urid id` items (core/lv2-host/tests/vectors/Darwin-arm64.vectors), the map class's own
/// assignments for the URIs the host maps at its start, in that order, must come out the same. There
/// are 28 of them (two items per URI: the echo and the id).
#[test]
fn the_recorded_urid_items_match() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/vectors/Darwin-arm64.vectors");
    let data = std::fs::read(path).expect("the recorded vectors");
    // The items start after the header's "items: N" line and the blank line that follows it.
    let marker = b"items: ";
    let at = data.windows(marker.len()).position(|w| w == marker).expect("the items line") + marker.len();
    let mut pos = data[at..].iter().position(|&b| b == b'\n').expect("the end of the items line") + at + 1;
    if data.get(pos) == Some(&b'\n') {
        pos += 1;
    }
    let urids = Urids::new();
    let handle = &urids as *const Urids as *mut c_void;
    let mut compared = 0;
    while pos + 4 <= data.len() {
        let label_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let label = &data[pos..pos + label_len];
        pos += label_len;
        let value_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let value = &data[pos..pos + value_len];
        pos += value_len;
        if let Some(uri) = label.strip_prefix(b"urid id ") {
            let recorded = u32::from_le_bytes(value.try_into().expect("a 4-byte id"));
            // The label is not NUL-terminated; `map` reads a C string, so give it one.
            let mut buf = Vec::with_capacity(uri.len() + 1);
            buf.extend_from_slice(uri);
            buf.push(0);
            let mapped = unsafe { map(handle, buf.as_ptr().cast()) };
            assert_eq!(mapped, recorded, "the recorded id for {}", String::from_utf8_lossy(uri));
            compared += 1;
        }
    }
    assert_eq!(compared, 28, "the recorded urid id items");
}
