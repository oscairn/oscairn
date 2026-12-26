// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a physical control may be assigned to beside parameters, controls, levels, mutes, scenes and Panic (RFC 0011's
//! overrides, #64): a part's send, a plugin's bypass and the transport; how each plays, is saved, and comes with an
//! import, and what a damaged file gives.
mod common;
use common::*;
use oscairn_control::session::{
    Assignment, AssignmentKind, ControlGroup, ControlInput, ControlInputKind, InputKind, PartInput, Session, SessionAudio, GROUP_ROLES,
};

fn group(kind: &str, count: u32, switches: bool) -> ControlGroup {
    let role = GROUP_ROLES.iter().find(|r| r.0 == "assign").map(|r| r.1).unwrap_or_default();
    ControlGroup { role, kind: kind.to_owned(), count, switches, ..ControlGroup::default() }
}

/// The transport plays only where audio runs: a block, then the control thread's tick.
struct Rig {
    home: Home,
    session: Session,
    audio: SessionAudio,
    keys: u32,
    hall: u32,
    synth: u32,
    delay: u32,
}

/// Keys, a synth and a delay, sending to the bus Hall; four switches, two knobs. None without the fixtures ctest gives.
fn rig(name: &str) -> Res<Option<Rig>> {
    let home = Home::new(&format!("assignment-targets-{name}"))?;
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(None) };
    place("", 0);
    let mut session = Session::new(48000.0, 64)?;
    let audio = session.take_audio().ok_or("no audio half")?;
    let (synth, delay) = (session.add("Synth", &synth, "")?, session.add("Delay", &delay, "")?);
    let keys = session.add_part("Keys", PartInput::default(), None)?;
    let hall = session.add_part("Hall", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
    session.insert_into_part(keys, 0, synth, Default::default())?;
    session.insert_into_part(keys, 1, delay, Default::default())?;
    session.set_send(keys, hall, Some(0.25))?;
    session.commit()?;
    session.set_controllers(vec![group("buttons", 4, true), group("knobs", 2, false)], Vec::new())?;
    let mut rig = Rig { home, session, audio, keys, hall, synth, delay };
    rig.tick()?;
    Ok(Some(rig))
}

impl Rig {
    fn tick(&mut self) -> Res {
        self.session.service()?;
        self.block();
        self.session.service()
    }
    fn block(&mut self) -> f32 {
        let (mut left, mut right) = (vec![0f32; 64], vec![0f32; 64]);
        self.audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64);
        left.iter().fold(0f32, |peak, x| peak.max(x.abs()))
    }
    /// The peak of a held note over blocks enough for a few of its periods, the control thread at rest.
    fn heard(&mut self) -> f32 {
        (0..100).fold(0f32, |peak, _| peak.max(self.block()))
    }
    fn press(&mut self, control: &str) -> Res {
        for value in [1.0, 0.0] {
            self.session.controller_control(control, ControlInput { kind: ControlInputKind::Switch, value });
        }
        self.tick()
    }
    fn turn(&mut self, control: &str, value: f64) -> Res {
        self.session.controller_control(control, ControlInput { kind: ControlInputKind::Absolute, value });
        self.tick()
    }
    fn send(&self) -> f64 {
        self.session.parts().iter().find(|p| p.id == self.keys).and_then(|p| p.sends.first()).map_or(-1.0, |s| s.level)
    }
    fn send_to_hall(&self) -> Assignment {
        Assignment { kind: AssignmentKind::SendLevel, id: self.keys, param: self.hall, ..Assignment::default() }
    }
    fn bypass(&self) -> Assignment {
        Assignment { kind: AssignmentKind::Bypass, node: self.delay, ..Assignment::default() }
    }
    fn assign_all(&mut self) -> Res {
        let (send, bypass) = (self.send_to_hall(), self.bypass());
        self.session.assign("knob:1", send, 0, false)?;
        self.session.assign("button:1", bypass, 0, false)?;
        self.session.assign("button:2", TRANSPORT, 0, false)?;
        self.session.service()
    }
}
const TRANSPORT: Assignment = Assignment { kind: AssignmentKind::Transport, node: 0, param: 0, id: 0 };

