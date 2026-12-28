// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unit tests for `ControllerSurfaces.cpp`, with an in-memory session and no MIDI device.

use oscairn_audio_host::control_surface::{Assignment, AssignmentKind, GraphState, LiveValues, Part, SurfaceView};
use oscairn_audio_host::controller_ports::ControlGroup;
use oscairn_audio_host::controller_surfaces::{Bank, ControllerSurfaces, Key, ParamInfo, ResolvedControl, Session, SessionError};
use oscairn_audio_host::profile::MidiMessage;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Default)]
struct State {
    graph: GraphState,
    view: SurfaceView,
    live: LiveValues,
    playing: bool,
    parameters: BTreeMap<(u32, u32), (ParamInfo, f64)>,
    sends: BTreeMap<(u32, u32), f64>,
    bypassed: Vec<u32>,
    commits: usize,
    all_off: bool,
    banks: Vec<Bank>,
    resolved: Vec<ResolvedControl>,
}
#[derive(Clone, Default)]
struct TestSession(Rc<RefCell<State>>);
impl TestSession {
    fn with_part() -> Self {
        let session = Self::default();
        session.0.borrow_mut().graph.parts.push(Part { id: 1, name: "A".into(), level: 1.0, ..Part::default() });
        session
    }
}
impl Session for TestSession {
    fn live_values(&self) -> LiveValues {
        self.0.borrow().live.clone()
    }
    fn graph_state(&self) -> GraphState {
        self.0.borrow().graph.clone()
    }
    fn controller_surface(&self) -> SurfaceView {
        self.0.borrow().view.clone()
    }
    fn transport_playing(&self) -> bool {
        self.0.borrow().playing
    }
    fn set_playing(&mut self, playing: bool) {
        self.0.borrow_mut().playing = playing;
    }
    fn set_part_solo(&mut self, id: u32, on: bool) -> Result<(), SessionError> {
        let mut state = self.0.borrow_mut();
        let part = state.graph.parts.iter_mut().find(|part| part.id == id).ok_or(SessionError)?;
        part.solo = on;
        Ok(())
    }
    fn commit(&mut self) {
        self.0.borrow_mut().commits += 1;
    }
    fn has_parameter(&self, node: u32, param: u32) -> bool {
        self.0.borrow().parameters.contains_key(&(node, param))
    }
    fn parameter_info(&self, node: u32, param: u32) -> ParamInfo {
        self.0.borrow().parameters.get(&(node, param)).map_or(ParamInfo::default(), |value| value.0)
    }
    fn parameter(&self, node: u32, param: u32) -> f64 {
        self.0.borrow().parameters.get(&(node, param)).map_or(0.0, |value| value.1)
    }
    fn set_parameter(&mut self, node: u32, param: u32, value: f64) -> Result<(), SessionError> {
        let mut state = self.0.borrow_mut();
        let parameter = state.parameters.get_mut(&(node, param)).ok_or(SessionError)?;
        parameter.1 = value;
        Ok(())
    }
    fn set_macro(&mut self, id: u32, value: f64) -> Result<(), SessionError> {
        let mut state = self.0.borrow_mut();
        let mac = state.graph.macros.iter_mut().find(|mac| mac.id == id).ok_or(SessionError)?;
        mac.value = value;
        Ok(())
    }
    fn set_part_level(&mut self, id: u32, level: f64, mute: bool) -> Result<(), SessionError> {
        let mut state = self.0.borrow_mut();
        let part = state.graph.parts.iter_mut().find(|part| part.id == id).ok_or(SessionError)?;
        part.level = level;
        part.mute = mute;
        Ok(())
    }
    fn set_part_pan(&mut self, id: u32, pan: f64) -> Result<(), SessionError> {
        let mut state = self.0.borrow_mut();
        let part = state.graph.parts.iter_mut().find(|part| part.id == id).ok_or(SessionError)?;
        part.pan = pan;
        Ok(())
    }
    fn select_scene(&mut self, scene: u32) -> Result<(), SessionError> {
        self.0.borrow_mut().graph.scene = scene;
        Ok(())
    }
    fn send_level(&self, part: u32, bus: u32) -> f64 {
        self.0.borrow().sends.get(&(part, bus)).copied().unwrap_or(0.0)
    }
    fn bypassed(&self, node: u32) -> bool {
        self.0.borrow().bypassed.contains(&node)
    }
    fn all_notes_off(&mut self) {
        self.0.borrow_mut().all_off = true;
    }
    fn knob_banks(&self, _part: u32, _width: u32) -> Vec<Bank> {
        self.0.borrow().banks.clone()
    }
    fn resolved_controls(&self, _view: &SurfaceView) -> Vec<ResolvedControl> {
        self.0.borrow().resolved.clone()
    }
}

fn send<S: Session>(surfaces: &mut ControllerSurfaces, session: &mut S, source: u8, bytes: &[u8], sent: &mut Vec<(Key, Vec<u8>)>) {
    surfaces.input().midi(source, bytes);
    surfaces.service(session, |key, bytes| sent.push((key.clone(), bytes.to_vec())));
}

