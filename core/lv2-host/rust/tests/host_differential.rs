// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The LV2 host's Rust port (src/host.rs, load.rs, ports.rs, run.rs, events.rs, state.rs) against the C++ host it
// replaced: the same script's outputs, recorded from the C++ (tests/recorded/host.txt), every one compared at full
// precision; the fixture bundle is OSCAIRN_LV2_TEST_BUNDLE. Nothing opens a device.

use oscairn_lv2_host::clap::*;
use oscairn_lv2_host::host::Host;
use oscairn_lv2_host::load::load_lv2_plugin;
use oscairn_lv2_host::patch::PropertyValue;
use oscairn_lv2_host::state_bridge::{AssetError, AssetReference, AssetResolver};
use std::fmt::Write as _;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[path = "../../../test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/host.txt"));

fn hex(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "-".to_string();
    }
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}
fn unhex(token: &str) -> Vec<u8> {
    if token == "-" {
        return Vec::new();
    }
    (0..token.len()).step_by(2).map(|i| u8::from_str_radix(&token[i..i + 2], 16).expect("hex")).collect()
}
fn hexnum(token: &str) -> u64 {
    u64::from_str_radix(token, 16).expect("a hex number")
}
fn number(token: &str) -> u64 {
    match token.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).expect("a hex number"),
        None => token.parse().unwrap_or_else(|_| panic!("a number: {token:?}")),
    }
}
fn f64hex(value: f64) -> String {
    format!("{:016x}", value.to_bits())
}
fn f32hex(value: f32) -> String {
    format!("{:08x}", value.to_bits())
}

struct TestResolver {
    work: PathBuf,
}
impl AssetResolver for TestResolver {
    fn create(&mut self, path: &[u8]) -> Result<AssetReference, AssetError> {
        let name = path.rsplit(|&b| b == b'/').next().unwrap_or(path);
        let mut out = b"assets/".to_vec();
        out.extend_from_slice(name);
        Ok(AssetReference { library: b"lib".to_vec(), path: out, sha256: vec![b'a'; 64], optional: false })
    }
    fn resolve(&mut self, library: &[u8], path: &[u8], sha256: &mut Vec<u8>) -> Result<Vec<u8>, AssetError> {
        if library != b"lib" {
            return Err(AssetError::Message(b"missing library".to_vec()));
        }
        if path != b"assets/state-file.txt" {
            return Err(AssetError::Message(b"missing asset".to_vec()));
        }
        let expected = vec![b'a'; 64];
        if !sha256.is_empty() && *sha256 != expected {
            return Err(AssetError::Message(b"asset hash mismatch".to_vec()));
        }
        *sha256 = expected;
        Ok(self.work.join("asset-file.txt").as_os_str().as_bytes().to_vec())
    }
}

