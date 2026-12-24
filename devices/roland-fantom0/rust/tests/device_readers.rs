// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The device readers' Rust port against the C++ (devices/roland-fantom0/src/DeviceReaders.cpp): the same inputs
// through both, keyboardInputs() and panelLamps()'s resolution compared. The C++'s answers are recorded
// (tests/recorded/device_readers.txt); nothing touches a real device, and the map is the one shipped then
// (tests/recorded/fantom-07.json), read by the C++ PanelMap::parse and by the Rust parser.
//
// The C++ panelLamps sends through a BmcLamps whose bucket starts full at 200 and refills on the steady
// clock; the Rust Lamps takes the time as a parameter. This keeps every call's distinct changes small
// and the total under 200, so neither bucket ever refuses and both send exactly the changed frames: the
// resolution (which the C++ runs) is what is compared, the bucket (BmcLink.h's, ported and tested
// elsewhere) is held still on both sides.

use oscairn_fantom_link::{keyboard_inputs, resolve_lamps, LampSet, Lamps, PanelMap};
use std::path::PathBuf;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered (tests/recorded/device_readers.txt, core/test-support/recorded.rs).
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/device_readers.txt"));

/// The shipped map, by which the C++ was asked.
fn map_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../panels/fantom-07.json")
}

/// The map as it was when the C++ answered: the shipped one may change.
fn recorded_map() -> PanelMap {
    PanelMap::parse(include_str!("recorded/fantom-07.json")).expect("the map parses")
}

/// The oracle's output for `input` on stdin, in `mode`.
fn run(mode: &str, input: &[u8]) -> String {
    CPP.text([mode.as_bytes(), b"\0", map_path().to_string_lossy().as_bytes(), b"\0", input].concat())
}

/// keyboardInputs() through both, compared line for line.
#[test]
fn keyboard_inputs_are_equal() {
    let expected = run("inputs", b"");
    let want: String = keyboard_inputs().iter().map(|(name, key)| format!("input {name} {key}\n")).collect();
    assert!(expected == want, "keyboardInputs:\n--- C++\n{expected}\n--- Rust\n{want}");
}

/// One lamp-set record as the oracle reads it: a line "<M>" then M ten-field lamp lines.
fn record(set: &[LampSet]) -> String {
    let mut out = format!("{}\n", set.len());
    for l in set {
        // An empty control cannot be a space-separated token; the oracle reads \x01 as the empty name.
        let control = if l.control.is_empty() { "\u{1}".to_string() } else { l.control.clone() };
        out.push_str(&format!(
            "{} {} {} {} {} {} {} {} {} {}\n",
            control,
            if l.number.is_some() { 1 } else { 0 },
            l.number.unwrap_or(0),
            if l.on { 1 } else { 0 },
            if l.level.is_some() { 1 } else { 0 },
            l.level.unwrap_or(0),
            if l.color.is_some() { 1 } else { 0 },
            l.color.map_or(0, |c| c[0]),
            l.color.map_or(0, |c| c[1]),
            l.color.map_or(0, |c| c[2]),
        ));
    }
    out
}

/// The same lamp-set records through both, compared line by line. One `Lamps` is kept across every call,
/// as the C++ panelLamps keeps one BmcLamps, so a lamp already at a level sends nothing on the next call.
fn differential(name: &str, sets: &[Vec<LampSet>]) {
    let map = recorded_map();
    let mut input = format!("{}\n", sets.len());
    for set in sets {
        input.push_str(&record(set));
    }
    let expected = run("lamps", input.as_bytes());
    let frames = std::cell::RefCell::new(String::new());
    let mut lamps = Lamps::new(
        |f: &[u8; 12]| {
            for b in f {
                frames.borrow_mut().push_str(&format!("{b:02x}"));
            }
            true
        },
        200.0,
    );
    let mut want = String::new();
    for set in sets {
        frames.borrow_mut().clear();
        let (numbers, unknown) = resolve_lamps(&map, set);
        let sent = lamps.set(&numbers, 0.0);
        want.push_str(&format!("call {sent} {}", unknown.len()));
        for u in &unknown {
            want.push_str(&format!(" {u}"));
        }
        want.push_str(" frames");
        want.push_str(&frames.borrow());
        want.push('\n');
    }
    assert!(expected == want, "{name}:\n--- C++\n{expected}\n--- Rust\n{want}");
}

fn lamp(control: &str) -> LampSet {
    LampSet { control: control.into(), ..Default::default() }
}

