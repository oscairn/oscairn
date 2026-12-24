// SPDX-License-Identifier: AGPL-3.0-or-later
//! Differential tests for the pure Mackie mapping: against what the C++ answered
//! (tests/recorded/control_surface.txt).

use oscairn_audio_host::control_surface::{mackie, Action, Assignment, Bank, KnobFeedback, MackieControl, MackieState, Part, ResolvedControl};
use oscairn_audio_host::profile::{BankKind, ControlGroup, Encoding, GroupRow};
use std::fmt::Write as _;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/control_surface.txt"));

#[derive(Clone)]
enum Op {
    Parse(Vec<u8>),
    Handle(Vec<u8>),
    Feedback(bool),
    Knobs(u64),
    Reset,
}
fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes {
        write!(out, "{byte:02x}").unwrap();
    }
    if out.is_empty() {
        "-".into()
    } else {
        out
    }
}
fn script(ops: &[Op]) -> String {
    let mut out = String::new();
    for op in ops {
        match op {
            Op::Parse(bytes) => writeln!(out, "parse {}", hex(bytes)).unwrap(),
            Op::Handle(bytes) => writeln!(out, "handle {}", hex(bytes)).unwrap(),
            Op::Feedback(display) => writeln!(out, "feedback {}", u8::from(*display)).unwrap(),
            Op::Knobs(gain) => writeln!(out, "knobs {gain:016x}").unwrap(),
            Op::Reset => out.push_str("reset\n"),
        }
    }
    out.push_str("exit\n");
    out
}
fn run_cpp(ops: &[Op]) -> String {
    CPP.text(script(ops))
}

fn bits(value: f64) -> String {
    format!("{:016x}", value.to_bits())
}
fn state() -> MackieState {
    MackieState {
        parts: vec![
            Part { id: 1, name: "Keys".into(), level: 0.5, ..Part::default() },
            Part { id: 2, name: "Bass Line".into(), level: 1.0, mute: true, ..Part::default() },
            Part { id: 3, name: "Pad".into(), level: 0.0, solo: true, ..Part::default() },
        ],
        playing: false,
    }
}
fn banks() -> Vec<Bank> {
    let first = Bank {
        slots: vec![
            Assignment::parameter(11, 7),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
        ],
    };
    let second = Bank {
        slots: vec![
            Assignment::parameter(12, 1),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
            Assignment::default(),
        ],
    };
    vec![first, second]
}
fn print_actions(out: &mut String, actions: &[Action], mcu: &MackieControl) {
    for action in actions {
        writeln!(
            out,
            "A {} {} {} {} {} {} {} {}",
            action.kind as u8,
            action.target.kind as u8,
            action.target.node,
            action.target.param,
            action.target.id,
            bits(action.value),
            action.part,
            u8::from(action.on)
        )
        .unwrap();
    }
    writeln!(out, "M {} {}", mcu.selected(), mcu.page()).unwrap();
}
fn groups() -> Vec<ControlGroup> {
    let encoders = ControlGroup {
        kind: "encoders".into(),
        count: 4,
        rows: vec![GroupRow { name: "Assign 1".into(), bank: BankKind::Assign }, GroupRow { name: "Assign 2".into(), bank: BankKind::Assign }],
        midi: oscairn_audio_host::profile::GroupMidi {
            device: "modx-m-usb".into(),
            numbers: vec![17, 18, 19, 20, 21, 22, 23, 24],
            feedback: true,
            ..Default::default()
        },
        ..ControlGroup::default()
    };
    let faders = ControlGroup {
        kind: "faders".into(),
        count: 1,
        midi: oscairn_audio_host::profile::GroupMidi { device: "modx-m-usb".into(), numbers: vec![70], ..Default::default() },
        ..ControlGroup::default()
    };
    let mut relative = encoders.clone();
    relative.midi.device = "smk37-elite".into();
    relative.midi.encodings = vec![Encoding::Steps];
    relative.midi.numbers = vec![38, 37, 36, 35, 34, 33, 32, 31];
    vec![encoders, faders, relative]
}
fn resolved() -> Vec<ResolvedControl> {
    let one = ResolvedControl { group: 0, index: 0, target: Assignment::parameter(11, 7) };
    let two = ResolvedControl { group: 0, index: 1, target: Assignment::parameter(11, 99) };
    let blank = ResolvedControl { group: 0, index: 2, target: Assignment::default() };
    let fader = ResolvedControl { group: 1, index: 0, target: Assignment::parameter(11, 7) };
    let stepped = ResolvedControl { group: 2, index: 0, target: Assignment::parameter(11, 7) };
    vec![one, two, blank, fader, stepped]
}
fn run_rust(ops: &[Op]) -> String {
    let mut mcu = MackieControl::default();
    let mut back = KnobFeedback::default();
    let mut out = String::new();
    for op in ops {
        match op {
            Op::Parse(bytes) => {
                if let Some(event) = mackie::parse(bytes) {
                    writeln!(out, "E {} {} {} {} {} {}", event.kind as u8, event.strip, u8::from(event.pressed), bits(event.value), event.steps, event.note)
                        .unwrap();
                } else {
                    out.push_str("N\n");
                }
            }
            Op::Handle(bytes) => {
                let actions = mcu.handle(&state(), |_, _| banks(), bytes, |_| 0.5);
                print_actions(&mut out, &actions, &mcu);
            }
            Op::Feedback(display) => {
                for message in mcu.feedback(&state(), *display) {
                    writeln!(out, "F {}", hex(&message)).unwrap();
                }
            }
            Op::Knobs(gain_bits) => {
                let gain = f64::from_bits(*gain_bits);
                for message in back.update(&groups(), &resolved(), &[1], |target| if target.param == 7 { gain } else { 1.0 }) {
                    writeln!(out, "K {} {} {}", hex(message.device.as_bytes()), message.port, hex(&message.bytes)).unwrap();
                }
            }
            Op::Reset => {
                mcu.reset();
                back.reset();
            }
        }
    }
    out
}
fn check(ops: &[Op]) {
    assert_eq!(run_rust(ops), run_cpp(ops), "script:\n{}", script(ops));
}