fn walk(root: &Path) -> Vec<(Vec<u8>, Vec<u8>)> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<(Vec<u8>, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir).expect("a readable directory").map(|e| e.expect("an entry")).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                visit(root, &path, out);
            } else if path.is_file() {
                let rel = path.strip_prefix(root).expect("under the root");
                out.push((rel.as_os_str().as_bytes().to_vec(), fs::read(&path).expect("readable state file")));
            }
        }
    }
    let mut out = Vec::new();
    visit(root, root, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn rust_lines(script: &str, work: &Path) -> String {
    let mut slots: Vec<Option<Box<Host>>> = (0..64).map(|_| None).collect();
    let mut resolvers: Vec<Option<Box<TestResolver>>> = (0..64).map(|_| None).collect();
    let mut pending: Vec<Event> = Vec::new();
    let mut transport: Option<clap_event_transport_t> = None;
    let mut out = String::new();
    for line in script.lines() {
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        match tokens[0] {
            "load" => {
                let slot: usize = tokens[1].parse().unwrap();
                let bundle = String::from_utf8(unhex(tokens[2])).unwrap();
                let id = String::from_utf8(unhex(tokens[3])).unwrap();
                let rate: f64 = tokens[4].parse().unwrap();
                let frames: u32 = tokens[5].parse().unwrap();
                let mode = if number(tokens[6]) != 0 { ProcessingMode::Offline } else { ProcessingMode::Realtime };
                let limits = Lv2BufferLimits {
                    default_bytes: number(tokens[7]) as u32,
                    max_port_bytes: number(tokens[8]) as u32,
                    max_total_bytes: number(tokens[9]) as u32,
                };
                match load_lv2_plugin(&bundle, &id, rate, frames, mode, limits) {
                    Ok(host) => {
                        writeln!(out, "load {slot} ok").unwrap();
                        slots[slot] = Some(host);
                    }
                    Err(e) => writeln!(out, "load {slot} err {}", hex(e.as_bytes())).unwrap(),
                }
            }
            "info" => {
                let slot: usize = tokens[1].parse().unwrap();
                let host = slots[slot].as_mut().expect("a loaded slot");
                let d = host.descriptor();
                write!(out, "desc {slot} {} {} {} {} {}", hex(d.path.as_bytes()), hex(d.id.as_bytes()), hex(d.name.as_bytes()), hex(d.vendor.as_bytes()), d.features.len()).unwrap();
                for f in &d.features {
                    write!(out, " {}", hex(f.as_bytes())).unwrap();
                }
                out.push('\n');
                for p in host.parameters() {
                    writeln!(out, "param {slot} {} {} {} {} {} {} {}", p.id, hex(p.name.as_bytes()), hex(p.module.as_bytes()), f64hex(p.minimum), f64hex(p.maximum), f64hex(p.default_value), p.flags).unwrap();
                }
                for p in host.input_ports() {
                    writeln!(out, "inport {slot} {} {} {} {}", p.id, hex(p.name.as_bytes()), p.channels, p.flags).unwrap();
                }
                for p in host.output_ports() {
                    writeln!(out, "outport {slot} {} {} {} {}", p.id, hex(p.name.as_bytes()), p.channels, p.flags).unwrap();
                }
                writeln!(out, "notes {slot} {} {} {}", host.note_input_ports(), host.note_output_ports(), host.supports_state() as u8).unwrap();
                for input in [true, false] {
                    match host.main_audio_ports(input) {
                        Ok(ports) => {
                            write!(out, "main {slot} {} ok", input as u8).unwrap();
                            for id in ports {
                                write!(out, " {id}").unwrap();
                            }
                            out.push('\n');
                        }
                        Err(e) => writeln!(out, "main {slot} {} err {}", input as u8, hex(e.as_bytes())).unwrap(),
                    }
                }
            }
            "values" => {
                let slot: usize = tokens[1].parse().unwrap();
                let host = slots[slot].as_mut().expect("a loaded slot");
                for p in host.parameters() {
                    writeln!(out, "value {slot} {} {}", p.id, f64hex(host.parameter_value(p.id))).unwrap();
                }
                writeln!(out, "value {slot} 9999 {}", f64hex(host.parameter_value(9999))).unwrap();
            }
            "text" => {
                let slot: usize = tokens[1].parse().unwrap();
                let id: u32 = tokens[2].parse().unwrap();
                let bits = hexnum(tokens[3]);
                let host = slots[slot].as_mut().expect("a loaded slot");
                writeln!(out, "text {slot} {id} {:016x} {}", bits, hex(host.parameter_text(id, f64::from_bits(bits)).as_bytes())).unwrap();
            }
            "setparam" => {
                let slot: usize = tokens[1].parse().unwrap();
                let id: u32 = tokens[2].parse().unwrap();
                let bits = hexnum(tokens[3]);
                let host = slots[slot].as_mut().expect("a loaded slot");
                writeln!(out, "setparam {slot} {id} {:016x} {}", bits, host.set_parameter(id, f64::from_bits(bits)) as u8).unwrap();
            }
            "gesture" => {
                let slot: usize = tokens[1].parse().unwrap();
                let id: u32 = tokens[2].parse().unwrap();
                let begin = number(tokens[3]) != 0;
                let host = slots[slot].as_mut().expect("a loaded slot");
                writeln!(out, "gesture {slot} {id} {} {}", begin as u8, host.parameter_gesture(id, begin) as u8).unwrap();
            }
            "event" => {
                let bytes = unhex(tokens[1]);
                assert_eq!(bytes.len(), 64, "an event is 64 bytes");
                let mut event = Event::default();
                event.bytes.copy_from_slice(&bytes);
                pending.push(event);
            }
            "transport" => {
                if number(tokens[1]) == 0 {
                    transport = None;
                } else {
                    let t = clap_event_transport_t {
                        flags: hexnum(tokens[2]) as u32,
                        song_pos_beats: hexnum(tokens[3]) as i64,
                        song_pos_seconds: hexnum(tokens[4]) as i64,
                        tempo: f64::from_bits(hexnum(tokens[5])),
                        tempo_inc: f64::from_bits(hexnum(tokens[6])),
                        bar_start: hexnum(tokens[7]) as i64,
                        bar_number: tokens[8].parse::<i32>().expect("a bar number"),
                        tsig_num: number(tokens[9]) as u16,
                        tsig_denom: number(tokens[10]) as u16,
                        ..clap_event_transport_t::default()
                    };
                    transport = Some(t);
                }
            }
            "block" => {
                let slot: usize = tokens[1].parse().unwrap();
                let frames: u32 = tokens[2].parse().unwrap();
                let ni: u32 = tokens[3].parse().unwrap();
                let no: u32 = tokens[4].parse().unwrap();
                let host = slots[slot].as_mut().expect("a loaded slot");
                let mut inbuf = [Vec::new(), Vec::new()];
                let mut outbuf = [Vec::new(), Vec::new()];
                for c in 0..2 {
                    inbuf[c].resize(frames as usize, 0.0);
                    outbuf[c].resize(frames as usize, 7.0);
                    for (i, sample) in inbuf[c].iter_mut().enumerate() {
                        *sample = (i as f32 * 0.5 - 3.0) * (c as f32 + 1.0);
                    }
                }
                let in_ptrs = [inbuf[0].as_ptr(), inbuf[1].as_ptr()];
                let mut out_ptrs = [outbuf[0].as_mut_ptr(), outbuf[1].as_mut_ptr()];
                let ret = unsafe {
                    host.process(
                        in_ptrs.as_ptr(),
                        ni,
                        out_ptrs.as_mut_ptr(),
                        no,
                        frames,
                        if pending.is_empty() { std::ptr::null() } else { pending.as_ptr() },
                        pending.len() as u32,
                        transport.as_ref().map_or(std::ptr::null(), |t| t as *const clap_event_transport_t),
                    )
                };
                writeln!(out, "block {slot} {} {frames} {ni} {no}", ret as u8).unwrap();
                for (c, channel) in outbuf.iter().enumerate().take(no as usize) {
                    write!(out, "audio {c}").unwrap();
                    for &sample in channel.iter().take(frames as usize) {
                        write!(out, " {}", f32hex(sample)).unwrap();
                    }
                    out.push('\n');
                }
                let events = host.output_events();
                writeln!(out, "events {}", events.len()).unwrap();
                for e in events {
                    writeln!(out, "event {}", hex(&e.bytes)).unwrap();
                }
                for p in host.parameters() {
                    writeln!(out, "value {slot} {} {}", p.id, f64hex(host.parameter_value(p.id))).unwrap();
                }
                let s = host.statistics();
                writeln!(out, "stats {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}", s.blocks, s.dropped_events, s.process_errors, s.control_silences, s.idle_blocks, s.restarts, s.late_blocks, s.silent_blocks, s.busy_blocks, s.miss_panics, s.minor_faults, s.major_faults, s.involuntary_switches, s.called_blocks, s.rested_blocks).unwrap();
                pending.clear();
                transport = None;
            }
            "presets" => {
                let slot: usize = tokens[1].parse().unwrap();
                let host = slots[slot].as_mut().expect("a loaded slot");
                let mut list = host.presets();
                // As the record was made: Lilv's related-node order is
                // Sord hash order, which varies with the process's heap layout.
                list.sort_by(|a, b| (&a.uri, &a.name).cmp(&(&b.uri, &b.name)));
                writeln!(out, "presets {slot} {}", list.len()).unwrap();
                for p in list {
                    writeln!(out, "presetinfo {} {}", hex(p.uri.as_bytes()), hex(p.name.as_bytes())).unwrap();
                }
            }
            "preset" => {
                let slot: usize = tokens[1].parse().unwrap();
                let uri = String::from_utf8(unhex(tokens[2])).unwrap();
                let host = slots[slot].as_mut().expect("a loaded slot");
                match host.load_preset(&uri) {
                    Ok(()) => writeln!(out, "preset {slot} ok").unwrap(),
                    Err(e) => writeln!(out, "preset {slot} err {}", hex(e.as_bytes())).unwrap(),
                }
            }
            "setassets" => {
                let slot: usize = tokens[1].parse().unwrap();
                let mode = number(tokens[2]) != 0;
                let host = slots[slot].as_mut().expect("a loaded slot");
                if mode {
                    let mut resolver = Box::new(TestResolver { work: work.to_path_buf() });
                    let reference: &mut dyn AssetResolver = &mut *resolver;
                    let pointer = reference as *mut dyn AssetResolver;
                    host.set_assets(Some(pointer));
                    resolvers[slot] = Some(resolver);
                } else {
                    host.set_assets(None);
                    resolvers[slot] = None;
                }
            }
            "assets" => {
                let slot: usize = tokens[1].parse().unwrap();
                let host = slots[slot].as_mut().expect("a loaded slot");
                let deps = host.asset_dependencies();
                writeln!(out, "assets {slot} {}", deps.len()).unwrap();
                for r in deps {
                    writeln!(out, "asset {} {} {} {}", hex(&r.library), hex(&r.path), hex(&r.sha256), r.optional as u8).unwrap();
                }
            }
            "save" => {
                let slot: usize = tokens[1].parse().unwrap();
                let name = tokens[2];
                let directory = work.join(name);
                let host = slots[slot].as_mut().expect("a loaded slot");
                match host.save_state(directory.to_str().expect("a UTF-8 path")) {
                    Ok(()) => {
                        writeln!(out, "save {slot} ok").unwrap();
                        for (path, bytes) in walk(&directory) {
                            writeln!(out, "file {} {}", hex(&path), hex(&bytes)).unwrap();
                        }
                    }
                    Err(e) => writeln!(out, "save {slot} err {}", hex(e.as_bytes())).unwrap(),
                }
            }
            "loadstate" => {
                let slot: usize = tokens[1].parse().unwrap();
                let directory = work.join(tokens[2]);
                let host = slots[slot].as_mut().expect("a loaded slot");
                match host.load_state(directory.to_str().expect("a UTF-8 path")) {
                    Ok(()) => writeln!(out, "loadstate {slot} ok").unwrap(),
                    Err(e) => writeln!(out, "loadstate {slot} err {}", hex(e.as_bytes())).unwrap(),
                }
            }
            "props" => {
                let slot: usize = tokens[1].parse().unwrap();
                let host = slots[slot].as_ref().expect("a loaded slot");
                let mut list = host.properties();
                list.sort_by(|a, b| a.uri.cmp(&b.uri));
                writeln!(out, "props {slot} {}", list.len()).unwrap();
                for p in list {
                    writeln!(out, "prop {} {} {} {} {}", hex(p.uri.as_bytes()), hex(p.name.as_bytes()), p.type_ as u8, p.readable as u8, p.writable as u8).unwrap();
                }
            }
            "setprop" => {
                let slot: usize = tokens[1].parse().unwrap();
                let uri_hex = tokens[2];
                let uri = String::from_utf8(unhex(uri_hex)).unwrap();
                let pv = match tokens[3] {
                    "float" => PropertyValue::Float(f32::from_bits(hexnum(tokens[4]) as u32)),
                    "string" => PropertyValue::String(String::from_utf8(unhex(tokens[4])).unwrap()),
                    "int" => PropertyValue::Int(tokens[4].parse().unwrap()),
                    other => panic!("unknown prop kind: {other}"),
                };
                let host = slots[slot].as_mut().expect("a loaded slot");
                let ok = host.set_property(&uri, &pv);
                writeln!(out, "setprop {slot} {uri_hex} {}", ok as u8).unwrap();
            }
            "reqprop" => {
                let slot: usize = tokens[1].parse().unwrap();
                let uri_hex = tokens[2];
                let uri = String::from_utf8(unhex(uri_hex)).unwrap();
                let host = slots[slot].as_mut().expect("a loaded slot");
                let ok = host.request_property(&uri);
                writeln!(out, "reqprop {slot} {uri_hex} {}", ok as u8).unwrap();
            }
            "service" => {
                let slot: usize = tokens[1].parse().unwrap();
                let host = slots[slot].as_mut().expect("a loaded slot");
                host.service();
                writeln!(out, "service {slot} ok").unwrap();
            }
            "propval" => {
                let slot: usize = tokens[1].parse().unwrap();
                let uri_hex = tokens[2];
                let uri = String::from_utf8(unhex(uri_hex)).unwrap();
                let host = slots[slot].as_ref().expect("a loaded slot");
                match host.property_value(&uri) {
                    None => writeln!(out, "propval {slot} {uri_hex} none").unwrap(),
                    Some(PropertyValue::Float(f)) => writeln!(out, "propval {slot} {uri_hex} float {}", f32hex(f)).unwrap(),
                    Some(PropertyValue::String(s)) => writeln!(out, "propval {slot} {uri_hex} string {}", hex(s.as_bytes())).unwrap(),
                    Some(PropertyValue::Path(p)) => writeln!(out, "propval {slot} {uri_hex} path {}", hex(p.value.as_bytes())).unwrap(),
                    Some(other) => panic!("unexpected propval variant: {other:?}"),
                }
            }
            _ => panic!("unknown script command: {}", tokens[0]),
        }
    }
    out
}

fn param_event(id: u32, value: f64, time: u32) -> Event {
    let e = clap_event_param_value_t {
        header: clap_event_header_t { size: std::mem::size_of::<clap_event_param_value_t>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_PARAM_VALUE, flags: 0 },
        param_id: id,
        _pad: 0,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        _pad2: [0; 6],
        value,
    };
    Event::from(&e)
}
fn gesture_event(id: u32, time: u32, begin: bool) -> Event {
    let e = clap_event_param_gesture_t {
        header: clap_event_header_t {
            size: std::mem::size_of::<clap_event_param_gesture_t>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: if begin { CLAP_EVENT_PARAM_GESTURE_BEGIN } else { CLAP_EVENT_PARAM_GESTURE_END },
            flags: 0,
        },
        param_id: id,
    };
    Event::from(&e)
}
fn choke_event(key: i32, channel: i32, time: u32) -> Event {
    let e = clap_event_note_t {
        header: clap_event_header_t { size: 40, time, space_id: 0, type_: CLAP_EVENT_NOTE_CHOKE, flags: 0 },
        note_id: -1,
        port_index: 0,
        channel: channel as i16,
        key: key as i16,
        _pad: 0,
        velocity: 0.0,
    };
    Event::from(&e)
}
fn pressure_event(key: i32, channel: i32, value: f64, time: u32) -> Event {
    let e = clap_event_note_expression_t {
        header: clap_event_header_t { size: 40, time, space_id: 0, type_: CLAP_EVENT_NOTE_EXPRESSION, flags: 0 },
        expression_id: CLAP_NOTE_EXPRESSION_PRESSURE,
        note_id: -1,
        port_index: 0,
        channel: channel as i16,
        key: key as i16,
        _pad: 0,
        value,
    };
    Event::from(&e)
}
fn event_lines(script: &mut String, events: &[Event]) {
    for e in events {
        writeln!(script, "event {}", hex(&e.bytes)).unwrap();
    }
}
fn bits(value: f64) -> u64 {
    value.to_bits()
}
fn id(uri: &str) -> String {
    hex(uri.as_bytes())
}

fn scenario(bundle: &str, empty_bundle: &str) -> String {
    let mut s = String::new();
    let b = hex(bundle.as_bytes());
    let e = hex(empty_bundle.as_bytes());
    let defaults = "48000 512 0 16384 1048576 4194304";
    // Hostile loads: missing URI, ambiguous bundle, bad configuration and limits, unsupported
    // features/options/ports/atom sizes, a broken Worker interface, and a bundle with no plugins.
    writeln!(s, "load 0 {b} {} {defaults}", id("urn:oscairn:test:missing")).unwrap();
    writeln!(s, "load 0 {b} - {defaults}").unwrap();
    writeln!(s, "load 0 {e} {} {defaults}", id("urn:oscairn:test:missing")).unwrap();
    writeln!(s, "load 0 {b} {} 0 512 0 16384 1048576 4194304", id("urn:oscairn:test:synth")).unwrap();
    writeln!(s, "load 0 {b} {} 48000 0 0 16384 1048576 4194304", id("urn:oscairn:test:synth")).unwrap();
    writeln!(s, "load 0 {b} {} 48000 1048577 0 16384 1048576 4194304", id("urn:oscairn:test:synth")).unwrap();
    writeln!(s, "load 0 {b} {} 48000 512 0 8 1048576 4194304", id("urn:oscairn:test:synth")).unwrap();
    writeln!(s, "load 0 {b} {} 48000 512 0 16384 2147483648 4194304", id("urn:oscairn:test:synth")).unwrap();
    writeln!(s, "load 0 {b} {} 48000 512 0 16384 1048576 16", id("urn:oscairn:test:synth")).unwrap();
    for bad in ["bad-worker", "cv", "required-option", "required-atom", "negative-size", "fractional-size", "huge-size", "wrap-size"] {
        writeln!(s, "load 0 {b} {} {defaults}", id(&format!("urn:oscairn:test:{bad}"))).unwrap();
    }
    // Large Atom budgets: default limits connect the optional 256 KiB port; a tight total limit
    // drops it but still connects the two required ports. The trailing MIDI note survives the
    // oversized notification.
    writeln!(s, "load 1 {b} {} {defaults}", id("urn:oscairn:test:large")).unwrap();
    writeln!(s, "info 1").unwrap();
    writeln!(s, "block 1 4 0 1").unwrap();
    writeln!(s, "load 2 {b} {} 48000 512 0 16384 1048576 200000", id("urn:oscairn:test:large")).unwrap();
    writeln!(s, "block 2 4 0 1").unwrap();
    // The synth: parameters, texts, gestures, queue overflow, MIDI/CLAP/atom events, transport,
    // zero-length and oversized blocks, too many events, and a plugin that outputs NaN.
    writeln!(s, "load 3 {b} {} {defaults}", id("urn:oscairn:test:synth")).unwrap();
    writeln!(s, "info 3").unwrap();
    writeln!(s, "values 3").unwrap();
    for value in [0.0, 1.0, -1.25, f64::from_bits(0x7ff8000000000000), f64::from_bits(0x7ff0000000000000), -0.0] {
        writeln!(s, "text 3 0 {:x}", bits(value)).unwrap();
    }
    writeln!(s, "setparam 3 0 {:x}", bits(0.25)).unwrap();
    writeln!(s, "setparam 3 0 {:x}", bits(2.5)).unwrap();
    writeln!(s, "setparam 3 0 {:x}", bits(-1.0)).unwrap();
    writeln!(s, "setparam 3 0 {:x}", bits(f64::NAN)).unwrap();
    writeln!(s, "setparam 3 5 {:x}", bits(1.0)).unwrap();
    writeln!(s, "setparam 3 42 {:x}", bits(1.0)).unwrap();
    writeln!(s, "gesture 3 0 1").unwrap();
    writeln!(s, "gesture 3 5 1").unwrap();
    writeln!(s, "gesture 3 42 1").unwrap();
    writeln!(s, "block 3 64 1 1").unwrap();
    for _ in 0..2048 {
        writeln!(s, "setparam 3 0 {:x}", bits(0.75)).unwrap();
    }
    writeln!(s, "setparam 3 0 {:x}", bits(0.75)).unwrap();
    writeln!(s, "block 3 64 1 1").unwrap();
    let events = [
        Event::midi(0x92, 60, 100, 5, 0),
        Event::note(true, 48, 0.5, 10, 1, 0, -1),
        Event::note(false, 48, 0.25, 12, 1, 0, -1),
        choke_event(-1, 2, 14),
        pressure_event(60, 2, 0.5, 16),
        pressure_event(-1, 2, 0.25, 17),
        Event::midi(0xd2, 7, 0, 18, 0),
        Event::midi(0x7f, 1, 1, 19, 0),
        Event::note(true, 60, 1.0, 20, 0, 0, 5),
        param_event(0, 1.25, 20),
        gesture_event(0, 22, true),
        gesture_event(0, 23, false),
        param_event(5, 1.0, 21),
        param_event(0, f64::NAN, 24),
        Event::note(true, 60, 1.0, 64, 0, 0, -1),
        Event::default(),
    ];
    event_lines(&mut s, &events);
    writeln!(s, "block 3 64 1 1").unwrap();
    let flags = (CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE | CLAP_TRANSPORT_IS_PLAYING) as u64;
    let beats = (8.9999 * CLAP_BEATTIME_FACTOR as f64) as i64 as u64;
    let seconds = CLAP_SECTIME_FACTOR as u64;
    let bar_start = (6 * CLAP_BEATTIME_FACTOR) as u64;
    writeln!(s, "transport 1 {flags:x} {beats:x} {seconds:x} {:x} {:x} {bar_start:x} 42 6 8", bits(120.0), bits(0.1)).unwrap();
    event_lines(&mut s, &[Event::note(true, 60, 1.0, 0, 0, 0, -1), param_event(0, 0.5, 17), Event::note(false, 60, 0.5, 30, 0, 0, -1)]);
    writeln!(s, "block 3 64 1 1").unwrap();
    let flags = (CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE) as u64;
    let beats = (-1.5 * CLAP_BEATTIME_FACTOR as f64) as i64 as u64;
    let seconds = (-0.25 * CLAP_SECTIME_FACTOR as f64) as i64 as u64;
    let bar_start = (-2 * CLAP_BEATTIME_FACTOR) as u64;
    writeln!(s, "transport 1 {flags:x} {beats:x} {seconds:x} {:x} {:x} {bar_start:x} -3 4 4", bits(90.0), bits(0.0)).unwrap();
    writeln!(s, "block 3 8 1 1").unwrap();
    writeln!(s, "block 3 0 1 1").unwrap();
    writeln!(s, "block 3 513 0 0").unwrap();
    for _ in 0..1058 {
        writeln!(s, "event {}", hex(&Event::default().bytes)).unwrap();
    }
    writeln!(s, "block 3 8 0 0").unwrap();
    writeln!(s, "setparam 3 8 {:x}", bits(4.0)).unwrap();
    writeln!(s, "block 3 8 1 1").unwrap();
    writeln!(s, "block 3 8 1 1").unwrap();
    s
}

fn scenario_rest(bundle: &str) -> String {
    let mut s = String::new();
    let b = hex(bundle.as_bytes());
    let defaults = "48000 512 0 16384 1048576 4194304";
    // Worker: offline work responds during the block; state save/load quiesces an online worker.
    writeln!(s, "load 4 {b} {} 48000 512 1 16384 1048576 4194304", id("urn:oscairn:test:worker")).unwrap();
    writeln!(s, "info 4").unwrap();
    event_lines(&mut s, &[Event::midi(0x90, 60, 100, 0, 0)]);
    writeln!(s, "block 4 32 1 1").unwrap();
    event_lines(&mut s, &[Event::midi(0x90, 62, 90, 0, 0)]);
    writeln!(s, "block 4 16 1 1").unwrap();
    // State: presets, save/load, queued edit discarded on restore, failure propagation and recovery.
    writeln!(s, "load 7 {b} {} {defaults}", id("urn:oscairn:test:state")).unwrap();
    writeln!(s, "info 7").unwrap();
    writeln!(s, "loadstate 7 empty-state").unwrap();
    writeln!(s, "loadstate 7 oversized-state").unwrap();
    writeln!(s, "presets 7").unwrap();
    writeln!(s, "values 7").unwrap();
    writeln!(s, "save 7 state_initial").unwrap();
    writeln!(s, "load 8 {b} {} {defaults}", id("urn:oscairn:test:state")).unwrap();
    writeln!(s, "loadstate 8 state_initial").unwrap();
    writeln!(s, "block 8 8 1 1").unwrap();
    writeln!(s, "preset 7 {}", id("urn:oscairn:test:preset")).unwrap();
    event_lines(&mut s, &[Event::note(true, 60, 1.0, 2, 0, 0, -1)]);
    writeln!(s, "block 7 32 1 1").unwrap();
    writeln!(s, "preset 7 {}", id("urn:oscairn:test:bad-preset")).unwrap();
    writeln!(s, "block 7 8 1 1").unwrap();
    writeln!(s, "save 7 state_failed").unwrap();
    writeln!(s, "loadstate 7 state_initial").unwrap();
    event_lines(&mut s, &[Event::note(true, 60, 1.0, 0, 0, 0, -1)]);
    writeln!(s, "block 7 16 1 1").unwrap();
    writeln!(s, "setparam 7 0 {:x}", bits(0.625)).unwrap();
    writeln!(s, "save 7 state_gain").unwrap();
    writeln!(s, "setparam 7 0 {:x}", bits(0.1)).unwrap();
    writeln!(s, "loadstate 7 state_gain").unwrap();
    event_lines(&mut s, &[Event::note(true, 60, 1.0, 0, 0, 0, -1)]);
    writeln!(s, "block 7 16 1 1").unwrap();
    writeln!(s, "preset 7 {}", id("urn:unknown")).unwrap();
    writeln!(s, "load 11 {b} {} {defaults}", id("urn:oscairn:test:effect")).unwrap();
    writeln!(s, "loadstate 11 state_initial").unwrap();
    // A state file named by a preset: plain, then saved as an asset through the resolver and
    // loaded elsewhere with and without the resolver.
    writeln!(s, "load 9 {b} {} {defaults}", id("urn:oscairn:test:state")).unwrap();
    writeln!(s, "preset 9 {}", id("urn:oscairn:test:file-preset")).unwrap();
    event_lines(&mut s, &[Event::note(true, 60, 1.0, 0, 0, 0, -1)]);
    writeln!(s, "block 9 16 1 1").unwrap();
    writeln!(s, "save 9 state_file_plain").unwrap();
    writeln!(s, "load 10 {b} {} {defaults}", id("urn:oscairn:test:state")).unwrap();
    writeln!(s, "setassets 10 1").unwrap();
    writeln!(s, "preset 10 {}", id("urn:oscairn:test:file-preset")).unwrap();
    event_lines(&mut s, &[Event::note(true, 60, 1.0, 0, 0, 0, -1)]);
    writeln!(s, "block 10 16 1 1").unwrap();
    writeln!(s, "assets 10").unwrap();
    writeln!(s, "save 10 state_file_assets").unwrap();
    writeln!(s, "assets 10").unwrap();
    writeln!(s, "load 12 {b} {} {defaults}", id("urn:oscairn:test:state")).unwrap();
    writeln!(s, "setassets 12 1").unwrap();
    writeln!(s, "loadstate 12 state_file_assets").unwrap();
    event_lines(&mut s, &[Event::note(true, 60, 1.0, 0, 0, 0, -1)]);
    writeln!(s, "block 12 16 1 1").unwrap();
    writeln!(s, "assets 12").unwrap();
    writeln!(s, "load 13 {b} {} {defaults}", id("urn:oscairn:test:state")).unwrap();
    writeln!(s, "loadstate 13 state_file_assets").unwrap();
    writeln!(s, "block 13 8 1 1").unwrap();
    // Effect passthrough with 2 input channels and 1 output; stereo bus ambiguity; instrument.
    writeln!(s, "load 11 {b} {} {defaults}", id("urn:oscairn:test:effect")).unwrap();
    writeln!(s, "info 11").unwrap();
    writeln!(s, "block 11 16 2 1").unwrap();
    writeln!(s, "load 14 {b} {} {defaults}", id("urn:oscairn:test:stereo")).unwrap();
    writeln!(s, "info 14").unwrap();
    writeln!(s, "block 14 16 2 2").unwrap();
    writeln!(s, "load 15 {b} {} {defaults}", id("urn:oscairn:test:instrument")).unwrap();
    writeln!(s, "info 15").unwrap();
    writeln!(s, "presets 15").unwrap();
    writeln!(s, "preset 15 {}", id("urn:oscairn:test:instrument-preset")).unwrap();
    event_lines(&mut s, &[Event::note(true, 60, 1.0, 0, 0, 0, -1)]);
    writeln!(s, "block 15 16 1 1").unwrap();
    // Sample-rate scaling and transport outputs at 44100 and 96000.
    writeln!(s, "load 16 {b} {} 44100 512 0 16384 1048576 4194304", id("urn:oscairn:test:audit")).unwrap();
    writeln!(s, "info 16").unwrap();
    writeln!(s, "values 16").unwrap();
    event_lines(&mut s, &[param_event(9, 30000.0, 0), param_event(10, 0.25, 0), param_event(11, -1.5, 0), Event::note(true, 60, 1.0, 5, 0, 0, -1)]);
    writeln!(s, "block 16 64 1 1").unwrap();
    let flags = (CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE | CLAP_TRANSPORT_IS_PLAYING) as u64;
    let beats = (2.5 * CLAP_BEATTIME_FACTOR as f64) as i64 as u64;
    let seconds = (0.5 * CLAP_SECTIME_FACTOR as f64) as i64 as u64;
    let bar_start = 0u64;
    writeln!(s, "transport 1 {flags:x} {beats:x} {seconds:x} {:x} {:x} {bar_start:x} 7 6 8", bits(120.0), bits(0.1)).unwrap();
    writeln!(s, "block 16 8 1 1").unwrap();
    writeln!(s, "load 17 {b} {} 96000 512 0 16384 1048576 4194304", id("urn:oscairn:test:audit")).unwrap();
    writeln!(s, "info 17").unwrap();
    event_lines(&mut s, &[param_event(9, 50000.0, 0)]);
    writeln!(s, "block 17 16 1 1").unwrap();
    s
}

/// A test's folder, with `rust` in it to run in and the fixture bundle at a path of one length in every run;
/// none where no bundle is named: other ctests run `cargo test` without a filter, and only lv2-host-rust names it.
fn work(tag: &str) -> Option<(PathBuf, String)> {
    let fixture = std::env::var_os("OSCAIRN_LV2_TEST_BUNDLE")?;
    let root = recorded::folder(&format!("lv2-host-{tag}"));
    let _ = fs::remove_dir_all(&root);
    let bundle = root.join("test fixture.lv2");
    for dir in [&root.join("rust"), &bundle] {
        fs::create_dir_all(dir).expect("a work directory");
    }
    for file in fs::read_dir(fixture).expect("the fixture bundle") {
        let file = file.expect("a file of the bundle");
        fs::copy(file.path(), bundle.join(file.file_name())).expect("copies the bundle");
    }
    Some((root, bundle.to_str().expect("a UTF-8 path").into()))
}

fn run_oracle(script: &str) -> String {
    CPP.text(script)
}

fn first_difference(expected: &str, actual: &str) -> String {
    let a: Vec<&str> = expected.lines().collect();
    let b: Vec<&str> = actual.lines().collect();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or("<missing>");
        let y = b.get(i).copied().unwrap_or("<missing>");
        if x != y {
            let from = i.saturating_sub(3);
            let to = (i + 3).min(a.len().max(b.len()));
            let mut out = format!("first difference at line {}:\n--- C++\n", i + 1);
            for j in from..to {
                out.push_str(&format!("{}: {}\n", j + 1, a.get(j).copied().unwrap_or("<missing>")));
            }
            out.push_str("--- Rust\n");
            for j in from..to {
                out.push_str(&format!("{}: {}\n", j + 1, b.get(j).copied().unwrap_or("<missing>")));
            }
            out.push_str(&format!("--- around C++\n{x}\n--- around Rust\n{y}\n"));
            return out;
        }
    }
    "no differing line".to_string()
}

