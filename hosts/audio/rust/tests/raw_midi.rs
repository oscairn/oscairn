// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RawMidi's sequencer port name against the C++ (hosts/audio/RawMidi.h and RawMidi_linux.cpp): the same records
// through both, every output name compared byte for byte. The C++'s answers are recorded
// (tests/recorded/raw_midi.txt); nothing touches a device.

use oscairn_audio_host::raw_midi::{sequencer_port_name, RawMidiPort};
use std::fmt::Write;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/raw_midi.txt"));

fn run_oracle(input: &[u8]) -> String {
    CPP.text(input)
}

fn record(subdevice: &str, device: &str, ports: u32, card: i32, device_number: i32, subdevice_number: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for name in [subdevice, device] {
        out.extend_from_slice(&(name.len() as u32).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
    }
    out.extend_from_slice(&ports.to_be_bytes());
    out.extend_from_slice(&card.to_be_bytes());
    out.extend_from_slice(&device_number.to_be_bytes());
    out.extend_from_slice(&subdevice_number.to_be_bytes());
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

#[test]
fn sequencer_port_name_matches_the_cpp() {
    let mut cases: Vec<(&str, &str, u32, i32, i32, u32)> = vec![
        // hosts/audio/raw_midi_test.cpp.
        ("SMK-37 MIDI 1", "SMK-37", 1, 2, 0, 0),
        ("", "Virtual Raw MIDI", 4, 1, 0, 2),
        ("", "UM-ONE", 1, 1, 0, 0),
        ("", "", 1, 3, 1, 0),
        ("", "", 2, 3, 1, 1),
        // Boundaries: ports 0, 1, 2 and the extreme numbers; negative and extreme card/device.
        ("", "", 0, 0, 0, 0),
        ("", "", 0, 3, 1, 5),
        ("", "Dev", 0, 3, 1, 5),
        ("Sub", "Dev", 0, 3, 1, 5),
        ("", "Dev", 1, 3, 1, u32::MAX),
        ("", "Dev", 2, 3, 1, u32::MAX),
        ("", "Dev", u32::MAX, 3, 1, u32::MAX),
        ("", "", 1, -1, -1, 0),
        ("", "", 2, i32::MIN, i32::MAX, u32::MAX),
        ("", "", 1, i32::MAX, i32::MIN, 0),
        // Hostile names: whitespace, control characters, newlines, NUL, UTF-8, and a long one.
        (" ", " ", 1, 0, 0, 0),
        ("\n", "\t", 2, 1, 2, 3),
        ("\0", "Dev\0Name", 2, 4, 5, 6),
        ("é", "デバイス", 2, 7, 8, 9),
        ("a b c", "", 2, 10, 11, 12),
    ];
    let long = "x".repeat(5000);
    cases.push((&long, &long, 3, 1, 1, 2));
    let mut input = Vec::new();
    let mut want = String::new();
    for &(subdevice, device, ports, card, device_number, subdevice_number) in &cases {
        input.extend_from_slice(&record(subdevice, device, ports, card, device_number, subdevice_number));
        let name = sequencer_port_name(subdevice, device, ports, card, device_number, subdevice_number);
        want.push_str(&hex(name.as_bytes()));
        want.push('\n');
    }
    let expected = run_oracle(&input);
    assert!(expected == want, "sequencerPortName:\n--- C++\n{expected}\n--- Rust\n{want}");
}

#[test]
fn sequencer_port_name_matches_the_cpp_on_randomized_names() {
    let mut state = 0xCAFE_BABE_1234_5678u64;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };
    let mut input = Vec::new();
    let mut want = String::new();
    for _ in 0..300 {
        let len1 = (next() % 24) as usize;
        let len2 = (next() % 24) as usize;
        let make = |len: usize, next: &mut dyn FnMut() -> u32| -> String {
            let mut s = String::new();
            for _ in 0..len {
                let c = char::from_u32(0x20 + next() % 0x5F).unwrap_or('?');
                s.push(c);
            }
            s
        };
        let subdevice = make(len1, &mut next);
        let device = make(len2, &mut next);
        let ports = match next() % 4 {
            0 => 0,
            1 => 1,
            2 => 2 + next() % 30,
            _ => u32::MAX,
        };
        let card = (next() as i32).wrapping_sub(i32::MAX / 2);
        let device_number = (next() as i32).wrapping_sub(i32::MAX / 2);
        let subdevice_number = if next() % 2 == 0 { 0 } else { next() };
        input.extend_from_slice(&record(&subdevice, &device, ports, card, device_number, subdevice_number));
        let name = sequencer_port_name(&subdevice, &device, ports, card, device_number, subdevice_number);
        want.push_str(&hex(name.as_bytes()));
        want.push('\n');
    }
    let expected = run_oracle(&input);
    assert!(expected == want, "randomized sequencerPortName:\n--- C++\n{expected}\n--- Rust\n{want}");
}

#[test]
fn port_struct_holds_identifier_and_name() {
    let port = RawMidiPort { identifier: "hw:1,0,2".to_string(), name: "Virtual Raw MIDI-2".to_string() };
    assert_eq!(port.identifier, "hw:1,0,2");
    assert_eq!(port.name, "Virtual Raw MIDI-2");
}
