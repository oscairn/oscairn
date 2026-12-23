// SPDX-License-Identifier: AGPL-3.0-or-later
//! control_surface.cpp's checks, with the values written in: Mackie Control messages parsed, mapped to the transport and parts and
//! fed back (LEDs, faders, scribble strips) as the state changes, and values sent back to a controller's knobs whose profile takes
//! them. The differential test beside this one replays random messages against recorded answers.
use oscairn_audio_host::control_surface::{
    mackie::{self, Kind},
    Action, ActionKind, Assignment, AssignmentKind, Bank, KnobFeedback, KnobMessage, MackieControl, MackieState, Part, ResolvedControl,
};
use oscairn_audio_host::profile::{ControlGroup, Encoding, GroupMidi, GroupRow, BankKind};

fn is(e: Option<mackie::Event>, kind: Kind, strip: u8, pressed: bool) -> bool {
    e.is_some_and(|e| e.kind == kind && e.strip == strip && e.pressed == pressed)
}
fn parse(m: &[u8]) -> Option<mackie::Event> {
    mackie::parse(m)
}

#[test]
fn parsing() {
    assert!(is(parse(&[0x90, 0x5E, 0x7F]), Kind::Play, 0, true) && is(parse(&[0x90, 0x5E, 0x00]), Kind::Play, 0, false) && is(parse(&[0x80, 0x5E, 0x40]), Kind::Play, 0, false), "Play pressed, and released by velocity 0 or a note off");
    assert!(
        is(parse(&[0x90, 0x5D, 0x7F]), Kind::Stop, 0, true)
            && is(parse(&[0x90, 0x5F, 0x7F]), Kind::Record, 0, true)
            && is(parse(&[0x90, 0x5B, 0x7F]), Kind::Rewind, 0, true)
            && is(parse(&[0x90, 0x5C, 0x7F]), Kind::FastForward, 0, true),
        "the transport buttons"
    );
    assert!(
        is(parse(&[0x90, 0x60, 0x7F]), Kind::Up, 0, true)
            && is(parse(&[0x90, 0x61, 0x7F]), Kind::Down, 0, true)
            && is(parse(&[0x90, 0x62, 0x7F]), Kind::Left, 0, true)
            && is(parse(&[0x90, 0x63, 0x7F]), Kind::Right, 0, true),
        "the cursors"
    );
    assert!(
        is(parse(&[0x90, 0x1B, 0x7F]), Kind::Select, 3, true)
            && is(parse(&[0x90, 0x11, 0x7F]), Kind::Mute, 1, true)
            && is(parse(&[0x90, 0x0F, 0x7F]), Kind::Solo, 7, true)
            && is(parse(&[0x90, 0x02, 0x7F]), Kind::Arm, 2, true),
        "a strip's select, mute, solo and record arm"
    );
    assert!(
        is(parse(&[0x90, 0x6A, 0x7F]), Kind::Touch, 2, true) && is(parse(&[0x90, 0x6A, 0x00]), Kind::Touch, 2, false) && is(parse(&[0x90, 0x70, 0x7F]), Kind::Touch, 8, true),
        "fader touch, the master's too"
    );
    let fader = parse(&[0xE2, 0x7F, 0x7F]);
    assert!(fader.is_some_and(|f| f.kind == Kind::Fader && f.strip == 2 && f.value == 1.0), "a fader at the top: 14-bit pitch bend on its strip's channel");
    let fader = parse(&[0xE8, 0x00, 0x40]);
    assert!(fader.is_some_and(|f| f.kind == Kind::Fader && f.strip == 8 && (f.value - 8192.0 / 16383.0).abs() < 1e-9), "the master fader, half way");
    assert!(parse(&[0xE9, 0, 0]).is_none(), "pitch bend past the master's channel is not a fader");
    assert!(parse(&[0xB0, 0x14, 0x03]).is_some_and(|v| v.kind == Kind::VPot && v.strip == 4 && v.steps == 3), "V-pot 5 three steps clockwise");
    assert!(parse(&[0xB0, 0x17, 0x41]).is_some_and(|v| v.kind == Kind::VPot && v.strip == 7 && v.steps == -1), "V-pot 8 a step counterclockwise");
    let (jog, back) = (parse(&[0xB0, 0x3C, 0x01]), parse(&[0xB0, 0x3C, 0x45]));
    assert!(jog.is_some_and(|j| j.kind == Kind::Jog && j.steps == 1) && back.is_some_and(|b| b.steps == -5), "the jog wheel, relative");
    assert!(parse(&[0x90, 0x54, 0x7F]).is_some_and(|b| b.kind == Kind::Button && b.note == 0x54), "another button, by its note");
    assert!(parse(&[0xB0, 0x07, 0x40]).is_none() && parse(&[0xC0, 0x01, 0x00]).is_none() && parse(&[0x90, 0x5E]).is_none(), "other controllers, program changes and short messages are not Mackie's");
}

