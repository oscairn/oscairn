// SPDX-License-Identifier: AGPL-3.0-or-later
// Differential for Profile.cpp, DesktopProfile.cpp and SessionSetup.cpp (profile_oracle.cpp): every field of every profile,
// what the Session is told and what the engine is given.

use oscairn_audio_host::channel_map::AudioConfiguration;
use oscairn_audio_host::json::{self, Value};
use oscairn_audio_host::profile::BUILT_INS;
use oscairn_control::session::Session;
use oscairn_hosts_common::desktop_profile::load_profile;
use oscairn_hosts_common::profile::{read_profile, Profile};
use oscairn_hosts_common::session_setup::{apply_device_profile, read_capture_seconds, set_up_session, write_capture_seconds};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered; it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/profile.txt"));

/// What applyDeviceProfile answered: which readers a build has is told in it (OSCAIRN_ROLAND_FANTOM0, the input keys on Linux alone).
static APPLIED: recorded::Recorded = recorded::Recorded::new(if !cfg!(feature = "roland-fantom0") {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/apply.txt")
} else if cfg!(target_os = "linux") {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/apply-fantom0-linux.txt")
} else {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/apply-fantom0-other.txt")
});

static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // A folder of its own beside the tests, for the Apps folder the C++ finds beside the program.
    let target = std::env::current_exe().unwrap().parent().unwrap().join("hosts-common-profile-oracle");
    std::fs::create_dir_all(&target).unwrap();
    let mut data = String::from("#pragma once\n#include <string_view>\nnamespace ProfileData { struct Profile { const char* name; std::string_view json; }; inline constexpr Profile all[] = {\n");
    for (id, json) in BUILT_INS {
        writeln!(data, "{{\"{id}\", R\"oscairn_json({json})oscairn_json\"}},").unwrap();
    }
    std::fs::write(target.join("ProfileData.h"), data + "}; }\n").unwrap();
    let out = target.join("oracle");
    let mut build = Command::new(std::env::var("CXX").unwrap_or_else(|_| "c++".into()));
    build.args(["-std=c++20", "-O0", "-pthread", "-ffunction-sections", "-fdata-sections"]);
    if cfg!(feature = "roland-fantom0") {
        build.arg("-DOSCAIRN_ROLAND_FANTOM0=1");
    }
    build.arg("-I").arg(manifest.join("tests/shim")).arg("-I").arg(&target);
    let root = manifest.join("../../..");
    for include in [
        "control/include",
        "control/third_party",
        "engine/include",
        "plugin-host/include",
        "hardware/include",
        "clap-ext/include",
        "clap-host/third_party/clap/include",
    ] {
        build.arg("-I").arg(root.join("core").join(include));
    }
    build.arg(manifest.join("tests/profile_oracle.cpp")).arg(root.join("core/hardware/src/capabilities.cpp"));
    for source in ["Profile.cpp", "DesktopProfile.cpp", "SessionSetup.cpp", "AppManifest.cpp"] {
        build.arg(manifest.join("..").join(source));
    }
    build.arg(if cfg!(target_os = "macos") { "-Wl,-dead_strip" } else { "-Wl,--gc-sections" });
    let built = build.arg("-o").arg(&out).output().expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}", String::from_utf8_lossy(&built.stderr));
    out
});

fn oracle(args: &[&str]) -> Command {
    let mut command = Command::new(&*ORACLE);
    command.args(args);
    clear_environment(&mut command);
    command
}

/// What apply_device_profile sets, so that this process's own environment does not win.
fn clear_environment(command: &mut Command) {
    for name in ENVIRONMENT {
        command.env_remove(format!("OSCAIRN_{name}"));
    }
}

