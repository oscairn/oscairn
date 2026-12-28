// SPDX-License-Identifier: AGPL-3.0-or-later
//! `hosts/audio/ControllerSurfaces.{h,cpp}`: queued Mackie input, session actions and feedback.

use crate::control_surface::{ActionKind, Assignment, AssignmentKind, GraphState, KnobFeedback, LiveValues, MackieControl, MackieState, SurfaceView};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub use crate::control_surface::{Bank, KnobMessage, LiveFader, Macro, ResolvedControl};

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub device: String,
    pub port: u32,
}
impl Key {
    pub fn new(device: impl Into<String>, port: u32) -> Self {
        Self { device: device.into(), port }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParamInfo {
    pub minimum: f64,
    pub maximum: f64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionError;
/// The session operations used by `ControllerSurfaces`. Implementations provide the same graph,
/// parameter and control-resolution reads as `Session`; no MIDI device is opened here.
pub trait Session {
    fn live_values(&self) -> LiveValues;
    fn graph_state(&self) -> GraphState;
    fn controller_surface(&self) -> SurfaceView;
    fn transport_playing(&self) -> bool;
    fn set_playing(&mut self, playing: bool);
    fn set_part_solo(&mut self, part: u32, on: bool) -> Result<(), SessionError>;
    fn commit(&mut self);
    fn has_parameter(&self, node: u32, param: u32) -> bool;
    fn parameter_info(&self, node: u32, param: u32) -> ParamInfo;
    fn parameter(&self, node: u32, param: u32) -> f64;
    fn set_parameter(&mut self, node: u32, param: u32, value: f64) -> Result<(), SessionError>;
    fn set_macro(&mut self, id: u32, value: f64) -> Result<(), SessionError>;
    fn set_part_level(&mut self, part: u32, level: f64, mute: bool) -> Result<(), SessionError>;
    fn set_part_pan(&mut self, part: u32, pan: f64) -> Result<(), SessionError>;
    fn select_scene(&mut self, scene: u32) -> Result<(), SessionError>;
    fn send_level(&self, part: u32, bus: u32) -> f64;
    fn bypassed(&self, node: u32) -> bool;
    fn all_notes_off(&mut self);
    fn knob_banks(&self, part: u32, width: u32) -> Vec<Bank>;
    fn resolved_controls(&self, view: &SurfaceView) -> Vec<ResolvedControl>;
}

#[derive(Clone)]
struct Incoming {
    port: Key,
    bytes: [u8; 3],
}
#[derive(Default)]
struct Queued {
    sources: BTreeMap<u8, Key>,
    queue: Vec<Incoming>,
}

/// The queue the MIDI input threads fill, theirs beside the control thread's `ControllerSurfaces`.
#[derive(Clone, Default)]
pub struct SurfaceInput(Arc<Mutex<Queued>>);

impl SurfaceInput {
    fn queue(&self) -> MutexGuard<'_, Queued> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Queues one input message. Empty, overlong, unknown-source and overflow messages are ignored.
    pub fn midi(&self, source: u8, bytes: &[u8]) {
        if bytes.is_empty() || bytes.len() > 3 {
            return;
        }
        let mut queued = self.queue();
        let Some(port) = queued.sources.get(&source).cloned() else {
            return;
        };
        if queued.queue.len() >= 1024 {
            return;
        }
        let mut incoming = Incoming { port, bytes: [0; 3] };
        for (to, byte) in incoming.bytes.iter_mut().zip(bytes) {
            *to = *byte;
        }
        queued.queue.push(incoming);
    }
}

/// A bound set of controller surfaces. Input messages are queued under a lock and consumed by
/// `service`, as in the C++ class; all indexing is checked so malformed messages are ignored.
#[derive(Default)]
pub struct ControllerSurfaces {
    source_time: Option<Instant>,
    outputs: bool,
    input: SurfaceInput,
    graph: GraphState,
    values: LiveValues,
    view: SurfaceView,
    recent: BTreeMap<Assignment, (f64, Instant)>,
    surfaces: BTreeMap<Key, (MackieControl, bool)>,
    knobs: KnobFeedback,
}

impl ControllerSurfaces {
    /// The queue, for the MIDI input threads.
    pub fn input(&self) -> SurfaceInput {
        self.input.clone()
    }

    /// Rebinds sources and displays. Surface and knob feedback history starts again.
    pub fn bind(&mut self, sources: BTreeMap<u8, Key>, displays: BTreeMap<Key, bool>, feedback: bool) {
        {
            let mut queued = self.input.queue();
            queued.sources = sources;
            queued.queue.clear();
        }
        self.surfaces.clear();
        for (port, display) in displays {
            self.surfaces.insert(port, (MackieControl::default(), display));
        }
        self.knobs.reset();
        self.outputs = feedback;
    }
}

#[derive(Clone, Copy)]
struct Pending {
    target: Assignment,
    value: f64,
}

impl ControllerSurfaces {
    /// Consumes queued input, applies the resulting actions, and sends changed feedback.
    pub fn service<S, F>(&mut self, session: &mut S, mut send: F)
    where
        S: Session + ?Sized,
        F: FnMut(&Key, &[u8]),
    {
        let taken = {
            let mut queued = self.input.queue();
            std::mem::take(&mut queued.queue)
        };
        let had_input = !taken.is_empty();
        if !had_input && !self.outputs {
            return;
        }
        let values = session.live_values();
        let moved = values != self.values;
        self.values = values;
        let fresh =
            moved || self.source_time.is_none_or(|time| time.elapsed() > if had_input { Duration::from_millis(200) } else { Duration::from_millis(100) });
        if fresh {
            self.graph = session.graph_state();
            self.view = session.controller_surface();
            self.source_time = Some(Instant::now());
        }
        let mut pending = Vec::new();
        for incoming in taken {
            let Some((mut surface, display)) = self.surfaces.remove(&incoming.port) else {
                continue;
            };
            let state = MackieState { parts: self.graph.parts.clone(), playing: session.transport_playing() };
            let graph = &self.graph;
            let recent = &mut self.recent;
            let reads = &*session;
            let actions =
                surface.handle(&state, |part, width| reads.knob_banks(part, width), &incoming.bytes, |target| read_value(reads, graph, recent, target));
            self.surfaces.insert(incoming.port, (surface, display));
            for action in actions {
                match action.kind {
                    ActionKind::Set => {
                        self.recent.insert(action.target, (action.value, Instant::now()));
                        pending.push(Pending { target: action.target, value: action.value });
                    }
                    ActionKind::Play => session.set_playing(true),
                    ActionKind::Stop => session.set_playing(false),
                    ActionKind::Solo => {
                        if session.set_part_solo(action.part, action.on).is_ok() {
                            session.commit();
                        }
                    }
                }
            }
        }
        for action in latest(pending) {
            self.apply(session, action.target, action.value);
        }
        if fresh || had_input {
            self.feedback(session, &mut send);
        }
    }

    fn apply<S: Session + ?Sized>(&mut self, session: &mut S, target: Assignment, value: f64) {
        self.recent.insert(target, (value, Instant::now()));
        let mut commit = false;
        let result = match target.kind {
            AssignmentKind::Parameter => {
                if session.has_parameter(target.node, target.param) {
                    let info = session.parameter_info(target.node, target.param);
                    session.set_parameter(target.node, target.param, info.minimum + value * (info.maximum - info.minimum))
                } else {
                    Ok(())
                }
            }
            AssignmentKind::Control => session.set_macro(target.id, value),
            AssignmentKind::PartLevel => {
                let mute = read_value(session, &self.graph, &mut self.recent, &Assignment::of(AssignmentKind::PartMute, target.id)) >= 0.5;
                commit = true;
                session.set_part_level(target.id, value, mute)
            }
            AssignmentKind::PartMute => {
                let level = read_value(session, &self.graph, &mut self.recent, &Assignment::of(AssignmentKind::PartLevel, target.id));
                commit = true;
                session.set_part_level(target.id, level, value >= 0.5)
            }
            AssignmentKind::Scene => session.select_scene(target.id),
            AssignmentKind::Panic => {
                session.all_notes_off();
                Ok(())
            }
            AssignmentKind::PartPan => {
                let pan = value * 2.0 - 1.0;
                commit = true;
                session.set_part_pan(target.id, pan)
            }
            // A surface's own faders and buttons play none of these; what a knob is assigned the engine plays.
            AssignmentKind::None | AssignmentKind::SendLevel | AssignmentKind::Bypass | AssignmentKind::Transport | AssignmentKind::RoleOffset => Ok(()),
        };
        if result.is_ok() && commit {
            session.commit();
        }
    }

    fn feedback<S, F>(&mut self, session: &S, send: &mut F)
    where
        S: Session + ?Sized,
        F: FnMut(&Key, &[u8]),
    {
        if !self.outputs || self.source_time.is_none() {
            return;
        }
        let state = MackieState { parts: self.graph.parts.clone(), playing: session.transport_playing() };
        for (port, (surface, display)) in self.surfaces.iter_mut() {
            for message in surface.feedback(&state, *display) {
                send(port, &message);
            }
        }
        let resolved = session.resolved_controls(&self.view);
        let graph = &self.graph;
        let recent = &mut self.recent;
        let view = &self.view;
        for message in self.knobs.update(&view.groups, &resolved, &view.positions, |target| read_value(session, graph, recent, target)) {
            let port = Key::new(message.device, message.port);
            send(&port, &message.bytes);
        }
    }
}

fn read_value<S: Session + ?Sized>(session: &S, graph: &GraphState, recent: &mut BTreeMap<Assignment, (f64, Instant)>, target: &Assignment) -> f64 {
    if let Some((value, when)) = recent.get(target) {
        if when.elapsed() < Duration::from_millis(500) {
            return *value;
        }
    }
    match target.kind {
        AssignmentKind::Parameter => {
            if !session.has_parameter(target.node, target.param) {
                return 0.0;
            }
            let info = session.parameter_info(target.node, target.param);
            if info.maximum > info.minimum {
                (session.parameter(target.node, target.param) - info.minimum) / (info.maximum - info.minimum)
            } else {
                0.0
            }
        }
        AssignmentKind::Control => graph.macros.iter().find(|mac| mac.id == target.id).map_or(0.0, |mac| mac.value),
        AssignmentKind::PartLevel => graph.parts.iter().find(|part| part.id == target.id).map_or(0.0, |part| part.level),
        AssignmentKind::PartMute => graph.parts.iter().find(|part| part.id == target.id).map_or(0.0, |part| if part.mute { 1.0 } else { 0.0 }),
        AssignmentKind::Scene => {
            if graph.scene == target.id {
                1.0
            } else {
                0.0
            }
        }
        AssignmentKind::SendLevel => session.send_level(target.id, target.param),
        AssignmentKind::Bypass => f64::from(u8::from(session.bypassed(target.node))),
        AssignmentKind::PartPan => graph.parts.iter().find(|part| part.id == target.id).map_or(0.5, |part| (part.pan + 1.0) / 2.0),
        AssignmentKind::RoleOffset => 0.5,
        AssignmentKind::None | AssignmentKind::Panic | AssignmentKind::Transport => 0.0, // the last two a button's only
    }
}

fn latest(actions: Vec<Pending>) -> Vec<Pending> {
    let mut kept = Vec::new();
    let mut seen = Vec::new();
    for action in actions.into_iter().rev() {
        let continuous = matches!(action.target.kind, AssignmentKind::Parameter | AssignmentKind::Control | AssignmentKind::PartLevel);
        if continuous && seen.contains(&action.target) {
            continue;
        }
        if continuous {
            seen.push(action.target);
        }
        kept.push(action);
    }
    kept.reverse();
    kept
}