#[test]
fn cpp_controller_surfaces_reference_flow() {
    let mut session = TestSession::with_part();
    let state = session.0.clone();
    let mut surfaces = ControllerSurfaces::default();
    let port = Key::new("mcu", 1);
    surfaces.bind(BTreeMap::from([(5, port.clone())]), BTreeMap::from([(port.clone(), true)]), true);
    let mut sent = Vec::new();
    send(&mut surfaces, &mut session, 6, &[0x90, 0x10, 127], &mut sent);
    assert!(!state.borrow().graph.parts[0].mute);
    send(&mut surfaces, &mut session, 5, &[0xe0, 0x00, 0x40], &mut sent);
    assert!((state.borrow().graph.parts[0].level - 8192.0 / 16383.0).abs() < 0.01);
    send(&mut surfaces, &mut session, 5, &[0x90, 0x10, 127], &mut sent);
    assert!(state.borrow().graph.parts[0].mute);
    send(&mut surfaces, &mut session, 5, &[0x90, 0x08, 127], &mut sent);
    assert!(state.borrow().graph.parts[0].solo);
    assert!(!sent.is_empty());
    assert!(sent.iter().all(|(key, _)| key == &port));
    surfaces.bind(BTreeMap::new(), BTreeMap::new(), false);
    sent.clear();
    send(&mut surfaces, &mut session, 5, &[0x90, 0x10, 127], &mut sent);
    assert!(state.borrow().graph.parts[0].mute);
    assert!(sent.is_empty());
}

#[test]
fn hostile_messages_and_queue_limit_do_not_panic() {
    let mut session = TestSession::with_part();
    let state = session.0.clone();
    let mut surfaces = ControllerSurfaces::default();
    let port = Key::new("mcu", 1);
    surfaces.bind(BTreeMap::from([(5, port.clone())]), BTreeMap::from([(port.clone(), false)]), false);
    surfaces.input().midi(5, &[]);
    surfaces.input().midi(5, &[0x90, 0x10, 127, 0]);
    surfaces.input().midi(6, &[0x90, 0x10, 127]);
    for _ in 0..1024 {
        surfaces.input().midi(5, &[0x90, 0x54, 0]);
    }
    surfaces.input().midi(5, &[0x90, 0x10, 127]);
    let mut sent = Vec::new();
    surfaces.service(&mut session, |key, bytes| sent.push((key.clone(), bytes.to_vec())));
    assert!(sent.is_empty());
    assert!(!state.borrow().graph.parts[0].mute);
}

#[test]
fn transport_and_note_release_paths() {
    let mut session = TestSession::with_part();
    let state = session.0.clone();
    let mut surfaces = ControllerSurfaces::default();
    let port = Key::new("mcu", 1);
    surfaces.bind(BTreeMap::from([(5, port.clone())]), BTreeMap::from([(port.clone(), false)]), false);
    let mut sent = Vec::new();
    send(&mut surfaces, &mut session, 5, &[0x90, 0x5e, 127], &mut sent);
    assert!(state.borrow().playing);
    send(&mut surfaces, &mut session, 5, &[0x90, 0x5e, 0], &mut sent);
    assert!(state.borrow().playing);
    send(&mut surfaces, &mut session, 5, &[0x80, 0x5e, 127], &mut sent);
    assert!(state.borrow().playing);
    send(&mut surfaces, &mut session, 5, &[0x90, 0x5d, 127], &mut sent);
    assert!(!state.borrow().playing);
}

#[test]
fn parameter_and_scene_assignments_use_session_ranges() {
    let mut session = TestSession::with_part();
    let state = session.0.clone();
    state.borrow_mut().parameters.insert((11, 7), (ParamInfo { minimum: 10.0, maximum: 20.0 }, 15.0));
    state.borrow_mut().view.groups.push(ControlGroup::default());
    let mut surfaces = ControllerSurfaces::default();
    let port = Key::new("mcu", 1);
    surfaces.bind(BTreeMap::from([(5, port.clone())]), BTreeMap::from([(port.clone(), false)]), false);
    state.borrow_mut().banks.push(Bank { slots: vec![Assignment::parameter(11, 7), Assignment::default()] });
    let mut sent = Vec::new();
    send(&mut surfaces, &mut session, 5, &[0xb0, 0x10, 3], &mut sent);
    assert!((state.borrow().parameters[&(11, 7)].1 - (10.0 + (0.5 + 3.0 / 127.0) * 10.0)).abs() < 1e-9);
}