fn answer(command: &mut Command) -> String {
    let output = command.output().expect("runs");
    assert!(output.status.success(), "{command:?} fails: {}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// What the C++ answers to `arguments`, which it reads `files` for (one may be missing, or no file at all).
fn cpp(arguments: &[&str], files: &[&Path]) -> String {
    let own = if arguments[1..].iter().any(|name| ["", "desktop"].contains(name)) { this_computer() } else { Vec::new() };
    recorded::unmarked(&CPP.text(question(arguments, files), || recorded::marked(&answer(&mut oracle(arguments)), &own)), &own)
}

/// What the C++ answers for the desktop profile that is this computer's own (desktop_differential.rs compares it), and the
/// budgets that follow from its memory: 80 % for a Performance, a margin of 5 %.
fn this_computer() -> Vec<(String, &'static str)> {
    let profile = load_profile("desktop").unwrap();
    let (os, cpu) = (hex(profile.platform.os.as_bytes()), hex(profile.platform.cpu.as_bytes()));
    let bytes = u64::try_from(profile.compute.memory).unwrap() << 20;
    let (budget, margin) = (bytes * 4 / 5, bytes / 20);
    vec![
        (format!("platform {os} {cpu} "), "platform PLATFORM "),
        (format!("compute {} 0 {} ", profile.compute.cores, profile.compute.memory), "compute COMPUTE "),
        (format!(" {budget} 0 {margin}\n"), " BUDGET 0 MARGIN\n"),
        (format!("budget 0.90000000000000002220 {budget} "), "budget 0.90000000000000002220 BUDGET "),
    ]
}

fn question(arguments: &[&str], files: &[&Path]) -> Vec<u8> {
    let files: Vec<Vec<u8>> = files.iter().map(|file| std::fs::read(file).unwrap_or_default()).collect();
    [arguments.join("\n").as_bytes(), b"\n", &files.join(&b'\n')].concat()
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(name: &str) -> Self {
        let path = recorded::folder(&format!("profile-{name}"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A value as profile_oracle.cpp's put prints it.
trait Put {
    fn put(&self, out: &mut String);
}
fn hex(bytes: &[u8]) -> String {
    let digit = |n: u8| char::from(b"0123456789abcdef"[usize::from(n)]);
    std::iter::once('=').chain(bytes.iter().flat_map(|b| [digit(b >> 4), digit(b & 15)])).collect()
}
impl Put for String {
    fn put(&self, out: &mut String) {
        *out += " ";
        *out += &hex(self.as_bytes());
    }
}
macro_rules! put_number {
    ($($t:ty)*) => { $(impl Put for $t { fn put(&self, out: &mut String) { write!(out, " {self}").unwrap(); } })* };
}
put_number!(i32 u16 u32 u64);
impl Put for bool {
    fn put(&self, out: &mut String) {
        i32::from(*self).put(out);
    }
}
impl Put for f64 {
    fn put(&self, out: &mut String) {
        if self.is_nan() {
            *out += " nan"
        } else {
            write!(out, " {:x}", self.to_bits()).unwrap()
        }
    }
}
impl<T: Put> Put for Option<T> {
    fn put(&self, out: &mut String) {
        match self {
            Some(v) => v.put(out),
            None => *out += " none",
        }
    }
}
impl<T: Put, const N: usize> Put for [T; N] {
    fn put(&self, out: &mut String) {
        self.iter().for_each(|v| v.put(out));
    }
}
impl<T: Put> Put for Vec<T> {
    fn put(&self, out: &mut String) {
        *out += " [";
        self.iter().for_each(|v| v.put(out));
        *out += " ]";
    }
}
impl<A: Put, B: Put> Put for (A, B) {
    fn put(&self, out: &mut String) {
        self.0.put(out);
        self.1.put(out);
    }
}
macro_rules! line {
    ($out:expr, $label:expr, $($v:expr),* $(,)?) => {{ *$out += $label; $(Put::put(&$v, $out);)* *$out += "\n"; }};
}

fn dump_options(out: &mut String, a: &AudioConfiguration) {
    let keys: Vec<_> = a.input_key_map.iter().map(|(code, function)| (*code, function.clone())).collect();
    line!(
        out,
        "options",
        a.input_device,
        a.output_device,
        a.inputs,
        a.outputs,
        a.explicit_outputs,
        a.buffer_frames,
        a.device_channels,
        a.sample_rate,
        a.panel_device,
        a.panel_map,
        a.keyboard_device,
        a.keyboard_local_off,
        a.input_keys,
        keys
    );
}

fn dump(p: &Profile) -> String {
    let mut text = String::new();
    let out = &mut text;
    line!(out, "id", p.base.id, p.base.name);
    line!(out, "platform", p.platform.os, p.platform.cpu, p.platform.runtime, p.platform.board);
    let c = &p.compute;
    line!(
        out,
        "compute",
        c.cores,
        c.realtime_cores,
        c.memory,
        c.storage,
        c.os_memory,
        c.performance_memory,
        c.audio_thread_cores,
        c.worker_allowance,
        c.worker_spin,
        c.worker_deadline,
        c.deadline_slack,
        c.plugin_hosts,
        c.own_host,
        c.capture_seconds,
        c.capture_buffer_max,
        c.available_memory,
        c.workers,
        c.worker_extra_block,
        c.engine_audio_cores,
        c.worker_audio_cores,
        c.reserved_app_memory
    );
    let a = &p.audio;
    line!(
        out,
        "audio",
        a.inputs,
        a.outputs,
        a.rates,
        a.block,
        a.headphones,
        a.device.name,
        a.device.channels,
        a.device.rate,
        a.device.outputs,
        a.device.inputs
    );
    for g in &p.base.controls {
        line!(out, "control", g.kind, g.count, g.role, g.paging, g.modes, g.functions, g.follows, g.rest, g.target);
        for r in &g.rows {
            line!(out, "row", r.name, r.bank);
        }
        let m = &g.midi;
        if m.channel != 0 {
            line!(out, "message", m.port, m.channel, m.channels, m.cc, m.notes, m.pitch_bend, m.pressure, m.encodings, m.steps, m.button, m.feedback);
        }
    }
    for s in &p.screens {
        line!(out, "screen", s.width, s.height, s.touch, s.surface, s.layout, s.diagonal, s.theme, s.text_entry, s.density(), f64::from(s.scale()));
    }
    line!(out, "midi", p.midi.din, p.midi.usb_device, p.midi.usb_host);
    for o in &p.base.midi.ports {
        line!(out, "port", o.name, o.index, o.protocol, o.ignore, o.display);
    }
    line!(out, "cv", p.cv.inputs, p.cv.outputs);
    line!(out, "panel", p.panel.protocol, p.panel.device, p.panel.map);
    line!(out, "keyboard", p.keyboard.protocol, p.keyboard.device, p.keyboard.local_off);
    line!(out, "inputKeys", p.input_keys.protocol, p.input_keys.name, p.input_keys.keys);
    for h in &p.hardware.accelerators {
        line!(
            out,
            "accelerator",
            h.id,
            h.kind,
            h.abi,
            h.device,
            h.firmware.id,
            h.firmware.version,
            h.operations,
            h.banks,
            h.regions,
            h.voices,
            h.parts,
            h.memory,
            h.clock,
            h.pipeline_frames,
            h.offline,
            h.evidence as i32
        );
    }
    for k in &p.hardware.clocks {
        line!(out, "clock", k.id, k.rate, k.drift_ppm, k.lead_micros, k.queue, k.cancel, k.evidence as i32);
    }
    line!(out, "network", p.network.ethernet, p.network.wifi, p.battery);
    line!(out, "flags", p.on_screen_keyboard, p.roland_next_boot, p.hide_official);
    line!(out, "install", p.install.method, p.install.update, p.install.user_data, p.install.systems);
    line!(out, "apps", p.reliability, p.apps, p.always_available, p.estimated);
    for r in &p.repositories {
        line!(out, "repository", r.address, r.key, r.name);
    }
    line!(out, "budget", p.cpu_budget(), p.memory_budget(), p.memory_classes(), p.memory_margin());
    let mut audio = AudioConfiguration::default();
    p.configure_audio(&mut audio).unwrap();
    dump_options(out, &audio);
    text
}

/// An error as C++'s what() gives it: to its first NUL.
fn answered(result: Result<String, String>) -> String {
    result.unwrap_or_else(|e| format!("error {}\n", hex(e.split('\0').next().unwrap().as_bytes()))) + "end\n"
}

/// Every section and field, the optional ones too.
const FULL: &str = r#"{ "format": "oscairn.profile", "version": 2, "id": "full.device-1", "name": "Full \u00e9",
  "platform": { "os": "linux", "cpu": "arm64", "board": "b" },
  "compute": { "cores": 4, "realtimeCores": 2, "memory": 4096, "storage": 8, "osMemory": 300, "performanceMemory": 900, "audioThreadCores": [1, 2],
    "workerAllowance": 2000, "workerSpin": 200, "workerDeadline": true, "deadlineSlack": 50, "pluginHosts": 3, "ownHost": ["org.a", "org.b"], "captureSeconds": 45,
    "captureBufferMax": 90, "availableMemory": 200, "workers": "pool", "workerExtraBlock": "org.a,org.b", "engineAudioCores": [3], "workerAudioCores": [0, 1],
    "reservedAppMemory": 500 },
  "audio": { "inputs": 2, "outputs": 6, "rates": [44100, 48000], "block": 64, "headphones": true, "device": { "name": "hw:2", "channels": 8, "rate": 96000,
    "outputs": { "cue": [4, 5], "main": [1, 0], "sub": [2] }, "inputs": { "main": [6, 7] } } },
  "controls": [ { "kind": "pads", "count": 4, "role": "notes", "sensing": "s" },
    { "kind": "knobs", "count": 2, "role": "assign", "rows": [{ "name": "A", "bank": "ampEG" }, { "name": "B", "bank": "eq" }], "target": "banks" },
    { "kind": "lever", "count": 2, "role": "assign", "follows": ["wheel:1"], "rest": [0.25, null] },
    { "kind": "faders", "count": 1, "role": "assign", "modes": ["part", "audio"], "target": "partLevels" } ],
  "screens": [ { "width": 1280, "height": 720, "touch": true, "diagonal": 140, "surface": "panel", "layout": "l", "theme": "a-1", "textEntry": "onScreen", "frameRate": 30 },
    { "width": 1, "height": 2, "surface": "desktop", "layout": "" } ],
  "midi": { "din": 2, "usbDevice": true, "usbHost": true }, "cv": { "inputs": 1, "outputs": 2 }, "network": { "ethernet": true, "wifi": true }, "power": { "battery": true },
  "hardware": { "clocks": [{ "id": "t", "rate": 1.5e6, "driftPpm": 20, "leadMicros": 5, "queue": 9, "cancel": true, "evidence": "measured" }], "accelerators": [{ "id": "d", "kind": "dsp",
    "abi": "v.dsp/2", "firmware": { "id": "v.fw", "version": "2" }, "operations": ["v.dsp.filter/1"], "voices": 64, "memory": 1048576, "clock": "t" }] },
  "panel": { "protocol": "roland-i2c-slave", "device": "/dev/p", "map": "../m.json" }, "keyboard": { "protocol": "roland-bmc-stock", "device": "/dev/k", "localOff": true },
  "inputKeys": { "protocol": "linux-input", "name": "keys", "keys": { "write": 157, "menu": 0 } },
  "reliability": "pass-through", "apps": ["oscairn.performance", "oscairn.setlist", "org.other"], "alwaysAvailable": ["oscairn.setlist", "oscairn.performance", "org.other"],
  "onScreenKeyboard": false, "screenKnobs": { "count": 6, "edge": "right" }, "rolandNextBoot": true,
  "install": { "method": "image", "update": "ab", "systems": 2, "userData": "separate" },
  "repositories": { "list": [{ "address": "https://packages.example", "key": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "name": "R" }], "hideOfficial": true },
  "estimated": ["compute", "power"] }"#;

fn write_json(v: &Value, out: &mut String) {
    match v {
        Value::Null => *out += "null",
        Value::Bool(b) => write!(out, "{b}").unwrap(),
        Value::Number(n) => write!(out, "{}{}", n.value, if n.integer || n.value.fract() != 0.0 { "" } else { ".0" }).unwrap(),
        Value::String(s) => *out += &json::quote(s),
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                *out += if i == 0 { "[" } else { "," };
                write_json(item, out);
            }
            *out += if items.is_empty() { "[]" } else { "]" };
        }
        Value::Object(members) => {
            for (i, (name, value)) in members.iter().enumerate() {
                *out += if i == 0 { "{" } else { "," };
                *out += &json::quote(name);
                *out += ":";
                write_json(value, out);
            }
            *out += if members.is_empty() { "{}" } else { "}" };
        }
    }
}

/// `document` once for each place in it and each change there: another value, the place gone, a name nobody knows beside it, a
/// name repeated.
fn mistakes(document: &str) -> Vec<String> {
    fn places(v: &Value, at: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        out.push(at.clone());
        let children: Vec<&Value> = match v {
            Value::Array(items) => items.iter().collect(),
            Value::Object(members) => members.iter().map(|(_, v)| v).collect(),
            _ => Vec::new(),
        };
        for (i, child) in children.into_iter().enumerate() {
            at.push(i);
            places(child, at, out);
            at.pop();
        }
    }
    fn at<'a>(v: &'a mut Value, place: &[usize]) -> &'a mut Value {
        place.iter().fold(v, |v, i| match v {
            Value::Array(items) => &mut items[*i],
            Value::Object(members) => &mut members[*i].1,
            _ => unreachable!(),
        })
    }
    let root = json::parse(document).unwrap();
    let long = json::quote(&"é".repeat(257));
    let many = format!("[{}]", vec!["1"; 1025].join(","));
    let values = [
        "null",
        "true",
        "false",
        "-1",
        "0",
        "1",
        "2",
        "3",
        "15",
        "16",
        "17",
        "63",
        "64",
        "127",
        "128",
        "255",
        "256",
        "257",
        "767",
        "768",
        "4095",
        "7999",
        "8000",
        "384000",
        "384001",
        "1000001",
        "16777217",
        "2147483647",
        "2147483648",
        "1.0",
        "0.5",
        "1e300",
        "\"\"",
        "\"x\"",
        "\"a\\u0000b\"",
        "\"/dev/\"",
        "\"=\"",
        "\"https://\"",
        "\"https://a b\"",
        "\"desktop\"",
        "\"ab\"",
        "[]",
        "[0]",
        "[0,0]",
        "[1,\"x\"]",
        "[null]",
        "[\"\"]",
        "[\"a\\u0000b\"]",
        "[\"oscairn.library\"]",
        "{}",
        "{\"main\":[0,1]}",
        "{\"main\":[0]}",
        "{\"a=b\":1}",
        long.as_str(),
        many.as_str(),
    ];
    let mut all = Vec::new();
    places(&root, &mut Vec::new(), &mut all);
    let mut out = vec![document.to_string()];
    let mut add = |v: &Value| {
        let mut text = String::new();
        write_json(v, &mut text);
        out.push(text);
    };
    for place in all {
        for value in values {
            // As an array's element, since a document is an object or an array.
            let Some(Value::Array(value)) = json::parse(&format!("[{value}]")) else { panic!("{value}") };
            let mut changed = root.clone();
            *at(&mut changed, &place) = value.into_iter().next().unwrap();
            if !place.is_empty() {
                add(&changed);
            }
        }
        if let Some((last, parent)) = place.split_last() {
            let mut changed = root.clone();
            match at(&mut changed, parent) {
                Value::Array(items) => drop(items.remove(*last)),
                Value::Object(members) => drop(members.remove(*last)),
                _ => unreachable!(),
            }
            add(&changed);
            let mut changed = root.clone();
            match at(&mut changed, parent) {
                Value::Array(items) => items.push(items[*last].clone()),
                Value::Object(members) => {
                    members.push((members[*last].0.clone(), Value::Bool(true)));
                    // What repeats is written out; the readers keep the last value, in the first one's place.
                }
                _ => unreachable!(),
            }
            add(&changed);
        }
        let mut changed = root.clone();
        if let Value::Object(members) = at(&mut changed, &place) {
            members.push(("nobody".into(), Value::Null));
            add(&changed);
        }
    }
    out
}

fn compare(documents: &[String]) -> (usize, usize) {
    let input: String = documents.iter().map(|d| hex(d.as_bytes())[1..].to_string() + "\n").collect();
    let expected = CPP.text(input.clone(), || {
        let mut child = oracle(&["parse"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()).unwrap());
        let output = child.wait_with_output().unwrap();
        writer.join().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    });
    let expected: Vec<_> = expected.split_inclusive("end\n").collect();
    assert_eq!(expected.len(), documents.len());
    let (mut refused, mut different) = (0, Vec::new());
    for (document, expected) in documents.iter().zip(expected) {
        let actual = answered(Profile::parse(document).map(|p| dump(&p)));
        let error = expected.starts_with("error ");
        refused += usize::from(error);
        // hosts/audio's reader of the header, controls and ports words some refusals its own way.
        let own_words = error && actual.starts_with("error ") && (shared_reader(expected) || shared_reader(&actual));
        if expected != actual && !own_words {
            different.push(format!("{document}\n--- C++\n{}\n--- Rust\n{}", readable(expected), readable(&actual)));
        }
    }
    assert!(different.is_empty(), "{} differ, the first:\n{}", different.len(), different[..different.len().min(5)].join("\n\n"));
    (documents.len(), refused)
}

fn readable(answer: &str) -> String {
    let Some(text) = answer.strip_prefix("error =").and_then(|a| a.lines().next()) else { return answer.into() };
    text.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap() as char).collect()
}