/// Three parts, Bass muted, one of them solo.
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
/// The banks of the part with a synth (Gain, Tone) and a delay (Mix): the knobs, then the effects; none with nothing selected.
fn banks(selected: u32) -> Vec<Bank> {
    let slots = |first: Assignment| Bank { slots: std::iter::once(first).chain(std::iter::repeat(Assignment::default()).take(7)).collect() };
    if selected == 0 {
        return Vec::new();
    }
    vec![slots(Assignment::parameter(11, 7)), slots(Assignment::parameter(12, 1))]
}
fn set(kind: AssignmentKind, id: u32, value: f64) -> Action {
    Action { kind: ActionKind::Set, target: Assignment::of(kind, id), value, ..Action::default() }
}

#[test]
fn mapping() {
    let mut mcu = MackieControl::default();
    let st = state();
    let handle = |mcu: &mut MackieControl, m: &[u8]| mcu.handle(&st, |p, _| banks(p), m, |_| 0.5);
    let play = Action { kind: ActionKind::Play, ..Action::default() };
    let stop = Action { kind: ActionKind::Stop, ..Action::default() };
    assert!(handle(&mut mcu, &[0x90, 0x5E, 0x7F]) == [play] && handle(&mut mcu, &[0x90, 0x5D, 0x7F]) == [stop] && handle(&mut mcu, &[0x90, 0x5E, 0]).is_empty(), "Play and Stop play and stop; releases do nothing");
    assert!(handle(&mut mcu, &[0xB0, 0x10, 0x03]).is_empty() && mcu.selected() == 0, "nothing selected: the V-pots play nothing");
    assert!(handle(&mut mcu, &[0x90, 0x19, 0x7F]).is_empty() && mcu.selected() == 2, "Select on strip 2 selects the second part");
    assert!(handle(&mut mcu, &[0x90, 0x11, 0x7F]) == [set(AssignmentKind::PartMute, 2, 0.0)], "Mute on strip 2 unmutes the muted Bass");
    assert!(handle(&mut mcu, &[0x90, 0x10, 0x7F]) == [set(AssignmentKind::PartMute, 1, 1.0)], "and mutes Keys");
    let solo = |part, on| Action { kind: ActionKind::Solo, part, on, ..Action::default() };
    assert!(handle(&mut mcu, &[0x90, 0x08, 0x7F]) == [solo(1, true)] && handle(&mut mcu, &[0x90, 0x0A, 0x7F]) == [solo(3, false)], "Solo toggles a part's solo");
    let level = handle(&mut mcu, &[0xE2, 0x00, 0x40]);
    assert!(level.len() == 1 && level[0].target == Assignment::of(AssignmentKind::PartLevel, 3) && (level[0].value - 8192.0 / 16383.0).abs() < 1e-9, "the third fader is the third part's level");
    assert!(handle(&mut mcu, &[0x90, 0x1D, 0x7F]).is_empty() && handle(&mut mcu, &[0xE5, 0, 0x40]).is_empty() && handle(&mut mcu, &[0xE8, 0, 0x40]).is_empty(), "strips without a part, and the master fader, do nothing");
    handle(&mut mcu, &[0x90, 0x60, 0x7F]);
    let up = mcu.selected();
    handle(&mut mcu, &[0x90, 0x60, 0x7F]);
    assert!(up == 1 && mcu.selected() == 1, "up selects the part before, and stops at the first");
    handle(&mut mcu, &[0x90, 0x61, 0x7F]);
    assert_eq!(mcu.selected(), 2, "down the part after");
    handle(&mut mcu, &[0xB0, 0x3C, 0x05]);
    let jogged = mcu.selected();
    handle(&mut mcu, &[0xB0, 0x3C, 0x42]);
    assert!(jogged == 3 && mcu.selected() == 1, "the jog wheel moves the selection as far as it turns, stopping at the ends");
    let knob = handle(&mut mcu, &[0xB0, 0x10, 0x03]);
    assert!(knob.len() == 1 && knob[0].target == Assignment::parameter(11, 7) && (knob[0].value - (0.5 + 3.0 / 127.0)).abs() < 1e-9, "V-pot 1 steps the selected part's first knob: the synth's Gain");
    assert!(handle(&mut mcu, &[0xB0, 0x12, 0x01]).is_empty(), "a V-pot with nothing in its slot does nothing");
    handle(&mut mcu, &[0x90, 0x63, 0x7F]);
    let effect = handle(&mut mcu, &[0xB0, 0x10, 0x41]);
    assert!(mcu.page() == 1 && effect.len() == 1 && effect[0].target == Assignment::parameter(12, 1) && (effect[0].value - (0.5 - 1.0 / 127.0)).abs() < 1e-9, "right pages to the effects bank: the delay's mix");
    handle(&mut mcu, &[0x90, 0x63, 0x7F]);
    assert_eq!(mcu.page(), 1, "no page past the last");
    handle(&mut mcu, &[0x90, 0x62, 0x7F]);
    assert_eq!(mcu.page(), 0, "left pages back");
}