/// The whole host script, as the C++ host answered it, through the Rust port: every output at full precision.
#[test]
fn the_host_matches_the_cpp() {
    let Some((root, bundle)) = work("diff") else { return };
    let (rust, empty) = (root.join("rust"), root.join("empty.lv2"));
    fs::create_dir_all(&empty).expect("an empty bundle");
    fs::write(rust.join("asset-file.txt"), "3.25\n").expect("the resolved asset file");
    fs::create_dir_all(rust.join("empty-state")).expect("an empty state directory");
    fs::write(rust.join("empty-state/state.ttl"), b"").expect("an empty state file");
    fs::create_dir_all(rust.join("oversized-state")).expect("an oversized state directory");
    let file = fs::File::create(rust.join("oversized-state/state.ttl")).expect("an oversized state file");
    file.set_len(MAX_STATE_BYTES + 1).expect("the oversized state file length");
    let mut script = scenario(&bundle, empty.to_str().expect("a UTF-8 path"));
    script.push_str(&scenario_rest(&bundle));
    let expected = run_oracle(&script);
    let actual = rust_lines(&script, &rust);
    assert!(expected == actual, "{}", first_difference(&expected, &actual));
    let lines = expected.lines().count();
    assert!(lines > 2500, "the script produced its transcript: {lines} lines");
    let empty_state = format!("loadstate 7 err {}", hex(b"Cannot read LV2 state"));
    let oversized_state = format!("loadstate 7 err {}", hex(b"LV2 state file exceeds size limit"));
    for line in ["load 1 ok", "load 3 ok", "load 4 ok", "preset 7 ok", "save 10 ok", "loadstate 12 ok", "block 16 1 64 1 1", "block 17 1 16 1 1"] {
        assert!(expected.lines().any(|l| l == line), "the transcript has {line}");
    }
    for line in [empty_state.as_str(), oversized_state.as_str()] {
        assert!(expected.lines().any(|l| l == line), "the transcript has {line}");
    }
    let _ = fs::remove_dir_all(&root);
}