fn shared_reader(answer: &str) -> bool {
    let why = readable(answer);
    [
        "the profile must be an object",
        "control",
        "group",
        "row",
        "port",
        "encoding",
        "rest ",
        "follows",
        "mode",
        "CC",
        "cc ",
        "notes ",
        "pitchBend ",
        "pressure ",
        "feedback ",
        "button ",
        "channel is",
        "target is",
        "keys and pads",
        "paging is",
    ]
    .iter()
    .any(|word| why.contains(word))
}

#[test]
fn built_in_profiles_match_cpp() {
    let (all, refused) = compare(&BUILT_INS.iter().map(|(_, json)| json.to_string()).chain([FULL.to_string()]).collect::<Vec<_>>());
    assert_eq!((all, refused), (9, 0));
}

#[test]
fn each_mistake_is_refused_as_in_cpp() {
    let mut documents = mistakes(FULL);
    documents.extend(mistakes(BUILT_INS.iter().find(|(id, _)| *id == "smk37-elite").unwrap().1)); // a controller's
    for text in ["", "[]", "1", "{}", "{", "null", "{\"a\":1}x"] {
        documents.push(text.into());
    }
    let changed = |from: &str, to: &str| {
        assert!(FULL.contains(from), "{from}");
        FULL.replace(from, to)
    };
    documents.extend([
        // Repeated names inside a section the core reads: the last wins.
        changed("\"id\": \"d\", \"kind\": \"dsp\"", "\"id\": \"c\", \"id\": \"d\", \"kind\": \"nothing\", \"kind\": \"dsp\""),
        changed("\"power\":", "\"hardware\": 1, \"power\":"),
        // The last that fits its 4 cores and 4096 MiB, and the first past them.
        changed("\"realtimeCores\": 2", "\"realtimeCores\": 4"),
        changed("\"realtimeCores\": 2", "\"realtimeCores\": 5"),
        changed("\"audioThreadCores\": [1, 2]", "\"audioThreadCores\": [1, 4]"),
        changed("\"engineAudioCores\": [3]", "\"engineAudioCores\": [4]"),
        changed("\"workerAudioCores\": [0, 1]", "\"workerAudioCores\": [0, 4]"),
        changed("\"availableMemory\": 200", "\"availableMemory\": 4096"),
        changed("\"performanceMemory\": 900", "\"performanceMemory\": 3586"),
        changed("\"performanceMemory\": 900", "\"performanceMemory\": 3587"),
        changed("\"pads\", \"count\": 4", "\"keys\", \"count\": 4").replace("\"onScreenKeyboard\": false,", ""),
        changed("\"onScreenKeyboard\": false,", ""),
        changed("\"alwaysAvailable\": [\"oscairn.setlist\", \"oscairn.performance\", \"org.other\"],", ""),
        // 64 KiB is read, a byte more is not.
        format!("{FULL}{}", " ".repeat(65536 - FULL.len())),
        format!("{FULL}{}", " ".repeat(65537 - FULL.len())),
    ]);
    let (all, refused) = compare(&documents);
    eprintln!("{all} documents, {refused} refused");
    assert!(refused > 10_000 && all - refused > 1_000, "{all} documents, {refused} refused");
}