#[test]
fn reference_mapping_feedback_and_knobs_match_cpp() {
    let ops = vec![
        Op::Parse(vec![0x90, 0x5e, 0x7f]),
        Op::Parse(vec![0x90, 0x5e, 0]),
        Op::Parse(vec![0x80, 0x5e, 0x40]),
        Op::Parse(vec![0x90, 0x1b, 0x7f]),
        Op::Parse(vec![0x90, 0x6a, 0]),
        Op::Parse(vec![0xe2, 0x7f, 0x7f]),
        Op::Parse(vec![0xe8, 0, 0x40]),
        Op::Parse(vec![0xe9, 0, 0]),
        Op::Parse(vec![0xb0, 0x17, 0x41]),
        Op::Parse(vec![0xb0, 0x3c, 0x45]),
        Op::Parse(vec![0xb0, 0x07, 0x40]),
        Op::Parse(vec![0x90, 0x5e]),
        Op::Handle(vec![0x90, 0x5e, 0x7f]),
        Op::Handle(vec![0x90, 0x5d, 0x7f]),
        Op::Handle(vec![0x90, 0x5e, 0]),
        Op::Handle(vec![0x90, 0x19, 0x7f]),
        Op::Handle(vec![0x90, 0x11, 0x7f]),
        Op::Handle(vec![0x90, 0x08, 0x7f]),
        Op::Handle(vec![0xe2, 0, 0x40]),
        Op::Handle(vec![0xe8, 0, 0x40]),
        Op::Handle(vec![0x90, 0x60, 0x7f]),
        Op::Handle(vec![0x90, 0x61, 0x7f]),
        Op::Handle(vec![0xb0, 0x3c, 0x05]),
        Op::Handle(vec![0xb0, 0x10, 3]),
        Op::Handle(vec![0x90, 0x63, 0x7f]),
        Op::Handle(vec![0xb0, 0x10, 0x41]),
        Op::Feedback(true),
        Op::Feedback(false),
        Op::Reset,
        Op::Knobs(0x3fe0000000000000),
        Op::Knobs(0x3fd0000000000000),
        Op::Knobs(0x3fe0000000000000),
    ];
    check(&ops);
}

#[test]
fn randomized_messages_match_cpp() {
    let mut random = 0x1234_5678_9abc_def0u64;
    let mut next = || {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        random
    };
    let mut ops = Vec::new();
    for index in 0..120 {
        let len = (next() % 5) as usize;
        let bytes = (0..len).map(|_| (next() & 0xff) as u8).collect::<Vec<_>>();
        if index % 3 == 0 {
            ops.push(Op::Parse(bytes));
        } else {
            ops.push(Op::Handle(bytes));
        }
        if index % 17 == 0 {
            ops.push(Op::Feedback(index % 2 == 0));
        }
        if index % 31 == 0 {
            ops.push(Op::Knobs(next()));
        }
    }
    ops.push(Op::Reset);
    check(&ops);
}