/// controller_surfaces_test on the Rust Session itself (src/session_surfaces.rs): a controller's fader on the first part's level that
/// takes its value back, which the stub session above cannot say.
#[cfg(feature = "host")] // the engine core's Port, for the layout
#[test]
fn the_real_session_plays_the_surface_and_gives_the_level_back_to_the_controllers_fader() -> Result<(), String> {
    use oscairn_audio_host::session_surfaces::OnSession;
    use oscairn_control::session::ControlGroup as Group;
    let mut session = oscairn_control::Session::with_layout(48000.0, 128, Vec::new(), vec![oscairn_engine_core::graph::Port { id: 0, channels: 2 }])?;
    session.add_part("A", Default::default(), None)?;
    session.commit()?;
    let mut fader = Group { kind: "faders".into(), count: 1, ..Group::default() };
    (fader.midi.device, fader.midi.numbers, fader.midi.feedback) = ("box".into(), vec![20], true);
    session.set_controllers(vec![fader], Vec::new())?;
    let mut surfaces = ControllerSurfaces::default();
    let port = Key::new("mcu", 1);
    surfaces.bind(BTreeMap::from([(5, port.clone())]), BTreeMap::from([(port.clone(), true)]), true);
    let (sent, knobs) = (RefCell::new(Vec::<Vec<u8>>::new()), RefCell::new(Vec::<Vec<u8>>::new()));
    let play = |surfaces: &mut ControllerSurfaces, session: &mut oscairn_control::Session, source: u8, bytes: &[u8]| {
        surfaces.input().midi(source, bytes);
        surfaces.service(&mut OnSession(session), |to, bytes| {
            assert!((to.device == "mcu" || to.device == "box") && to.port == 1, "feedback goes to a surface's or a controller's port");
            if to.device == "box" { &knobs } else { &sent }.borrow_mut().push(bytes.to_vec());
        });
    };
    play(&mut surfaces, &mut session, 6, &[0x90, 0x10, 127]);
    assert!(!session.parts()[0].mute, "a message from an input that is not a bound port plays nothing");
    play(&mut surfaces, &mut session, 5, &[0xe0, 0x00, 0x40]);
    assert!((session.parts()[0].level - 8192.0 / 16383.0).abs() < 0.01, "the first fader sets the first part's level: {}", session.parts()[0].level);
    assert_eq!(knobs.borrow().iter().filter(|m| m.as_slice() == [0xb0, 20, 64]).count(), 1, "the level goes back to the controller's fader, once: {:?}", knobs.borrow());
    // Half a second on, the controller's fader follows the Session's own level, not what it last sent.
    let part = session.parts()[0].id;
    session.set_part_level(part, 0.25, false)?;
    std::thread::sleep(std::time::Duration::from_millis(600));
    play(&mut surfaces, &mut session, 5, &[]);
    assert_eq!(knobs.borrow().last().map(Vec::as_slice), Some(&[0xb0, 20, 32][..]), "the Session's level goes to the controller's fader: {:?}", knobs.borrow());
    play(&mut surfaces, &mut session, 5, &[0x90, 0x10, 127]);
    assert!(session.parts()[0].mute, "Mute on the first strip mutes it");
    play(&mut surfaces, &mut session, 5, &[0x90, 0x08, 127]);
    assert!(session.parts()[0].solo, "Solo on the first strip solos it");
    assert!(!sent.borrow().is_empty(), "LEDs and faders go back to the surface");
    surfaces.bind(BTreeMap::new(), BTreeMap::new(), false);
    sent.borrow_mut().clear();
    play(&mut surfaces, &mut session, 5, &[0x90, 0x10, 127]);
    assert!(session.parts()[0].mute && sent.borrow().is_empty(), "unbound, the surface plays nothing and sends nothing");
    Ok(())
}

#[test]
fn a_knob_given_a_send_or_a_bypass_shows_where_it_stands() {
    let mut session = TestSession::with_part();
    {
        let mut state = session.0.borrow_mut();
        let mut group = ControlGroup { count: 3, ..ControlGroup::default() };
        group.midi.device = "box".into();
        group.midi.message = MidiMessage::CC;
        group.midi.numbers = vec![20, 21, 22];
        group.midi.feedback = true;
        state.view.groups.push(group);
        state.sends.insert((3, 4), 1.0);
        state.bypassed.push(9);
        let kinds = [(AssignmentKind::SendLevel, 0, 4, 3), (AssignmentKind::Bypass, 9, 0, 0), (AssignmentKind::Bypass, 8, 0, 0)];
        state.resolved = kinds
            .into_iter()
            .zip(0..)
            .map(|((kind, node, param, id), index)| ResolvedControl { group: 0, index, target: Assignment { kind, node, param, id } })
            .collect();
    }
    let mut surfaces = ControllerSurfaces::default();
    let port = Key::new("mcu", 1);
    surfaces.bind(BTreeMap::from([(5, port.clone())]), BTreeMap::from([(port, false)]), true);
    let mut sent = Vec::new();
    send(&mut surfaces, &mut session, 5, &[0xe0, 0x00, 0x40], &mut sent);
    let shown: Vec<_> = sent.into_iter().filter(|(key, _)| *key == Key::new("box", 1)).map(|(_, bytes)| bytes).collect();
    assert_eq!(shown, [[0xb0, 20, 127], [0xb0, 21, 127], [0xb0, 22, 0]]);
}