#[test]
fn profiles_load_as_in_cpp() {
    let folder = TempDir::new("load");
    let file = |name: &str, text: &[u8]| {
        let path = folder.0.join(name);
        std::fs::write(&path, text).unwrap();
        recorded::slashes(path.to_str().unwrap())
    };
    let missing = recorded::slashes(folder.0.join("missing").to_str().unwrap());
    let names = [
        "".into(),
        "desktop".into(),
        "kick".into(),
        "smk37-elite".into(),
        "no-such-device".into(),
        missing,
        folder.0.to_str().unwrap().to_string(),
        file("full.json", FULL.as_bytes()),
        file("long.json", &[b' '; 65537]),
        file("cut.json", " ".repeat(65536).as_bytes().iter().chain("é".as_bytes()).copied().collect::<Vec<_>>().as_slice()), // read to within its é
        file("broken.json", b"{"),
    ];
    for name in &names {
        assert_eq!(answered(load_profile(name).map(|p| dump(&p))), cpp(&["load", name], &[Path::new(name)]), "load {name}");
        assert_eq!(answered(read_profile(name).map(|p| dump(&p))), cpp(&["read", name], &[Path::new(name)]), "read {name}");
    }
    // Text is UTF-8 here; the C++ passed other bytes on.
    let latin = file("latin.json", &FULL.replace("Full \\u00e9", "Full @").bytes().map(|b| if b == b'@' { 0xe9 } else { b }).collect::<Vec<_>>());
    assert_eq!(read_profile(&latin).map(|_| ()), Err("profile: not valid JSON".into()));
}

