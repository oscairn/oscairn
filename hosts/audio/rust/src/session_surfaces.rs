// SPDX-License-Identifier: AGPL-3.0-or-later
//! The control layer's Session as `ControllerSurfaces` plays it, its types in the surfaces' own.

use crate::control_surface::{Assignment, AssignmentKind, GraphState, LiveFader, LiveValues, Macro, Part, SurfaceView};
use crate::controller_surfaces::{self as host, Bank, ParamInfo, ResolvedControl, SessionError};
use crate::profile::{ControlGroup, Encoding, GroupMidi, MidiMessage};
use oscairn_control::session as control;

pub struct OnSession<'a>(pub &'a mut control::Session);

fn assignment(a: control::Assignment) -> Assignment {
    let kind = match a.kind {
        control::AssignmentKind::None => AssignmentKind::None,
        control::AssignmentKind::Parameter => AssignmentKind::Parameter,
        control::AssignmentKind::Control => AssignmentKind::Control,
        control::AssignmentKind::PartLevel => AssignmentKind::PartLevel,
        control::AssignmentKind::PartMute => AssignmentKind::PartMute,
        control::AssignmentKind::Scene => AssignmentKind::Scene,
        control::AssignmentKind::Panic => AssignmentKind::Panic,
        control::AssignmentKind::SendLevel => AssignmentKind::SendLevel,
        control::AssignmentKind::Bypass => AssignmentKind::Bypass,
        control::AssignmentKind::Transport => AssignmentKind::Transport,
        control::AssignmentKind::PartPan => AssignmentKind::PartPan,
        control::AssignmentKind::RoleOffset => AssignmentKind::RoleOffset,
    };
    Assignment { kind, node: a.node, param: a.param, id: a.id }
}

/// What a knob's feedback reads of a group: its size, and how its controls talk MIDI. No other encoding or message takes
/// feedback, so which other one it is does not matter here.
fn group(g: &control::ControlGroup) -> ControlGroup {
    let absolute = |e| control::ENCODINGS.contains(&("absolute", e));
    let cc = control::MIDI_MESSAGES.contains(&("cc", g.midi.message));
    ControlGroup {
        count: g.count,
        midi: GroupMidi {
            device: g.midi.device.clone(),
            port: g.midi.port,
            channel: g.midi.channel,
            channels: g.midi.channels.clone(),
            message: if cc { MidiMessage::CC } else { MidiMessage::Note },
            numbers: g.midi.numbers.clone(),
            encodings: g.midi.encodings.iter().map(|e| if absolute(*e) { Encoding::Absolute } else { Encoding::Steps }).collect(),
            feedback: g.midi.feedback,
            ..GroupMidi::default()
        },
        ..ControlGroup::default()
    }
}

fn done<T>(result: Result<T, String>) -> Result<(), SessionError> {
    result.map(drop).map_err(|_| SessionError) // a part or control another client removed meanwhile
}

impl host::Session for OnSession<'_> {
    fn live_values(&self) -> LiveValues {
        let (controls, parts, master_level, master_pan) = self.0.live_values();
        let parts = parts.into_iter().map(|(part, level, mute, pan)| LiveFader { part, level, mute, pan }).collect();
        LiveValues { controls, parts, master_level, master_pan }
    }
    fn graph_state(&self) -> GraphState {
        GraphState {
            parts: self.0.parts().iter().map(|p| Part { id: p.id, name: p.name.clone(), level: p.level, pan: p.pan, mute: p.mute, solo: p.solo }).collect(),
            macros: self.0.macros().iter().map(|m| Macro { id: m.id, value: m.value }).collect(),
            scene: self.0.selected_scene(),
        }
    }
    fn controller_surface(&self) -> SurfaceView {
        let (groups, part, positions) = self.0.controller_surface();
        SurfaceView { groups: groups.iter().map(group).collect(), part, positions: positions.to_vec() }
    }
    fn transport_playing(&self) -> bool {
        self.0.transport_state().playing
    }
    fn set_playing(&mut self, playing: bool) {
        self.0.set_playing(playing);
    }
    fn set_part_solo(&mut self, part: u32, on: bool) -> Result<(), SessionError> {
        done(self.0.set_part_solo(part, on))
    }
    fn commit(&mut self) {
        if let Err(e) = self.0.commit() {
            eprintln!("oscairn: control surface: {e}");
        }
    }
    fn has_parameter(&self, node: u32, param: u32) -> bool {
        self.0.has_parameter(node, param)
    }
    fn parameter_info(&self, node: u32, param: u32) -> ParamInfo {
        self.0.find_parameter(node, param).map(|p| ParamInfo { minimum: p.minimum, maximum: p.maximum }).unwrap_or_default()
    }
    fn parameter(&self, node: u32, param: u32) -> f64 {
        self.0.parameter(node, param).unwrap_or_default()
    }
    fn set_parameter(&mut self, node: u32, param: u32, value: f64) -> Result<(), SessionError> {
        done(self.0.set_parameter(node, param, value))
    }
    fn set_macro(&mut self, id: u32, value: f64) -> Result<(), SessionError> {
        done(self.0.set_macro(id, value))
    }
    fn set_part_level(&mut self, part: u32, level: f64, mute: bool) -> Result<(), SessionError> {
        done(self.0.set_part_level(part, level, mute))
    }
    fn set_part_pan(&mut self, part: u32, pan: f64) -> Result<(), SessionError> {
        done(self.0.set_part_pan(part, pan))
    }
    fn select_scene(&mut self, scene: u32) -> Result<(), SessionError> {
        done(self.0.select_scene(scene))
    }
    fn send_level(&self, part: u32, bus: u32) -> f64 {
        self.0.parts().iter().find(|p| p.id == part).and_then(|p| p.sends.iter().find(|s| s.bus == bus)).map_or(0.0, |s| s.level)
    }
    fn bypassed(&self, node: u32) -> bool {
        !self.0.enabled(node)
    }
    fn all_notes_off(&mut self) {
        self.0.all_notes_off();
    }
    fn knob_banks(&self, part: u32, width: u32) -> Vec<Bank> {
        self.0.knob_banks(part, width).into_iter().map(|slots| Bank { slots: slots.into_iter().map(assignment).collect() }).collect()
    }
    fn resolved_controls(&self, view: &SurfaceView) -> Vec<ResolvedControl> {
        self.0.resolved_controls(view.part).into_iter().map(|(group, index, target)| ResolvedControl { group, index, target: assignment(target) }).collect()
    }
}