#[test]
fn feedback() {
    let mut mcu = MackieControl::default();
    let mut st = state();
    let mut all = mcu.feedback(&st, true);
    assert_eq!(all.len(), 8 * 3 + 8 + 2 + 1, "everything at first: three LEDs and a fader a strip, Play and Stop, the names");
    let has = |all: &[Vec<u8>], m: &[u8]| all.iter().any(|a| a == m);
    assert!(
        has(&all, &[0x90, 0x11, 0x7F]) && has(&all, &[0x90, 0x10, 0]) && has(&all, &[0x90, 0x0A, 0x7F]) && has(&all, &[0x90, 0x18, 0]) && has(&all, &[0x90, 0x14, 0]),
        "mute and solo LEDs as the parts are, nothing selected; strips without a part dark"
    );
    let half = (0.5f64 * 16383.0).round() as u32;
    assert!(
        has(&all, &[0xE0, (half & 0x7F) as u8, (half >> 7) as u8]) && has(&all, &[0xE1, 0x7F, 0x7F]) && has(&all, &[0xE2, 0, 0]) && has(&all, &[0xE5, 0, 0]),
        "the faders where the levels are"
    );
    assert!(has(&all, &[0x90, 0x5E, 0]) && has(&all, &[0x90, 0x5D, 0x7F]), "stopped: Stop lit");
    let mut names = vec![0xF0, 0x00, 0x00, 0x66, 0x14, 0x12, 0x00];
    names.extend(format!("Keys   Bass L Pad    {}", " ".repeat(35)).bytes());
    names.push(0xF7);
    assert!(has(&all, &names), "the names on the scribble strips' upper row, six characters each");
    assert!(mcu.feedback(&st, true).is_empty(), "nothing again when nothing changed");
    st.parts[1].mute = false;
    st.playing = true;
    all = mcu.feedback(&st, true);
    assert!(all.len() == 3 && has(&all, &[0x90, 0x11, 0]) && has(&all, &[0x90, 0x5E, 0x7F]) && has(&all, &[0x90, 0x5D, 0]), "only what changed: Bass unmuted, playing");
    mcu.handle(&st, |_, _| Vec::new(), &[0x90, 0x1A, 0x7F], |_| 0.0);
    all = mcu.feedback(&st, true);
    assert!(all.len() == 1 && has(&all, &[0x90, 0x1A, 0x7F]), "a part selected: its Select LED");
    // A hand on a fader: its moves set the level, and nothing is sent back to fight it until released.
    for m in [[0x90, 0x68, 0x7F], [0xE0, 0x00, 0x60]] {
        mcu.handle(&st, |_, _| Vec::new(), &m, |_| 0.0);
    }
    st.parts[0].level = 0.25;
    assert!(mcu.feedback(&st, true).is_empty(), "a touched fader is left alone");
    mcu.handle(&st, |_, _| Vec::new(), &[0x90, 0x68, 0x00], |_| 0.0);
    all = mcu.feedback(&st, true);
    let quarter = (0.25f64 * 16383.0).round() as u32;
    assert!(all.len() == 1 && has(&all, &[0xE0, (quarter & 0x7F) as u8, (quarter >> 7) as u8]), "released, it goes to the level");
    st.parts[2].name = "Strings".into();
    assert!(mcu.feedback(&st, false).is_empty(), "no names for a surface without a display");
    mcu.reset();
    assert_eq!(mcu.feedback(&st, false).len(), 8 * 3 + 8 + 2, "after a reset, everything again");
}