/// Profiles for the session and the engine, by a change to FULL.
fn variants(folder: &Path) -> Vec<String> {
    let mut out: Vec<String> = ["desktop", "kick", "fantom-07", "modx-m"].map(String::from).into();
    for (i, (from, to)) in [
        ("", ""),
        ("\"captureSeconds\": 45", "\"captureSeconds\": 0"),
        ("\"captureSeconds\": 45,", ""),
        ("\"captureSeconds\": 45", "\"captureSeconds\": 3600"),
        ("\"captureBufferMax\": 90", "\"captureBufferMax\": 9"),
        ("\"captureBufferMax\": 90", "\"captureBufferMax\": 3600"),
        ("\"ownHost\": [\"org.a\", \"org.b\"]", "\"ownHost\": [\"org.a\\u0000x\", \"org.b\"]"),
        ("\"ownHost\": [\"org.a\", \"org.b\"]", "\"ownHost\": [\"\\u0000x\"]"),
        ("\"map\": \"../m.json\"", "\"map\": \"/etc/m.json\""),
        ("\"map\": \"../m.json\"", "\"map\": \"./a/../../../../../../../../../m.json\""),
        ("\"cpu\": \"arm64\"", "\"cpu\": \"arm64\", \"runtime\": \"image\""),
    ]
    .into_iter()
    .enumerate()
    {
        let path = folder.join(format!("{i}.json"));
        assert!(FULL.contains(from), "{from}");
        std::fs::write(&path, FULL.replace(from, to)).unwrap();
        out.push(recorded::slashes(path.to_str().unwrap()));
    }
    // The memory classes' margin does not fit beside the OS and the floor.
    let path = folder.join("margin.json");
    let text = FULL.replace("\"osMemory\": 300, \"performanceMemory\": 900", "\"osMemory\": 1800, \"performanceMemory\": 2200");
    std::fs::write(&path, text.replace("[\"oscairn.setlist\", \"oscairn.performance\", \"org.other\"]", "[\"org.other\"]")).unwrap();
    out.push(recorded::slashes(path.to_str().unwrap()));
    out
}