#[test]
fn panel_lamps_resolution_is_equal() {
    // Every case the C++ panel_lamp_test uses: on/off is 150 and 0, a level 0-255 unchanged, the same
    // level twice sends nothing, a pad's color sets its three lamps, an unknown control sends nothing.
    let mut on = lamp("button:1");
    on.on = true;
    let mut off = lamp("button:1");
    off.on = false;
    let mut level = lamp("button:1");
    level.level = Some(60);
    let mut pad = lamp("pad:1");
    pad.color = Some([10, 20, 30]);
    let unknown = lamp("nope");
    let sets = vec![
        vec![on.clone()],
        vec![off.clone()],
        vec![level.clone(), level.clone()],
        vec![pad.clone(), pad.clone()],
        vec![unknown.clone()],
        // A lamp by number is sent as it is; a control by name needs the map's lamp.
        vec![LampSet { control: "whatever".into(), number: Some(82), on: true, ..Default::default() }],
        // A number sends even with no control name.
        vec![LampSet { control: String::new(), number: Some(83), on: true, ..Default::default() }],
        // A color on a control with no colored lamps is unknown.
        vec![LampSet { control: "button:1".into(), color: Some([1, 2, 3]), ..Default::default() }],
        // Level with on: the level is the lamp's own, on/off is not consulted; a zero level with on
        // set is still 0, not the on/off 150.
        vec![LampSet { control: "button:1".into(), on: true, level: Some(61), ..Default::default() }],
        vec![LampSet { control: "button:1".into(), on: false, level: Some(62), ..Default::default() }],
        vec![LampSet { control: "button:1".into(), on: true, level: Some(0), ..Default::default() }],
        // The level's extremes are sent unchanged.
        vec![LampSet { control: "button:2".into(), level: Some(255), ..Default::default() }],
        // A color on a control with only red and green lamps sends those two (button:101: red 74,
        // green 66); a control with colored lamps and no plain lamp (tempo: red 2, green 1) likewise.
        vec![LampSet { control: "button:101".into(), color: Some([7, 8, 9]), ..Default::default() }],
        vec![LampSet { control: "tempo".into(), color: Some([4, 5, 6]), ..Default::default() }],
        // Empty set: nothing sent, none unknown.
        vec![],
    ];
    differential("the C++ panel_lamp_test cases", &sets);

    // DEC and INC: no lamp of theirs is known (docs/fantom-0.md, "What it does not do yet"), so they are answered
    // unknown and nothing is guessed at. When their numbers are found, the map gains them and this goes.
    let (mut dec, mut inc) = (lamp("dec"), lamp("inc"));
    (dec.on, inc.on) = (true, true);
    let map = PanelMap::parse(&std::fs::read_to_string(map_path()).unwrap()).unwrap();
    assert_eq!(resolve_lamps(&map, &[dec.clone(), inc.clone()]), (vec![], vec!["dec".to_string(), "inc".to_string()]));
    differential("DEC and INC", &[vec![dec, inc]]);
    // TEMPO by on and off, which blinks it on the beat (#471): its green lamp, since the recorded map.
    let mut tempo = lamp("tempo");
    tempo.on = true;
    assert_eq!(resolve_lamps(&map, &[tempo]), (vec![(1, 150)], vec![]));

    // At least 200 generated hostile inputs: garbage controls, out-of-range numbers and levels, colors
    // on controls with and without colored lamps, and the empty set, all against the real map. The C++
    // BmcLamps bucket starts full at 200 and refills on the steady clock; the calls run in microseconds,
    // so the cumulative distinct pairs requested are capped below 150 (inputs past the cap become empty)
    // to keep the C++ from refusing. A refused call throws in the C++ and is not a resolution difference.
    let map = recorded_map();
    let mut hostile: Vec<Vec<LampSet>> = Vec::new();
    let names = ["button:1", "button:101", "pad:1", "pad:9", "tempo", "nope", "", "BUTTON:1", "pad:1x", "pad:-1", "pad:01", "encoder:1"];
    let mut seed = 0x1234_5678u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut seen: std::collections::BTreeSet<(u16, u8)> = std::collections::BTreeSet::new();
    for _ in 0..200 {
        let count = (next() % 6) as usize; // 0..5 lamps, and the empty set
        let mut set = Vec::new();
        for _ in 0..count {
            let mut l = lamp(names[(next() as usize) % names.len()]);
            match next() % 6 {
                0 => l.number = Some((next() % 1100) as u16), // past the 1024 array end
                1 => l.level = Some((next() % 300) as u8),    // past 255 (wraps, as the C++ cast does)
                2 => l.color = Some([next() as u8, next() as u8, next() as u8]),
                3 => l.on = next() % 2 == 0,
                4 => {
                    // A level with on set: the level wins.
                    l.on = next() % 2 == 0;
                    l.level = Some((next() % 300) as u8);
                }
                _ => {}
            }
            set.push(l);
        }
        let (numbers, _) = resolve_lamps(&map, &set);
        let fresh: Vec<(u16, u8)> = numbers.iter().copied().filter(|p| !seen.contains(p)).collect();
        if seen.len() + fresh.len() > 150 {
            hostile.push(Vec::new()); // past the cap: an empty call, nothing new requested
        } else {
            seen.extend(fresh);
            hostile.push(set);
        }
    }
    differential("200 hostile lamp sets", &hostile);
}