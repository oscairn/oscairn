// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The Patch's Rust port (core/lv2-host/rust/src/patch.rs) against the C++ class
// (core/lv2-host/Patch.h): the same script through both, every result compared. The C++ side is
// tests/patch_oracle.cpp, built once here with the system C++ compiler and lilv's include
// directories in OSCAIRN_LV2_INCLUDE (separated by |; ctest sets it) and lilv's library directory in
// OSCAIRN_LV2_LIB, else the include's parent; nothing opens a device.
//
// The oracle loads the bundle the test writes from tests/manifest.ttl.in and tests/fixture.ttl, so
// the properties are the fixture's two writable ones, in the C++ constructor's order. The Rust side
// builds `Patch::new` from the oracle's own `properties` output, so both map the same URIs in the
// same order and the forged bytes are comparable.

use oscairn_lv2_urids::patch::{FilePath, Packet, Patch, PropertyInfo, PropertyType, PropertyValue};
use oscairn_lv2_urids::Urids;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

/// The IDs the C++ constructor's map assigns before the properties: the 18 `lv2_atom_forge_init`
/// maps in its order (`lv2/atom/forge.h:152-170`), then Set, Get, Put, property, value, body
/// (`Patch.h:89-91`); Object, Blank and URID are already mapped, so the properties start at 25.
const FIRST_PROPERTY: u32 = 25;
const OBJECT: u32 = 9;
const BLANK: u32 = 1;
const URID: u32 = 17;
const SET: u32 = 19;
const PUT: u32 = 21;
const PROPERTY: u32 = 22;
const VALUE: u32 = 23;
const BODY: u32 = 24;
const BOOL: u32 = 2;
const INT: u32 = 6;
const LONG: u32 = 7;
const FLOAT: u32 = 5;
const DOUBLE: u32 = 4;
const STRING: u32 = 14;
const PATH: u32 = 10;

/// How the oracle links lilv: OSCAIRN_LV2_LIBS (the build's own link libraries, separated by |; ctest sets it,
/// and a distribution may name the library liblilv-0), else `-L<lib> -llilv`.
fn link_args(lib: &str) -> Vec<String> {
    match std::env::var("OSCAIRN_LV2_LIBS") {
        Ok(libs) if !libs.is_empty() => libs.split('|').filter(|l| !l.is_empty()).map(String::from).collect(),
        _ => vec![format!("-L{lib}"), "-llilv".into()],
    }
}