#[test]
fn the_session_is_set_up_as_in_cpp() {
    let folder = TempDir::new("session");
    // The only test here that makes a Session, and none reads these.
    for name in ["OSCAIRN_DATA_HOME", "OSCAIRN_CONFIG_HOME"] {
        std::env::set_var(name, &folder.0);
    }
    // An app that is a process, beside each program: its manifest's reservation counts, not the placeholder.
    let beside = |program: &Path| program.parent().unwrap().join("Apps");
    let mut apps = vec![beside(&std::env::current_exe().unwrap())];
    if recorded::live() {
        apps.push(beside(&ORACLE));
    }
    for apps in &apps {
        std::fs::create_dir_all(apps.join("setlist")).unwrap();
        let app = r#"{ "format": "oscairn.app", "version": 1, "id": "oscairn.setlist", "name": "Setlist", "memory": { "reserve": 77 } }"#;
        std::fs::write(apps.join("setlist/app.json"), app).unwrap();
    }
    let run = std::panic::catch_unwind(|| {
        for profile in variants(&folder.0) {
            for shell in [0, 50 << 20, 5_000_000_000_000] {
                let mut session = Session::new(48000.0, 64).unwrap();
                let expected = cpp(&["session", &profile, &shell.to_string()], &[Path::new(&profile)]);
                set_up_session(&mut session, &load_profile(&profile).unwrap(), shell).unwrap_or_else(|e| panic!("{profile} {shell}: {e}"));
                assert_eq!(told(&session), expected, "{profile} {shell}");
            }
        }
        // What the Session refuses reaches the caller: apps that do not fit beside the margin, a repository listed twice.
        let tight = FULL.replace("\"performanceMemory\": 900", "\"performanceMemory\": 3500");
        let refused = set_up_session(&mut Session::new(48000.0, 64).unwrap(), &Profile::parse(&tight).unwrap(), 0);
        assert!(refused.unwrap_err().contains("always-available apps need 227 MiB"));
        let mut twice = load_profile("desktop").unwrap();
        twice.repositories = [0, 1].map(|_| Profile::parse(FULL).unwrap().repositories.remove(0)).into();
        let refused = set_up_session(&mut Session::new(48000.0, 64).unwrap(), &twice, 0);
        assert_eq!(refused, Err("https://packages.example is listed twice".into()));
    });
    for apps in &apps {
        std::fs::remove_dir_all(apps).unwrap();
    }
    run.unwrap_or_else(|e| std::panic::resume_unwind(e));
}