fn run_script_pair(root: &Path, script: &str) -> (String, String) {
    let expected = run_oracle(script);
    let actual = rust_lines(script, &root.join("rust"));
    let _ = fs::remove_dir_all(root);
    (expected, actual)
}

/// Patch properties: properties(), requestProperty(), setProperty(), service(), propertyValue().
#[test]
fn patch_properties_match_the_cpp() {
    let Some((root, bundle)) = work("patch") else { return };
    let b = hex(bundle.as_bytes());
    let val_uri = id("urn:oscairn:test:value");
    let text_uri = id("urn:oscairn:test:text");
    let missing_uri = id("urn:oscairn:test:unknown");
    let mut s = String::new();
    writeln!(s, "load 0 {b} {} 48000 512 0 16384 1048576 4194304", id("urn:oscairn:test:patch")).unwrap();
    writeln!(s, "props 0").unwrap();
    writeln!(s, "propval 0 {val_uri}").unwrap();
    writeln!(s, "propval 0 {text_uri}").unwrap();
    // Request initial values via patch:Get.
    writeln!(s, "reqprop 0 {val_uri}").unwrap();
    writeln!(s, "reqprop 0 {text_uri}").unwrap();
    writeln!(s, "reqprop 0 {missing_uri}").unwrap();
    writeln!(s, "block 0 16 1 1").unwrap();
    writeln!(s, "service 0").unwrap();
    writeln!(s, "propval 0 {val_uri}").unwrap();
    writeln!(s, "propval 0 {text_uri}").unwrap();
    // Set new values via patch:Set (and reject mismatched type / unknown URI).
    writeln!(s, "setprop 0 {val_uri} int 7").unwrap();
    writeln!(s, "setprop 0 {missing_uri} float {:08x}", 2.5f32.to_bits()).unwrap();
    writeln!(s, "setprop 0 {val_uri} float {:08x}", 3.75f32.to_bits()).unwrap();
    writeln!(s, "setprop 0 {text_uri} string {}", hex(b"hello-patch")).unwrap();
    writeln!(s, "block 0 16 1 1").unwrap();
    writeln!(s, "service 0").unwrap();
    writeln!(s, "propval 0 {val_uri}").unwrap();
    writeln!(s, "propval 0 {text_uri}").unwrap();
    let (expected, actual) = run_script_pair(&root, &s);
    assert!(expected == actual, "{}", first_difference(&expected, &actual));
    assert!(expected.contains(&format!("propval 0 {val_uri} float {:08x}", 1.25f32.to_bits())));
    assert!(expected.contains(&format!("propval 0 {val_uri} float {:08x}", 3.75f32.to_bits())));
    assert!(expected.contains(&format!("propval 0 {text_uri} string {}", hex(b"hello-patch"))));
}