#[test]
fn knobs() {
    let encoders = ControlGroup {
        kind: "encoders".into(),
        count: 4,
        rows: vec![GroupRow { name: "Assign 1".into(), bank: BankKind::Assign }, GroupRow { name: "Assign 2".into(), bank: BankKind::Assign }],
        midi: GroupMidi { device: "modx-m-usb".into(), numbers: vec![17, 18, 19, 20, 21, 22, 23, 24], feedback: true, ..Default::default() },
        ..ControlGroup::default()
    };
    let faders = ControlGroup { kind: "faders".into(), count: 1, midi: GroupMidi { device: "modx-m-usb".into(), numbers: vec![70], ..Default::default() }, ..ControlGroup::default() };
    let mut relative = encoders.clone();
    relative.midi.device = "smk37-elite".into();
    relative.midi.encodings = vec![Encoding::Steps];
    relative.midi.numbers = vec![38, 37, 36, 35, 34, 33, 32, 31];
    let groups = [encoders, faders, relative];
    let control = |group, index, target| ResolvedControl { group, index, target };
    let resolved = [
        control(0, 0, Assignment::parameter(11, 7)),
        control(0, 1, Assignment::parameter(11, 99)),
        control(0, 2, Assignment::default()),
        control(1, 0, Assignment::parameter(11, 7)),
        control(2, 0, Assignment::parameter(11, 7)),
    ];
    let gain = std::cell::Cell::new(0.5);
    let value = |a: &Assignment| if a.param == 7 { gain.get() } else { 1.0 };
    let mut back = KnobFeedback::default();
    let message = |bytes: [u8; 3]| KnobMessage { device: "modx-m-usb".into(), port: 1, bytes };
    let out = back.update(&groups, &resolved, &[1], value);
    assert!(
        out == [message([0xB0, 21, 64]), message([0xB0, 22, 127])],
        "the knobs taking values get their targets' as their CCs on the row they are on; a blank knob, a group without feedback and a relative knob none: {out:?}"
    );
    assert!(back.update(&groups, &resolved, &[1], value).is_empty(), "nothing again until a value changes");
    gain.set(0.25);
    assert!(back.update(&groups, &resolved, &[1], value) == [message([0xB0, 21, 32])], "a value changed: that knob's alone");
    let out = back.update(&groups, &resolved, &[0], value);
    assert!(out.len() == 2 && out[0].bytes[1] == 17 && out[1].bytes[1] == 18, "the other row: its own numbers");
}