/// What a real Session holds now, as shim/oscairn/control.h prints what the C++ told it.
fn told(session: &Session) -> String {
    let (b, m) = (session.budget(), session.memory_state());
    let mut out = format!("budget {:.20} {} {} {} {} {} {} {}\n", b.cpu, b.memory, b.device, b.system, b.floor, b.margin, b.available, b.app_cap);
    if m.shell != 0 {
        writeln!(out, "shell {}", m.shell).unwrap();
    }
    let repositories = session.repositories().unwrap();
    for r in repositories.iter().filter(|r| r.origin == "device") {
        writeln!(out, "repository {} {} {} {}", hex(r.address.as_bytes()), hex(r.name.as_bytes()), hex(r.key.as_bytes()), r.origin).unwrap();
    }
    writeln!(out, "hideOfficial {}", i32::from(!repositories.iter().any(|r| r.origin == "official" && r.enabled))).unwrap();
    for a in &m.always_available {
        writeln!(out, "always {} {}", hex(a.app.as_bytes()), a.reserve).unwrap();
    }
    writeln!(out, "capture {} {}\nend", session.capture_buffer_default(), session.capture_buffer_max()).unwrap();
    out
}

const ENVIRONMENT: [&str; 12] = [
    "RELIABILITY",
    "AUDIO_THREAD_CORES",
    "WORKER_BUDGET_US",
    "WORKER_SPIN_US",
    "WORKER_DEADLINE",
    "DEADLINE_SLACK_US",
    "PLUGIN_HOSTS",
    "OWN_HOST",
    "WORKERS",
    "WORKER_EXTRA_BLOCK",
    "ENGINE_AUDIO_CORES",
    "WORKER_AUDIO_CORES",
];