/// Transport with CLAP_TRANSPORT_HAS_BEATS_TIMELINE and NO tempo, at start == 0 and mid-block start > 0.
#[test]
fn transport_without_tempo_matches_the_cpp() {
    let Some((root, bundle)) = work("notempo") else { return };
    let b = hex(bundle.as_bytes());
    let mut s = String::new();
    writeln!(s, "load 0 {b} {} 48000 512 0 16384 1048576 4194304", id("urn:oscairn:test:audit")).unwrap();
    // 1. start == 0, playing, beats timeline + time signature, NO tempo: beat/bar/barBeat MUST be sent.
    let no_tempo_flags = (CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE | CLAP_TRANSPORT_IS_PLAYING) as u64;
    let beats1 = (5.5 * CLAP_BEATTIME_FACTOR as f64) as i64 as u64;
    let seconds1 = CLAP_SECTIME_FACTOR as u64;
    let bar_start1 = (4 * CLAP_BEATTIME_FACTOR) as u64;
    writeln!(s, "transport 1 {no_tempo_flags:x} {beats1:x} {seconds1:x} {:x} {:x} {bar_start1:x} 2 4 4", bits(0.0), bits(0.0)).unwrap();
    writeln!(s, "block 0 64 1 1").unwrap();
    // 2. Mid-block split (start == 0 and start == 17) without tempo: beat sent at start == 0, NOT re-sent at start == 17.
    let beats2 = (9.25 * CLAP_BEATTIME_FACTOR as f64) as i64 as u64;
    let bar_start2 = (8 * CLAP_BEATTIME_FACTOR) as u64;
    writeln!(s, "transport 1 {no_tempo_flags:x} {beats2:x} {seconds1:x} {:x} {:x} {bar_start2:x} 3 4 4", bits(0.0), bits(0.0)).unwrap();
    event_lines(&mut s, &[param_event(0, 1.0, 17)]);
    writeln!(s, "block 0 64 1 1").unwrap();
    let (expected, actual) = run_script_pair(&root, &s);
    assert!(expected == actual, "{}", first_difference(&expected, &actual));
    // Verify the fixture actually observed beat == 5.5 on block 1 and beat == 9.25 on block 2.
    assert!(expected.contains(&format!("value 0 7 {}", f64hex(5.5))));
    assert!(expected.contains(&format!("value 0 7 {}", f64hex(9.25))));
}