/// The oracle, built once: the C++ Patch as a program reading a script from stdin.
static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("tests/patch_oracle.cpp");
    let lv2 = manifest.join(".."); // Patch.h and Urids.h
    let host = manifest.join("../../plugin-host/include"); // oscairn/plugin_host.h
    let clap = manifest.join("../../clap-host/third_party/clap/include"); // clap/clap.h, which plugin_host.h includes
    let ext = manifest.join("../../clap-ext/include"); // oscairn-clap/sound-contexts.h, which plugin_host.h includes
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("patch-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let include = std::env::var("OSCAIRN_LV2_INCLUDE").unwrap_or_default();
    let lib = std::env::var_os("OSCAIRN_LV2_LIB").map_or_else(
        || {
            include
                .split('|')
                .find(|dir| !dir.is_empty())
                .map_or_else(String::new, |dir| PathBuf::from(dir).parent().unwrap().join("lib").to_string_lossy().into_owned())
        },
        |lib| lib.to_string_lossy().into_owned(),
    );
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O0", "-pthread"])
        .args(include.split('|').filter(|dir| !dir.is_empty()).map(|dir| format!("-I{dir}")))
        .arg("-I")
        .arg(&lv2)
        .arg("-I")
        .arg(&host)
        .arg("-I")
        .arg(&clap)
        .arg("-I")
        .arg(&ext)
        .arg(&source)
        .args(link_args(&lib))
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

/// A bundle the oracle loads: tests/manifest.ttl.in with its @-variables filled as
/// tests/CMakeLists.txt fills them, and tests/fixture.ttl with `extra` appended. The default bundle
/// is the fixture unchanged.
fn bundle(extra: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // CMake's CMAKE_SHARED_MODULE_SUFFIX is .so on macOS and Linux and .dll on Windows; Rust's
    // DLL_SUFFIX is .dylib on macOS, so the suffix is mapped.
    let suffix = if cfg!(windows) { ".dll" } else { ".so" };
    let bundle = std::env::temp_dir().join(format!("oscairn-patch-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&bundle).expect("the bundle directory");
    let manifest_ttl = std::fs::read_to_string(manifest.join("../tests/manifest.ttl.in")).expect("reads tests/manifest.ttl.in");
    std::fs::write(bundle.join("manifest.ttl"), manifest_ttl.replace("@CMAKE_SHARED_MODULE_SUFFIX@", suffix)).expect("writes the bundle's manifest.ttl");
    let fixture = std::fs::read_to_string(manifest.join("../tests/fixture.ttl")).expect("reads tests/fixture.ttl");
    std::fs::write(bundle.join("fixture.ttl"), format!("{fixture}{extra}")).expect("writes the bundle's fixture.ttl");
    bundle
}

static BUNDLE: LazyLock<PathBuf> = LazyLock::new(|| bundle(""));

/// A bundle with a third writable property, typed Path by this RDF. The fixture's own two writable
/// properties are Float and String, so a FilePath value fails the type check on both sides before
/// request's Path arm runs; the C++ constructor reads this property's type from the bundle and the
/// Rust side takes it from the oracle's own `properties` output.
static PATH_BUNDLE: LazyLock<PathBuf> = LazyLock::new(|| {
    bundle("\n@prefix patch: <http://lv2plug.in/ns/ext/patch#> .\n<urn:oscairn:test:state> patch:writable <urn:oscairn:test:file> .\n<urn:oscairn:test:file> rdfs:range atom:Path; rdfs:label \"File\" .\n")
});

/// The oracle's output for `script` on stdin, with the bundle at `bundle`.
fn run_oracle(bundle: &std::path::Path, script: &str) -> String {
    let mut child = Command::new(&*ORACLE).arg(bundle).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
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

/// The properties the oracle printed, in its order.
fn parse_properties(out: &str) -> Vec<PropertyInfo> {
    let mut properties = Vec::new();
    for line in out.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 6 || fields[0] != "p" {
            continue;
        }
        properties.push(PropertyInfo {
            uri: fields[1].to_string(),
            name: fields[2].to_string(),
            type_: match fields[3] {
                "0" => PropertyType::Unknown,
                "1" => PropertyType::Bool,
                "2" => PropertyType::Int,
                "3" => PropertyType::Long,
                "4" => PropertyType::Float,
                "5" => PropertyType::Double,
                "6" => PropertyType::String,
                "7" => PropertyType::Path,
                other => panic!("unknown property type {other}"),
            },
            readable: fields[4] == "1",
            writable: fields[5] == "1",
        });
    }
    properties
}

fn push_hex(out: &mut String, bytes: &[u8]) {
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    push_hex(&mut out, bytes);
    out
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex")).collect()
}

/// What the Rust Patch prints for `script`, in the oracle's format.
fn run_rust(properties: &[PropertyInfo], script: &str) -> String {
    let urids = Urids::new();
    let mut patch = Patch::new(properties.to_vec(), &urids);
    let mut out = String::new();
    let mut port_bytes = 4096u32;
    for line in script.lines() {
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        match command {
            "port" => port_bytes = rest.parse().expect("the port bytes"),
            "properties" => {
                for info in patch.properties() {
                    out.push_str(&format!("p\t{}\t{}\t{}\t{}\t{}\n", info.uri, info.name, info.type_ as i32, info.readable as i32, info.writable as i32));
                }
            }
            "request" => {
                let (uri, rest) = rest.split_once(' ').expect("a request's uri");
                let (kind, rest) = rest.split_once(' ').unwrap_or((rest, ""));
                let value = match kind {
                    "g" => None,
                    "b" => Some(PropertyValue::Bool(rest.parse::<i32>().expect("a bool") != 0)),
                    "i" => Some(PropertyValue::Int(rest.parse().expect("an int"))),
                    "l" => Some(PropertyValue::Long(rest.parse().expect("a long"))),
                    "f" => Some(PropertyValue::Float(f32::from_bits(u32::from_str_radix(rest, 16).expect("float bits")))),
                    "d" => Some(PropertyValue::Double(f64::from_bits(u64::from_str_radix(rest, 16).expect("double bits")))),
                    "s" | "P" => {
                        let text = rest.split_once(':').map(|(_, text)| text).unwrap_or("");
                        if kind == "s" {
                            Some(PropertyValue::String(text.to_string()))
                        } else {
                            Some(PropertyValue::Path(FilePath { value: text.to_string() }))
                        }
                    }
                    other => panic!("unknown kind {other}"),
                };
                out.push_str(&format!("r {}\n", patch.request(uri, value.as_ref(), port_bytes) as i32));
            }
            "pending" => out.push_str(&format!("n {}\n", patch.pending())),
            "pop" => {
                let mut packet = Packet::default();
                if patch.pop(&mut packet) {
                    out.push_str("o ");
                    push_hex(&mut out, &packet.bytes[..packet.size as usize]);
                    out.push('\n');
                } else {
                    out.push_str("o -\n");
                }
            }
            "clear" => {
                patch.clear();
                out.push_str("c\n");
            }
            "collect" => out.push_str(&format!("c {}\n", patch.collect(&unhex(rest)) as i32)),
            "service" => out.push_str(&format!("e {}\n", patch.service())),
            "value" => match patch.value(rest) {
                Some(PropertyValue::Bool(v)) => out.push_str(&format!("v b {}\n", v as i32)),
                Some(PropertyValue::Int(v)) => out.push_str(&format!("v i {v}\n")),
                Some(PropertyValue::Long(v)) => out.push_str(&format!("v l {v}\n")),
                Some(PropertyValue::Float(v)) => out.push_str(&format!("v f {:x}\n", v.to_bits())),
                Some(PropertyValue::Double(v)) => out.push_str(&format!("v d {:x}\n", v.to_bits())),
                Some(PropertyValue::String(v)) => out.push_str(&format!("v s {}:{v}\n", v.len())),
                Some(PropertyValue::Path(v)) => out.push_str(&format!("v P {}:{}\n", v.value.len(), v.value)),
                None => out.push_str("v -\n"),
            },
            other => panic!("unknown command {other}"),
        }
    }
    out
}

/// An atom with `type_` and `body`.
fn atom(type_: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(body.len() as u32).to_ne_bytes());
    out.extend_from_slice(&type_.to_ne_bytes());
    out.extend_from_slice(body);
    out
}

/// An object atom with `otype` and `(key, value)` fields, each value padded to 8 bytes.
fn object(otype: u32, fields: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0u32.to_ne_bytes());
    body.extend_from_slice(&otype.to_ne_bytes());
    for (key, value) in fields {
        body.extend_from_slice(&key.to_ne_bytes());
        body.extend_from_slice(&0u32.to_ne_bytes());
        body.extend_from_slice(value);
        while body.len() % 8 != 0 {
            body.push(0);
        }
    }
    atom(OBJECT, &body)
}

/// The same script through both, every result compared.
fn compare(bundle: &std::path::Path, script: &str) {
    let script = format!("properties\n{script}");
    let expected = run_oracle(bundle, &script);
    let actual = run_rust(&parse_properties(&expected), &script);
    assert_eq!(expected, actual, "the patch:\n--- C++\n{expected}\n--- Rust\n{actual}");
}

#[test]
fn the_patch_matches_the_cpp_for_requests() {
    let file = BUNDLE.join("fixture.ttl");
    let missing = BUNDLE.join("missing.txt");
    let file = file.display();
    let missing = missing.display();
    let bundle = BUNDLE.display();
    let text = "x".repeat(2048);
    let too_long = "y".repeat(2049);
    compare(
        &BUNDLE,
        &format!(
            "port 4096\n\
         request urn:oscairn:test:value g\npop\npending\n\
         request urn:oscairn:test:value b 1\npop\n\
         request urn:oscairn:test:value i -7\npop\n\
         request urn:oscairn:test:value l 1234567890123\npop\n\
         request urn:oscairn:test:value f 3f800000\npop\n\
         request urn:oscairn:test:value d 3ff0000000000000\npop\n\
         request urn:oscairn:test:value s 5:hello\npop\n\
         request urn:oscairn:test:value P {file}:{file}\npop\n\
         request urn:oscairn:test:text g\npop\n\
         request urn:oscairn:test:text b 1\npop\n\
         request urn:oscairn:test:text i 3\npop\n\
         request urn:oscairn:test:text l 3\npop\n\
         request urn:oscairn:test:text f 3f800000\npop\n\
         request urn:oscairn:test:text d 3ff0000000000000\npop\n\
         request urn:oscairn:test:text s 5:hello\npop\n\
         request urn:oscairn:test:text P {file}:{file}\npop\n\
         request urn:oscairn:test:value f 7fc00000\n\
         request urn:oscairn:test:value f 7f800000\n\
         request urn:oscairn:test:value f ff800000\n\
         request urn:oscairn:test:value d 7ff8000000000000\n\
         request urn:oscairn:test:value d 7ff0000000000000\n\
         request urn:oscairn:test:text s 2048:{text}\npop\n\
         request urn:oscairn:test:text s 2049:{too_long}\n\
         request urn:oscairn:test:text s 3:a\0b\n\
         request urn:oscairn:test:text s 0:\npop\n\
         request urn:oscairn:test:value P {missing}:{missing}\n\
         request urn:oscairn:test:value P {bundle}:{bundle}\n\
         request urn:oscairn:test:unknown g\n\
         port 64\nrequest urn:oscairn:test:value g\n\
         port 63\nrequest urn:oscairn:test:value g\n\
         port 88\nrequest urn:oscairn:test:value b 1\npop\n\
         port 87\nrequest urn:oscairn:test:value b 1\n\
         port 4096\n",
        ),
    );
}

#[test]
fn the_patch_matches_the_cpp_for_path_requests() {
    let file = PATH_BUNDLE.join("fixture.ttl");
    let missing = PATH_BUNDLE.join("missing.txt");
    let file = file.display();
    let missing = missing.display();
    let bundle = PATH_BUNDLE.display();
    compare(
        &PATH_BUNDLE,
        &format!(
            "port 4096\n\
         request urn:oscairn:test:file g\npop\n\
         request urn:oscairn:test:file P {file}:{file}\npop\n\
         request urn:oscairn:test:file P {missing}:{missing}\n\
         request urn:oscairn:test:file P {bundle}:{bundle}\n\
         request urn:oscairn:test:file s 5:hello\n\
         request urn:oscairn:test:file P {bundle}:{bundle}\n\
         request urn:oscairn:test:file P {file}:{file}\npop\n\
         port 4096\n",
        ),
    );
}

#[test]
fn the_patch_matches_the_cpp_for_the_queue() {
    let mut script = String::new();
    for _ in 0..33 {
        script.push_str("request urn:oscairn:test:value g\n");
    }
    script.push_str("pending\n");
    for _ in 0..33 {
        script.push_str("pop\n");
    }
    script.push_str("pending\npop\nclear\npending\npop\n");
    compare(&BUNDLE, &script);
}

#[test]
fn the_patch_matches_the_cpp_for_collected_sets() {
    let value = FIRST_PROPERTY;
    let text = FIRST_PROPERTY + 1;
    let mut script = String::new();
    // A valid Set of each type, and the value each leaves behind.
    for body in [
        atom(BOOL, &1u32.to_ne_bytes()),
        atom(INT, &(-7i32).to_ne_bytes()),
        atom(LONG, &1234567890123i64.to_ne_bytes()),
        atom(FLOAT, &1.5f32.to_bits().to_ne_bytes()),
        atom(DOUBLE, &1.5f64.to_bits().to_ne_bytes()),
    ] {
        let set = object(SET, &[(PROPERTY, atom(URID, &value.to_ne_bytes())), (VALUE, body)]);
        script.push_str(&format!("collect {}\nservice\nvalue urn:oscairn:test:value\nclear\n", hex(&set)));
    }
    // A string with only zero padding is accepted; hidden text after the NUL is not.
    for body in [atom(STRING, b"a\0\0"), atom(STRING, b"a\0b\0"), atom(STRING, b"abc"), atom(PATH, b"a\0\0")] {
        let set = object(SET, &[(PROPERTY, atom(URID, &text.to_ne_bytes())), (VALUE, body)]);
        script.push_str(&format!("collect {}\nservice\nvalue urn:oscairn:test:text\nclear\n", hex(&set)));
    }
    // A wrong property type, an unadvertised property, and each size check just past the end.
    let wrong = object(SET, &[(PROPERTY, atom(STRING, b"a\0")), (VALUE, atom(STRING, b"a\0"))]);
    let unknown = object(SET, &[(PROPERTY, atom(URID, &999u32.to_ne_bytes())), (VALUE, atom(INT, &1i32.to_ne_bytes()))]);
    let short = atom(OBJECT, &7u32.to_ne_bytes());
    let mut remaining = vec![0u8; 8];
    remaining.extend_from_slice(&[0u8; 15]);
    let remaining = atom(OBJECT, &remaining);
    let mut past = vec![0u8; 8];
    past.extend_from_slice(&PROPERTY.to_ne_bytes());
    past.extend_from_slice(&0u32.to_ne_bytes());
    past.extend_from_slice(&8u32.to_ne_bytes());
    past.extend_from_slice(&STRING.to_ne_bytes());
    past.extend_from_slice(&[0u8; 8]);
    let past = atom(OBJECT, &past);
    for bytes in [wrong, unknown, short, remaining, past] {
        script.push_str(&format!("collect {}\nservice\n", hex(&bytes)));
    }
    // A Put whose body is an object, and one whose body is the wrong type.
    let put = object(PUT, &[(BODY, object(BLANK, &[(value, atom(FLOAT, &2.5f32.to_bits().to_ne_bytes()))]))]);
    let bad_body = object(PUT, &[(BODY, atom(STRING, b"a\0"))]);
    script.push_str(&format!(
        "collect {}\nservice\nvalue urn:oscairn:test:value\nclear\ncollect {}\nservice\nvalue urn:oscairn:test:value\n",
        hex(&put),
        hex(&bad_body)
    ));
    compare(&BUNDLE, &script);
}

#[test]
fn the_patch_matches_the_cpp_for_one_request() {
    compare(&BUNDLE, "request urn:oscairn:test:value g\npending\npop\n");
}

#[test]
fn collect_refuses_a_short_atom_without_panicking() {
    let patch = Patch::new(Vec::new(), &Urids::new());
    for len in [0, 1, 3, 4, 7] {
        assert!(!patch.collect(&vec![0u8; len]), "a {len}-byte atom is refused");
    }
    // A declared size past the end of the slice is refused; the same atom with its bytes is taken.
    let mut atom = 8u32.to_ne_bytes().to_vec();
    atom.extend_from_slice(&[0u8; 4]);
    assert!(!patch.collect(&atom), "an 8-byte atom that declares 8 bytes is refused");
    atom.extend_from_slice(&[0u8; 8]);
    assert!(patch.collect(&atom), "the same atom with its 8 bytes is taken");
}
