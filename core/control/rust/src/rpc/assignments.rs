// SPDX-License-Identifier: AGPL-3.0-or-later
//! assignments.* (physical controls' overrides, RFC 0011, by the control's logical identity) and controllers.set with
//! its control groups (json_rpc.cpp's controlGroup).

use super::{array, boolean, fields, integer, invalid, join, node, number, string, Failure, Result};
use crate::json::{quote, Value};
use crate::session::{bank_kind, Assignment, AssignmentKind, ControlGroup, ControllerPort, GroupRow, Session, ENCODINGS, GROUP_ROLES, MIDI_MESSAGES};

const ACCEPTED: &str = r#"{"accepted":true}"#;

fn refused(e: String) -> Failure {
    Failure::new(-32003, &e)
}

/// A target as assignments.controls writes it.
fn target(a: &Assignment) -> String {
    format!(r#"{{"kind":"{}","node":{},"param":{},"id":{}}}"#, a.kind.name(), a.node, a.param, a.id)
}

pub(super) fn assignments(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    match method {
        "assignments.get" => {
            fields(p, &[])?;
            let out: Vec<String> = session
                .assignments()
                .iter()
                .map(|o| {
                    format!(
                        r#"{{"control":{},"kind":"{}","node":{},"param":{},"id":{},"part":{}{}}}"#,
                        quote(&o.control),
                        o.target.kind.name(),
                        o.target.node,
                        o.target.param,
                        o.target.id,
                        o.part,
                        if o.passes { r#","passes":true"# } else { "" }
                    )
                })
                .collect();
            let unlinked: Vec<String> = session.unlinked().iter().map(|u| quote(u)).collect();
            let controls: Vec<String> = session.momentary().iter().map(|m| format!(r#"{}:{{"latch":false}}"#, quote(m))).collect();
            Ok(format!(r#"{{"assignments":{},"unlinked":{},"physicalControls":{{{}}}}}"#, join(&out), join(&unlinked), controls.join(",")))
        }
        "assignments.latch" => {
            fields(p, &["control", "latch"])?;
            let (control, latch) = (string(p.member("control"))?, boolean(p.member("latch"))?);
            session.latch(control, latch).map_err(refused)?;
            Ok(ACCEPTED.to_owned())
        }
        "assignments.reset" => {
            fields(p, &["control"])?;
            session.reset_control(string(p.member("control"))?).map_err(refused)?;
            Ok(ACCEPTED.to_owned())
        }
        "assignments.takeUp" => {
            fields(p, &["part", "node"])?;
            let part = integer(p.member("part"), u32::MAX)?;
            let only = p.member("node").map(|v| node(session, Some(v))).transpose()?;
            Ok(format!(r#"{{"added":{}}}"#, session.take_up(part, only).map_err(refused)?))
        }
        "assignments.controls" => {
            fields(p, &["part"])?;
            let part = if p.member("part").is_some() { integer(p.member("part"), u32::MAX)? } else { 0 };
            let out: Vec<String> = session
                .control_states(part)
                .iter()
                .map(|s| {
                    let also: Vec<String> = s.also.iter().map(target).collect();
                    let parts: Vec<String> = s.parts.iter().map(|(part, a)| format!(r#"{{"part":{part},"target":{}}}"#, target(a))).collect();
                    format!(
                        r#"{{"control":{},"function":{},"follows":{},"status":{},"default":{{"target":{},"label":{},"layer":{}}},"target":{},"label":{},"layer":{},"also":{},"parts":{},"passes":{},"unlinked":{},"momentary":{}}}"#,
                        quote(&s.control),
                        quote(&s.function),
                        quote(&s.follows),
                        quote(s.status),
                        target(&s.default_target),
                        quote(&s.default_label),
                        quote(s.default_layer),
                        target(&s.target),
                        quote(&s.label),
                        quote(s.layer),
                        join(&also),
                        join(&parts),
                        s.passes,
                        s.unlinked,
                        s.momentary
                    )
                })
                .collect();
            Ok(format!(r#"{{"controls":{}}}"#, join(&out)))
        }
        "assignments.link" => {
            fields(p, &["control", "linked"])?;
            let (control, linked) = (string(p.member("control"))?, boolean(p.member("linked"))?);
            session.link(control, linked).map_err(refused)?;
            Ok(ACCEPTED.to_owned())
        }
        _ => assignments_set(session, p),
    }
}

/// assignments.set: what a control plays, or with `stack` one more target on the Performance's.
fn assignments_set(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["control", "kind", "node", "param", "id", "part", "passes", "stack"])?;
    let kind =
        AssignmentKind::named(string(p.member("kind"))?).ok_or_else(|| invalid("kind is none, parameter, control, partLevel, partMute, scene or panic"))?;
    let mut t = Assignment { kind, ..Assignment::default() };
    if kind == AssignmentKind::Parameter {
        t.node = node(session, p.member("node"))?;
        t.param = integer(p.member("param"), u32::MAX)?;
    } else if kind != AssignmentKind::None && kind != AssignmentKind::Panic {
        t.id = integer(p.member("id"), u32::MAX)?;
    }
    let stack = p.member("stack").is_some() && boolean(p.member("stack"))?;
    if stack && p.member("part").is_some() && integer(p.member("part"), u32::MAX)? != 0 {
        return Err(invalid("stack adds to the Performance's assignments: part is 0"));
    }
    let control = string(p.member("control"))?;
    if stack {
        session.add_assignment(control, t).map_err(refused)?;
    } else {
        let part = if p.member("part").is_some() { integer(p.member("part"), u32::MAX)? } else { 0 };
        let passes = p.member("passes").is_some() && boolean(p.member("passes"))?;
        session.assign(control, t, part, passes).map_err(refused)?;
    }
    Ok(ACCEPTED.to_owned())
}

/// named: the value of `name` in a table, or -32602 with `message`.
fn named<T: Copy>(names: &[(&str, T)], name: &str, message: &str) -> Result<T> {
    names.iter().find(|n| n.0 == name).map(|n| n.1).ok_or_else(|| invalid(message))
}

/// controlGroup: a control group of controllers.set (RFC 0024's control groups, as the app resolves them).
fn control_group(v: &Value) -> Result<ControlGroup> {
    control_group_of(v, false)
}

/// A group as controllers.set takes it; with `host`, a host profile's "jump", "follows" and "rest" too (rest's null: unsprung).
pub(super) fn control_group_of(v: &Value, host: bool) -> Result<ControlGroup> {
    const APP: [&str; 11] = ["role", "kind", "count", "rows", "modes", "functions", "scenes", "paged", "switches", "panic", "midi"];
    const HOST: [&str; 14] = ["role", "kind", "count", "rows", "modes", "functions", "scenes", "paged", "switches", "panic", "midi", "jump", "follows", "rest"];
    fields(v, if host { &HOST } else { &APP })?;
    let mut g = ControlGroup {
        role: named(&GROUP_ROLES, string(v.member("role"))?, "a group's role is notes, screen, assign or fixed")?,
        kind: string(v.member("kind"))?.to_owned(),
        count: integer(v.member("count"), 512)?,
        ..ControlGroup::default()
    };
    if v.member("rows").is_some() {
        for r in array(v.member("rows"), 64, 0)? {
            fields(r, &["name", "bank"])?;
            let name = string(r.member("name"))?.to_owned();
            let bank = bank_kind(string(r.member("bank"))?).ok_or_else(|| invalid("unknown bank"))?;
            g.rows.push(GroupRow { name, bank });
        }
    }
    if v.member("modes").is_some() {
        for m in array(v.member("modes"), 16, 0)? {
            g.modes.push(string(Some(m))?.to_owned());
        }
    }
    if v.member("functions").is_some() {
        for f in array(v.member("functions"), 512, 0)? {
            g.functions.push(string(Some(f))?.to_owned());
        }
    }
    let flag = |name: &str| -> Result<bool> { Ok(v.member(name).is_some() && boolean(v.member(name))?) };
    (g.scenes, g.paged, g.switches, g.panic) = (flag("scenes")?, flag("paged")?, flag("switches")?, flag("panic")?);
    if let Some(m) = v.member("midi") {
        fields(m, &["device", "port", "channel", "channels", "message", "numbers", "encodings", "steps", "latch", "feedback"])?;
        let x = &mut g.midi;
        x.device = string(m.member("device"))?.to_owned();
        if m.member("port").is_some() {
            x.port = integer(m.member("port"), u32::MAX)?;
            if x.port == 0 {
                return Err(invalid("ports count from 1"));
            }
        }
        let channel = |c: Option<&Value>| -> Result<u32> {
            let n = integer(c, 16)?;
            if n == 0 {
                return Err(invalid("channels are 1 to 16"));
            }
            Ok(n)
        };
        if m.member("channel").is_some() {
            x.channel = channel(m.member("channel"))?;
        }
        if m.member("channels").is_some() {
            for c in array(m.member("channels"), 512, 0)? {
                x.channels.push(channel(Some(c))?);
            }
        }
        if m.member("message").is_some() {
            x.message = named(&MIDI_MESSAGES, string(m.member("message"))?, "a group's message is cc, note, pitchBend or pressure")?;
        }
        if m.member("numbers").is_some() {
            for n in array(m.member("numbers"), 4096, 0)? {
                x.numbers.push(integer(Some(n), 127)? as u8);
            }
        }
        if m.member("encodings").is_some() {
            for e in array(m.member("encodings"), 512, 0)? {
                x.encodings.push(named(&ENCODINGS, string(Some(e))?, "unknown encoding")?);
            }
        }
        if m.member("steps").is_some() {
            for s in array(m.member("steps"), 512, 0)? {
                let pair = array(Some(s), 2, 2)?;
                x.steps.push([integer(pair.first(), 127)? as u8, integer(pair.get(1), 127)? as u8]);
            }
        }
        x.latch = m.member("latch").is_some() && boolean(m.member("latch"))?;
        x.feedback = m.member("feedback").is_some() && boolean(m.member("feedback"))?;
    }
    if host {
        g.jump = v.member("jump").is_some() && boolean(v.member("jump"))?;
        if v.member("follows").is_some() {
            for f in array(v.member("follows"), 512, 0)? {
                g.follows.push(string(Some(f))?.to_owned());
            }
        }
        if v.member("rest").is_some() {
            for r in array(v.member("rest"), 512, 0)? {
                g.rest.push(if matches!(r, Value::Null) { f64::NAN } else { number(Some(r))? });
            }
        }
    }
    Ok(g)
}

/// The host's control groups, ports and ignored inputs (capi's oscairn_session_set_controllers): controllers.set's
/// parameters with each group's host fields, and "ignored".
/// A host's groups, ports and ignored inputs.
pub(crate) type HostControllers = (Vec<ControlGroup>, Vec<ControllerPort>, Vec<String>);
pub(crate) fn host_controllers(text: &str) -> std::result::Result<HostControllers, String> {
    let p = crate::json::parse(text.as_bytes()).ok_or("the controllers are not JSON")?;
    let read = || -> Result<_> {
        fields(&p, &["groups", "ports", "ignored"])?;
        let groups = array(p.member("groups"), 64, 0)?.iter().map(|g| control_group_of(g, true)).collect::<Result<Vec<_>>>()?;
        let mut ports = Vec::new();
        for x in array(p.member("ports"), 64, 0)? {
            fields(x, &["input", "device", "port"])?;
            ports.push(ControllerPort { input: string(x.member("input"))?.to_owned(), device: string(x.member("device"))?.to_owned(), port: integer(x.member("port"), u32::MAX)? });
        }
        let mut ignored = Vec::new();
        if p.member("ignored").is_some() {
            for x in array(p.member("ignored"), 64, 0)? {
                ignored.push(string(Some(x))?.to_owned());
            }
        }
        Ok((groups, ports, ignored))
    };
    read().map_err(|f| f.message)
}

/// controllers.set: the device's control groups and the controllers' ports.
pub(super) fn controllers_set(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["groups", "ports"])?;
    let groups = array(p.member("groups"), 64, 0)?.iter().map(control_group).collect::<Result<Vec<_>>>()?;
    let mut ports = Vec::new();
    for x in array(p.member("ports"), 64, 0)? {
        fields(x, &["input", "device", "port"])?;
        let port = integer(x.member("port"), u32::MAX)?;
        if port == 0 {
            return Err(invalid("ports count from 1"));
        }
        ports.push(ControllerPort { input: string(x.member("input"))?.to_owned(), device: string(x.member("device"))?.to_owned(), port });
    }
    // The C++'s uncaught invalid_argument; the array limits leave it unreachable.
    session.set_controllers(groups, ports).map_err(|_| Failure::new(-32603, "Internal error"))?;
    Ok(ACCEPTED.to_owned())
}