/// Emitting > 512 MIDI events in a single block must drop past 512 and set outputPanic, matching C++.
#[test]
fn emitted_midi_overflow_matches_the_cpp() {
    let Some((root, bundle)) = work("midioverflow") else { return };
    let b = hex(bundle.as_bytes());
    let mut s = String::new();
    writeln!(s, "load 0 {b} {} 48000 512 0 16384 1048576 4194304", id("urn:oscairn:test:synth")).unwrap();
    // 520 MIDI CC events in one block; synth echoes all 520 to events_out, exceeding maxBlockEvents (512).
    for i in 0..520u32 {
        let e = Event::midi(0xb0, (i % 120) as u8, 64, i % 64, 0);
        writeln!(s, "event {}", hex(&e.bytes)).unwrap();
    }
    writeln!(s, "block 0 64 1 1").unwrap();
    let (expected, actual) = run_script_pair(&root, &s);
    assert!(expected == actual, "{}", first_difference(&expected, &actual));
    // C++ drops the 8 excess events and sets outputPanic (so emitted count is 512, dropped_events == 8).
    assert!(expected.contains("events 512\n"));
}

/// The value for a save is the one set last at every moment of the block that takes it: queued, or already in the plugin (#839).
#[test]
fn a_set_is_never_lost_between_the_queue_and_the_plugin() {
    struct Shared(Box<Host>);
    // SAFETY: as an engine shares it: one thread calls process alone, the other only the control thread's calls.
    unsafe impl Sync for Shared {}
    let Some((root, bundle)) = work("queued") else { return };
    let host = Shared(load_lv2_plugin(&bundle, "urn:oscairn:test:synth", 48000.0, 32, ProcessingMode::Realtime, Lv2BufferLimits::default()).expect("loads"));
    let (host, stop) = (&host, &std::sync::atomic::AtomicBool::new(false));
    let lost = std::thread::scope(|scope| {
        scope.spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                // SAFETY: this thread alone; no buffers, no events.
                unsafe { host.0.process(std::ptr::null(), 0, std::ptr::null_mut(), 0, 32, std::ptr::null(), 0, std::ptr::null()) };
            }
        });
        let lost = (0..200_000).find_map(|i| {
            let gain = f64::from(i % 64 + 1) / 64.0;
            while !host.0.set_parameter(0, gain) {
                std::thread::yield_now(); // the queue is full
            }
            (0..20).map(|_| host.0.saved_value(0)).find(|&v| v != gain).map(|v| (i, gain, v))
        });
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        lost
    });
    assert_eq!(lost, None, "(the set, its value, the value read)");
    let _ = fs::remove_dir_all(root);
}