#[test]
fn the_engine_is_given_what_cpp_gives_it() {
    let folder = TempDir::new("apply");
    for profile in variants(&folder.0) {
        for options in [
            &[][..],
            &["--buffer-frames", "256", "--output-device", "mine", "--panel-device", "/dev/mine", "--keyboard-device", "/dev/mine", "--input-keys", "mine"],
            &["--panel-map", "mine", "--sample-rate", "44100"],
        ] {
            for set in [false, true] {
                let arguments = [&["apply", &profile, "/opt/oscairn/bin/oscairn-engine"], options].concat();
                let mine = [("OSCAIRN_WORKERS", "mine"), ("OSCAIRN_OWN_HOST", ""), ("OSCAIRN_WORKER_DEADLINE", "0")];
                let mine = if set { &mine[..] } else { &[] };
                // Its environment is a process's own: this test again, in one that prints its answer to a file.
                let answer_file = folder.0.join("answer");
                let mut rust = Command::new(std::env::current_exe().unwrap());
                rust.args(["--exact", "apply_in_a_process_of_its_own"])
                    .env("OSCAIRN_TEST_APPLY", arguments.join("\n"))
                    .env("OSCAIRN_TEST_ANSWER", &answer_file);
                clear_environment(&mut rust);
                answer(rust.envs(mine.iter().copied()));
                let question = [question(&arguments, &[Path::new(&profile)]), format!("{mine:?}").into_bytes()].concat();
                let expected = APPLIED.text(question, || answer(oracle(&arguments).envs(mine.iter().copied())));
                assert_eq!(std::fs::read_to_string(&answer_file).unwrap(), expected, "{arguments:?} {set}");
                std::fs::remove_file(&answer_file).unwrap();
            }
        }
    }
}

/// Nothing by itself: the_engine_is_given_what_cpp_gives_it runs it.
#[test]
fn apply_in_a_process_of_its_own() {
    let (Ok(arguments), Ok(file)) = (std::env::var("OSCAIRN_TEST_APPLY"), std::env::var("OSCAIRN_TEST_ANSWER")) else { return };
    let arguments: Vec<_> = arguments.split('\n').collect();
    let mut audio = AudioConfiguration::default();
    for option in arguments[3..].chunks(2) {
        audio.set_option(option[0], option[1]).unwrap();
    }
    apply_device_profile(&mut audio, &load_profile(arguments[1]).unwrap(), Path::new(arguments[2])).unwrap();
    let mut out = String::new();
    dump_options(&mut out, &audio);
    for name in ENVIRONMENT {
        if let Ok(value) = std::env::var(format!("OSCAIRN_{name}")) {
            line!(&mut out, name, value);
        }
    }
    std::fs::write(file, out + "end\n").unwrap();
}

#[test]
fn the_capture_length_is_kept_as_in_cpp() {
    let folder = TempDir::new("capture");
    let profiles = variants(&folder.0);
    let configuration = folder.0.join("a/configuration");
    let at = &recorded::slashes(configuration.to_str().unwrap());
    let same = |what: &str| {
        for profile in &profiles {
            let expected = cpp(&["capture", at, profile], &[Path::new(profile), &configuration.join("capture")]);
            assert_eq!(format!("{}\n", read_capture_seconds(&configuration, &load_profile(profile).unwrap())), expected, "{what} {profile}");
        }
    };
    same("nothing kept");
    for seconds in [0.0, 10.0, 12.5, 13.5, 60.0, 119.6, 1e9] {
        write_capture_seconds(&configuration, seconds).unwrap();
        let ours = std::fs::read(configuration.join("capture")).unwrap();
        let keep = ["keep", at, &seconds.to_string()];
        let theirs = CPP.answer(keep.join("\n"), || {
            answer(&mut oracle(&keep));
            std::fs::read(configuration.join("capture")).unwrap()
        });
        assert_eq!(ours, theirs, "{seconds}");
        same(&seconds.to_string());
    }
    for text in [
        "", " \r\n\t", " 60 \n", "9.99", "10.5", "30.9.9", "..", ".", "5.", ".5", "-60", "6e1", "60 s", "x", "0", "000120", "14.99", "15", "29.99", "30",
        "59.9",
    ] {
        std::fs::write(configuration.join("capture"), text).unwrap();
        same(text);
    }
    // Not the C++'s: a file far too long, or not text, is no length.
    let desktop = load_profile("desktop").unwrap();
    for bytes in [vec![b'6'; 5000], vec![0xff, b'6']] {
        std::fs::write(configuration.join("capture"), bytes).unwrap();
        assert_eq!(read_capture_seconds(&configuration, &desktop), 30.0);
    }
}