#[test]
fn a_knob_plays_a_send_a_switch_a_bypass_and_the_transport() -> Res {
    let Some(mut r) = rig("play")? else { return Ok(()) };
    r.assign_all()?;
    let labels: Vec<String> = r.session.control_states(0).into_iter().map(|c| c.label).collect();
    assert_eq!(labels, ["Delay bypass", "Play / Stop", "", "", "Keys to Hall", ""]);
    let undo = r.session.history().0;

    // Picked up as any absolute knob: nothing until it reaches the send's level, then it follows.
    r.turn("knob:1", 0.9)?;
    assert_eq!(r.send(), 0.25, "not picked up yet");
    r.turn("knob:1", 0.25)?;
    r.session.note(true, 60, 1.0, 0)?;
    r.session.service()?;
    r.heard(); // past its attack
    let before = r.heard();
    r.session.controller_control("knob:1", ControlInput { kind: ControlInputKind::Absolute, value: 1.0 });
    let after = r.heard(); // before the control thread takes the move
    r.session.service()?;
    assert_eq!(r.send(), 1.0);
    // The part itself beside its send, 1 + 0.25, then 1 + 1.
    assert!(before > 0.0 && (after / before - 1.6).abs() < 0.1, "the send is heard at the knob's level: {before}, then {after}");
    r.session.note(false, 60, 0.0, 0)?;

    r.press("button:1")?;
    assert!(!r.session.enabled(r.delay) && r.session.enabled(r.synth), "a press bypasses the plugin");
    r.press("button:1")?;
    assert!(r.session.enabled(r.delay), "the next plays it again");

    r.press("button:2")?;
    assert!(r.session.transport_state().playing);
    r.press("button:2")?;
    assert!(!r.session.transport_state().playing);
    // Momentary: only while held.
    r.session.latch("button:2", false)?;
    r.session.service()?;
    r.session.controller_control("button:2", ControlInput { kind: ControlInputKind::Switch, value: 1.0 });
    r.tick()?;
    assert!(r.session.transport_state().playing);
    r.session.controller_control("button:2", ControlInput { kind: ControlInputKind::Switch, value: 0.0 });
    r.tick()?;
    assert!(!r.session.transport_state().playing);

    assert_eq!(r.session.history().0, undo, "playing is not editing");
    Ok(())
}

#[test]
fn what_cannot_be_played_is_refused_and_what_is_gone_falls_through() -> Res {
    let Some(mut r) = rig("refused")? else { return Ok(()) };
    let (send, bypass) = (r.send_to_hall(), r.bypass());
    let refused = |s: &mut Session, control: &str, t: Assignment, part: u32| s.assign(control, t, part, false).err().unwrap_or_default();
    let back = Assignment { id: r.hall, param: r.keys, ..send };
    assert_eq!(refused(&mut r.session, "knob:1", TRANSPORT, 0), "the transport is a button's, a footswitch's or a cc's");
    assert_eq!(refused(&mut r.session, "knob:1", back, 0), "no such send");
    assert_eq!(refused(&mut r.session, "knob:1", Assignment { id: 99, ..send }, 0), "unknown part");
    assert_eq!(refused(&mut r.session, "button:1", Assignment { node: 99, ..bypass }, 0), "unknown node");
    let keys = r.keys;
    assert_eq!(refused(&mut r.session, "button:1", bypass, keys), "a Sound's assignment plays its own plugins and controls");

    // The send taken away: the knob plays its default again, and the file leaves the assignment out.
    r.assign_all()?;
    r.session.set_send(r.keys, r.hall, None)?;
    r.session.commit()?;
    r.tick()?;
    let knob = r.session.control_states(0).into_iter().find(|c| c.control == "knob:1").ok_or("no knob")?;
    assert_eq!((knob.status, knob.label.as_str()), ("default", ""));
    r.turn("knob:1", 0.5)?;
    r.session.save_performance(&r.home.path("p.oscairn"))?;
    let mut other = Session::new(48000.0, 64)?;
    other.load_performance(&r.home.path("p.oscairn"), false)?;
    assert_eq!(other.assignments().iter().map(|a| a.control.as_str()).collect::<Vec<_>>(), ["button:1", "button:2"]);
    Ok(())
}

/// The saved Performance with `from` in its document replaced by `to`.
fn damaged(home: &Home, from: &str, to: &str) -> Result<String, String> {
    let file = home.0.join("p.oscairn/performance.json");
    let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    assert!(text.contains(from), "{from} in {text}");
    std::fs::write(&file, text.replace(from, to)).map_err(|e| e.to_string())?;
    let result = Session::new(48000.0, 64)?.load_performance(&home.path("p.oscairn"), false);
    std::fs::write(&file, text).map_err(|e| e.to_string())?;
    Ok(result.err().map(|e| e.to_string()).unwrap_or_default())
}

