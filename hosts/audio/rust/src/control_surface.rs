// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pure Mackie Control mapping from `core/control/{control_surface.h,control_surface.cpp}`.

use crate::profile::ControlGroup;
use std::collections::BTreeMap;

pub type NodeId = u32;
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub id: u32,
    pub name: String,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AssignmentKind {
    #[default]
    None,
    Parameter,
    Control,
    PartLevel,
    PartMute,
    Scene,
    Panic,
    /// The part by `id`, the bus by `param`.
    SendLevel,
    Bypass,
    Transport,
    PartPan,
    RoleOffset,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Assignment {
    pub kind: AssignmentKind,
    pub node: NodeId,
    pub param: u32,
    pub id: u32,
}
impl Assignment {
    pub fn of(kind: AssignmentKind, id: u32) -> Self {
        Self { kind, id, ..Self::default() }
    }
    pub fn parameter(node: NodeId, param: u32) -> Self {
        Self { kind: AssignmentKind::Parameter, node, param, id: 0 }
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bank {
    pub slots: Vec<Assignment>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Macro {
    pub id: u32,
    pub value: f64,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GraphState {
    pub parts: Vec<Part>,
    pub macros: Vec<Macro>,
    pub scene: u32,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurfaceView {
    pub groups: Vec<ControlGroup>,
    pub part: u32,
    pub positions: Vec<u32>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedControl {
    pub group: usize,
    pub index: u32,
    pub target: Assignment,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveFader {
    pub part: u32,
    pub level: f64,
    pub mute: bool,
    pub pan: f64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct LiveValues {
    pub controls: Vec<(u32, f64)>,
    pub parts: Vec<LiveFader>,
    pub master_level: f64,
    pub master_pan: f64,
}
impl Default for LiveValues {
    fn default() -> Self {
        Self { controls: Vec::new(), parts: Vec::new(), master_level: 1.0, master_pan: 0.0 }
    }
}

pub mod mackie {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum Kind {
        Play,
        Stop,
        Record,
        Rewind,
        FastForward,
        Up,
        Down,
        Left,
        Right,
        Select,
        Mute,
        Solo,
        Arm,
        Touch,
        Fader,
        VPot,
        Jog,
        #[default]
        Button,
    }
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Event {
        pub kind: Kind,
        pub strip: u8,
        pub pressed: bool,
        pub value: f64,
        pub steps: i32,
        pub note: u8,
    }
    pub const ARM: u8 = 0x00;
    pub const SOLO: u8 = 0x08;
    pub const MUTE: u8 = 0x10;
    pub const SELECT: u8 = 0x18;
    pub const TOUCH: u8 = 0x68;
    pub const REWIND: u8 = 0x5b;
    pub const FAST_FORWARD: u8 = 0x5c;
    pub const STOP: u8 = 0x5d;
    pub const PLAY: u8 = 0x5e;
    pub const RECORD: u8 = 0x5f;
    pub const UP: u8 = 0x60;
    pub const DOWN: u8 = 0x61;
    pub const LEFT: u8 = 0x62;
    pub const RIGHT: u8 = 0x63;

    /// `mackie::parse`: short, unrelated and out-of-range messages are ignored.
    pub fn parse(bytes: &[u8]) -> Option<Event> {
        if bytes.len() < 3 {
            return None;
        }
        let kind = bytes[0] & 0xf0;
        let channel = bytes[0] & 0x0f;
        let d1 = bytes[1] & 0x7f;
        let d2 = bytes[2] & 0x7f;
        let mut event = Event::default();
        if kind == 0xe0 {
            if channel > 8 {
                return None;
            }
            event.kind = Kind::Fader;
            event.strip = channel;
            event.value = (f64::from(d1) + f64::from(d2) * 128.0) / 16383.0;
            return Some(event);
        }
        if kind == 0xb0 {
            event.steps = if d2 & 0x40 != 0 { -i32::from(d2 & 0x3f) } else { i32::from(d2 & 0x3f) };
            if (16..24).contains(&d1) {
                event.kind = Kind::VPot;
                event.strip = d1 - 16;
            } else if d1 == 60 {
                event.kind = Kind::Jog;
            } else {
                return None;
            }
            return Some(event);
        }
        if kind != 0x90 && kind != 0x80 {
            return None;
        }
        event.note = d1;
        event.pressed = kind == 0x90 && d2 > 0;
        if d1 < SOLO {
            event.kind = Kind::Arm;
            event.strip = d1;
        } else if d1 < MUTE {
            event.kind = Kind::Solo;
            event.strip = d1 - SOLO;
        } else if d1 < SELECT {
            event.kind = Kind::Mute;
            event.strip = d1 - MUTE;
        } else if d1 < SELECT + 8 {
            event.kind = Kind::Select;
            event.strip = d1 - SELECT;
        } else if (TOUCH..=TOUCH + 8).contains(&d1) {
            event.kind = Kind::Touch;
            event.strip = d1 - TOUCH;
        } else {
            event.kind = match d1 {
                PLAY => Kind::Play,
                STOP => Kind::Stop,
                RECORD => Kind::Record,
                REWIND => Kind::Rewind,
                FAST_FORWARD => Kind::FastForward,
                UP => Kind::Up,
                DOWN => Kind::Down,
                LEFT => Kind::Left,
                RIGHT => Kind::Right,
                _ => Kind::Button,
            };
        }
        Some(event)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ActionKind {
    #[default]
    Set,
    Play,
    Stop,
    Solo,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Action {
    pub kind: ActionKind,
    pub target: Assignment,
    pub value: f64,
    pub part: u32,
    pub on: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MackieState {
    pub parts: Vec<Part>,
    pub playing: bool,
}

#[derive(Default)]
pub struct MackieControl {
    selected: u32,
    page: u32,
    touched: [bool; 9],
    sent: BTreeMap<u32, Vec<u8>>,
}
impl MackieControl {
    pub const STRIPS: u32 = 8;
    pub fn selected(&self) -> u32 {
        self.selected
    }
    pub fn page(&self) -> u32 {
        self.page
    }
    pub fn reset(&mut self) {
        self.sent.clear();
    }

    /// Maps one message, returning the actions `ControllerSurfaces` applies to its session.
    pub fn handle<B, V>(&mut self, state: &MackieState, mut banks: B, bytes: &[u8], mut value: V) -> Vec<Action>
    where
        B: FnMut(u32, u32) -> Vec<Bank>,
        V: FnMut(&Assignment) -> f64,
    {
        let Some(event) = mackie::parse(bytes) else {
            return Vec::new();
        };
        let part = (event.strip < Self::STRIPS as u8).then(|| state.parts.get(usize::from(event.strip))).flatten();
        let mut actions = Vec::new();
        let mut move_by = |by: i32| {
            if state.parts.is_empty() || by == 0 {
                return;
            }
            let from =
                state.parts.iter().position(|part| part.id == self.selected).map_or(if by > 0 { -1 } else { state.parts.len() as i32 }, |index| index as i32);
            let to = (from + by).clamp(0, state.parts.len() as i32 - 1);
            if to != from {
                if let Some(part) = state.parts.get(to as usize) {
                    self.selected = part.id;
                    self.page = 0;
                }
            }
        };
        match event.kind {
            mackie::Kind::Play if event.pressed => actions.push(Action { kind: ActionKind::Play, ..Action::default() }),
            mackie::Kind::Stop if event.pressed => actions.push(Action { kind: ActionKind::Stop, ..Action::default() }),
            mackie::Kind::Select if event.pressed => {
                if let Some(part) = part {
                    self.selected = part.id;
                    self.page = 0;
                }
            }
            mackie::Kind::Mute if event.pressed => {
                if let Some(part) = part {
                    actions.push(Action {
                        kind: ActionKind::Set,
                        target: Assignment::of(AssignmentKind::PartMute, part.id),
                        value: if part.mute { 0.0 } else { 1.0 },
                        ..Action::default()
                    });
                }
            }
            mackie::Kind::Solo if event.pressed => {
                if let Some(part) = part {
                    actions.push(Action { kind: ActionKind::Solo, part: part.id, on: !part.solo, ..Action::default() });
                }
            }
            mackie::Kind::Touch => {
                if let Some(touched) = self.touched.get_mut(usize::from(event.strip)) {
                    *touched = event.pressed;
                    if !event.pressed {
                        self.sent.remove(&(0x100 + u32::from(event.strip)));
                    }
                }
            }
            mackie::Kind::Fader => {
                if let Some(part) = part {
                    self.sent.insert(0x100 + u32::from(event.strip), vec![0xe0 | event.strip, bytes[1], bytes[2]]);
                    actions.push(Action {
                        kind: ActionKind::Set,
                        target: Assignment::of(AssignmentKind::PartLevel, part.id),
                        value: event.value,
                        ..Action::default()
                    });
                }
            }
            mackie::Kind::VPot => {
                let list = banks(self.selected, Self::STRIPS);
                if let Some(bank) = list.get(self.page as usize).or_else(|| list.last()) {
                    if let Some(target) = bank.slots.get(usize::from(event.strip)).copied() {
                        if target.kind != AssignmentKind::None {
                            let next = (value(&target).clamp(0.0, 1.0) + f64::from(event.steps) / 127.0).clamp(0.0, 1.0);
                            actions.push(Action { kind: ActionKind::Set, target, value: next, ..Action::default() });
                        }
                    }
                }
            }
            mackie::Kind::Up if event.pressed => move_by(-1),
            mackie::Kind::Down if event.pressed => move_by(1),
            mackie::Kind::Jog => move_by(event.steps),
            mackie::Kind::Left if event.pressed => self.page = self.page.saturating_sub(1),
            mackie::Kind::Right if event.pressed => {
                let count = banks(self.selected, Self::STRIPS).len();
                if self.page + 1 < count as u32 {
                    self.page += 1;
                }
            }
            _ => {}
        }
        actions
    }
}

impl MackieControl {
    fn set_sent(&mut self, key: u32, message: Vec<u8>, out: &mut Vec<Vec<u8>>) {
        if self.sent.get(&key) != Some(&message) {
            self.sent.insert(key, message.clone());
            out.push(message);
        }
    }
    fn led(&mut self, note: u8, on: bool, out: &mut Vec<Vec<u8>>) {
        self.set_sent(u32::from(note), vec![0x90, note, if on { 0x7f } else { 0 }], out);
    }

    /// Only messages which changed since the last call (or since `reset`) are returned.
    pub fn feedback(&mut self, state: &MackieState, display: bool) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for index in 0..Self::STRIPS {
            let part = state.parts.get(index as usize);
            self.led(mackie::MUTE + index as u8, part.is_some_and(|part| part.mute), &mut out);
            self.led(mackie::SOLO + index as u8, part.is_some_and(|part| part.solo), &mut out);
            self.led(mackie::SELECT + index as u8, part.is_some_and(|part| part.id == self.selected), &mut out);
            if self.touched[index as usize] {
                continue;
            }
            let level = part.map_or(0.0, |part| part.level).clamp(0.0, 1.0);
            let value = (level * 16383.0).round() as u32;
            self.set_sent(0x100 + index, vec![0xe0 | index as u8, (value & 0x7f) as u8, (value >> 7) as u8], &mut out);
        }
        self.led(mackie::PLAY, state.playing, &mut out);
        self.led(mackie::STOP, !state.playing, &mut out);
        if display {
            let mut names = vec![0xf0, 0x00, 0x00, 0x66, 0x14, 0x12, 0x00];
            for index in 0..Self::STRIPS {
                let name = state.parts.get(index as usize).map_or(&[][..], |part| part.name.as_bytes());
                for column in 0..7 {
                    let byte = if column < 6 { name.get(column).copied().unwrap_or(b' ') } else { b' ' };
                    names.push(if (0x20..0x7f).contains(&byte) { byte } else { b'?' });
                }
            }
            names.push(0xf7);
            self.set_sent(0x200, names, &mut out);
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnobMessage {
    pub device: String,
    pub port: u32,
    pub bytes: [u8; 3],
}
#[derive(Default)]
pub struct KnobFeedback {
    sent: BTreeMap<(String, u32, u8, u8), u8>,
}
impl KnobFeedback {
    pub fn reset(&mut self) {
        self.sent.clear();
    }

    /// Values for absolute CC knobs which opted into feedback, only when their value changed.
    pub fn update<V>(&mut self, groups: &[ControlGroup], resolved: &[ResolvedControl], positions: &[u32], mut value: V) -> Vec<KnobMessage>
    where
        V: FnMut(&Assignment) -> f64,
    {
        let mut out = Vec::new();
        for control in resolved {
            let Some(group) = groups.get(control.group) else {
                continue;
            };
            if control.target.kind == AssignmentKind::None || group.count == 0 {
                continue;
            }
            let midi = &group.midi;
            let absolute =
                control.index as usize >= midi.encodings.len() || midi.encodings.get(control.index as usize) == Some(&crate::profile::Encoding::Absolute);
            if !midi.feedback || midi.device.is_empty() || midi.message != crate::profile::MidiMessage::CC || !absolute {
                continue;
            }
            let row = if midi.numbers.len() > group.count as usize && control.group < positions.len() { positions[control.group] } else { 0 };
            let Some(index) = (row as usize).checked_mul(group.count as usize).and_then(|base| base.checked_add(control.index as usize)) else {
                continue;
            };
            let Some(number) = midi.numbers.get(index).copied() else {
                continue;
            };
            let channel =
                if (control.index as usize) < midi.channels.len() { midi.channels[control.index as usize] } else { midi.channel }.wrapping_sub(1) as u8;
            let normalized = value(&control.target).clamp(0.0, 1.0);
            let normalized = if normalized.is_nan() { 0.0 } else { normalized };
            let normalized = (normalized * 127.0).round() as u8;
            let key = (midi.device.clone(), midi.port, channel, number);
            if self.sent.get(&key) == Some(&normalized) {
                continue;
            }
            self.sent.insert(key, normalized);
            out.push(KnobMessage { device: midi.device.clone(), port: midi.port, bytes: [0xb0 | (channel & 0x0f), number, normalized] });
        }
        out
    }
}