#[test]
fn they_are_saved_and_a_damaged_one_is_refused() -> Res {
    let Some(mut r) = rig("saved")? else { return Ok(()) };
    r.assign_all()?;
    r.session.save_performance(&r.home.path("p.oscairn"))?;
    let mut other = Session::new(48000.0, 64)?;
    other.load_performance(&r.home.path("p.oscairn"), false)?;
    let node = *other.parts().first().and_then(|p| p.chain.get(1)).ok_or("no delay")?;
    let of = |control: &str| other.assignments().iter().find(|a| a.control == control).map(|a| a.target);
    assert_eq!(of("knob:1"), Some(r.send_to_hall()));
    assert_eq!(of("button:1"), Some(Assignment { node, ..r.bypass() }));
    assert_eq!(of("button:2"), Some(TRANSPORT));

    let send = format!(r#""kind":"sendLevel","id":{},"bus":{}"#, r.keys, r.hall);
    for (from, to, says) in [
        (send.as_str(), r#""kind":"sendLevel","id":4000000000,"bus":1"#, "unknown send"),
        (send.as_str(), r#""kind":"sendLevel","id":1"#, "bus"),
        (send.as_str(), r#""kind":"none","id":1"#, "invalid assignment kind"),
        (send.as_str(), r#""kind":"transport","id":0"#, "transport is a button's, a footswitch's or a cc's"),
        (r#""kind":"transport","id":0"#, r#""kind":"transport","id":7"#, "transport is a button's, a footswitch's or a cc's"),
        (r#""kind":"bypass","node":"#, r#""kind":"bypass","id":0,"node":"#, "unknown or duplicate field"),
        (r#""kind":"bypass","node":"node-2""#, r#""kind":"bypass","node":"output""#, "invalid assignment"),
    ] {
        let error = damaged(&r.home, from, to)?;
        assert!(error.contains(says), "{to}: {error:?}");
    }
    Ok(())
}

#[test]
fn an_import_brings_the_controls_this_performance_leaves_free() -> Res {
    let Some(mut r) = rig("import")? else { return Ok(()) };
    r.assign_all()?;
    let own = Assignment { kind: AssignmentKind::Parameter, node: r.synth, param: 2, id: 0 };
    r.session.assign("knob:2", own, r.keys, false)?;
    r.session.commit()?; // the part's wires were built again
    r.session.save_performance(&r.home.path("p.oscairn"))?;

    // Whole, into the same Performance less button:1: its own controls keep what they play, the free one arrives.
    r.session.reset_control("button:1")?;
    r.session.commit()?;
    let before = r.session.assignments().to_vec();
    let imported = r.session.import_performance(&r.home.path("p.oscairn"), &[], &[])?;
    let &[keys, _] = imported.parts.as_slice() else { return Err(format!("{:?}", imported.parts)) };
    let (kept, came) = r.session.assignments().split_at(before.len());
    assert_eq!(kept, before);
    let chain = r.session.parts().iter().find(|p| p.id == keys).map(|p| p.chain.clone()).unwrap_or_default();
    let &[synth, delay] = chain.as_slice() else { return Err(format!("{chain:?}")) };
    let came: Vec<_> = came.iter().map(|a| (a.control.as_str(), a.target, a.part)).collect();
    assert_eq!(came, [("button:1", Assignment { node: delay, ..r.bypass() }, 0), ("knob:2", Assignment { node: synth, ..own }, keys)]);
    let notes: Vec<_> = imported.notes.iter().filter(|n| n.contains("plays what it did here")).collect();
    assert_eq!(notes, ["knob:1 plays what it did here", "button:2 plays what it did here"]);
    assert!(r.session.undo()? && r.session.assignments() == before.as_slice(), "one undo takes them away");

    // One part chosen: its Sound's own comes with it, the Performance's stay behind.
    let mut other = Session::new(48000.0, 64)?;
    let imported = other.import_performance(&r.home.path("p.oscairn"), &[r.keys], &[])?;
    let came: Vec<_> = other.assignments().iter().map(|a| (a.control.as_str(), a.part)).collect();
    assert_eq!(came, [("knob:2", *imported.parts.first().ok_or("no part")?)]);
    // Whole into an empty one: all, the send by its new parts.
    let mut other = Session::new(48000.0, 64)?;
    other.add_part("First", PartInput::default(), None)?;
    other.commit()?;
    let imported = other.import_performance(&r.home.path("p.oscairn"), &[], &[])?;
    let &[keys, hall] = imported.parts.as_slice() else { return Err(format!("{:?}", imported.parts)) };
    let send = other.assignments().iter().find(|a| a.control == "knob:1").map(|a| a.target);
    assert_eq!(send, Some(Assignment { id: keys, param: hall, ..r.send_to_hall() }));
    assert_eq!((other.assignments().len(), keys == r.keys), (4, false));
    Ok(())
}
