// SPDX-License-Identifier: AGPL-3.0-or-later
//! controls.* and graph.map/unmap (json_rpc.cpp), the controls graph.get prints (macrosJson) and a target's curve as
//! the control protocol writes and reads it (CurveJson.h).

use super::{encode, fields, integer, invalid, join, node, number, parameter, string, Failure, Result};
use crate::json::{self, Value};
use crate::local_transport::MAX_QUEUED_BYTES;
use crate::session::{Curve, Macro, MacroTarget, Session, TargetKind, CURVE_KINDS};

const ACCEPTED: &str = r#"{"accepted":true}"#;

/// kindName.
fn kind_name(k: TargetKind) -> &'static str {
    match k {
        TargetKind::Parameter => "parameter",
        TargetKind::PartLevel => "partLevel",
        TargetKind::PartMute => "partMute",
        TargetKind::Morph => "morph",
        TargetKind::SendLevel => "sendLevel",
        TargetKind::Macro => "control",
        TargetKind::Tempo => "tempo",
    }
}

/// detail::curveJson: a name, or for db, power and table an object with its numbers.
pub(super) fn curve_json(t: &MacroTarget) -> String {
    match t.curve {
        Curve::Db => format!(r#"{{"kind":"db","min":{},"max":{}}}"#, encode(t.low), encode(t.high)),
        Curve::Power => format!(r#"{{"kind":"power","exponent":{}}}"#, encode(t.exponent)),
        Curve::Table => format!(r#"{{"kind":"table","points":[{}]}}"#, t.points.iter().map(|&p| encode(p)).collect::<Vec<_>>().join(",")),
        c => format!(r#""{}""#, CURVE_KINDS.get(c as usize).copied().unwrap_or("linear")),
    }
}

/// detail::curveFrom: t's curve from v; false when v is not one, its numbers included (MacroTarget::validCurve).
pub(crate) fn curve_from(v: &Value, t: &mut MacroTarget) -> bool {
    // The C++ reads the number as written with a classic-locale stream: one out of range fails.
    let number = |n: Option<&Value>| match n {
        Some(Value::Number(text)) => text.parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    };
    if let Value::String(name) = v {
        let Some(i) = CURVE_KINDS.iter().take(4).position(|k| k == name) else { return false };
        return [Curve::Linear, Curve::Exponential, Curve::Logarithmic, Curve::SCurve].get(i).is_some_and(|&c| {
            t.curve = c;
            true
        });
    }
    let Value::Object(members) = v else { return false };
    let kind = match v.member("kind") {
        Some(Value::String(s)) => s.as_str(),
        _ => "",
    };
    match kind {
        "db" => {
            t.curve = Curve::Db;
            let (Some(low), Some(high)) = (number(v.member("min")), number(v.member("max"))) else { return false };
            if members.len() != 3 {
                return false;
            }
            (t.low, t.high) = (low, high);
        }
        "power" => {
            t.curve = Curve::Power;
            let Some(exponent) = number(v.member("exponent")) else { return false };
            if members.len() != 2 {
                return false;
            }
            t.exponent = exponent;
        }
        "table" => {
            t.curve = Curve::Table;
            let Some(Value::Array(points)) = v.member("points") else { return false };
            if members.len() != 2 || points.len() > 128 {
                return false;
            }
            t.points.clear();
            for p in points {
                let Some(x) = number(Some(p)) else { return false };
                t.points.push(x);
            }
        }
        _ => return false,
    }
    t.valid_curve()
}

/// targetsFrom: a control's targets as controls.targets gives them.
fn targets_from(session: &Session, list: Option<&Value>) -> Result<Vec<MacroTarget>> {
    let Some(Value::Array(list)) = list else { return Err(invalid("targets is an array")) };
    let mut targets = Vec::new();
    for e in list {
        fields(e, &["kind", "node", "param", "part", "bus", "control", "from", "to", "start", "end", "curve", "relative", "base", "offIn"])?;
        let kind = match string(e.member("kind"))? {
            "parameter" => TargetKind::Parameter,
            "partLevel" => TargetKind::PartLevel,
            "partMute" => TargetKind::PartMute,
            "control" => TargetKind::Macro,
            "morph" => TargetKind::Morph,
            "sendLevel" => TargetKind::SendLevel,
            "tempo" => TargetKind::Tempo,
            _ => return Err(invalid("kind is parameter, partLevel, partMute, sendLevel, control, morph or tempo")),
        };
        let mut t = MacroTarget { kind, ..MacroTarget::default() };
        if t.kind == TargetKind::Parameter {
            t.node = node(session, e.member("node"))?;
            t.param = integer(e.member("param"), u32::MAX)?;
        }
        if matches!(t.kind, TargetKind::PartLevel | TargetKind::PartMute | TargetKind::SendLevel) {
            t.part = integer(e.member("part"), u32::MAX)?;
        }
        if t.kind == TargetKind::SendLevel {
            t.bus = integer(e.member("bus"), u32::MAX)?;
        }
        if t.kind == TargetKind::Macro {
            t.macro_id = integer(e.member("control"), u32::MAX)?;
        }
        if t.kind == TargetKind::Morph {
            t.scene_from = integer(e.member("from"), u32::MAX)?;
            t.scene_to = integer(e.member("to"), u32::MAX)?;
        }
        if e.member("start").is_some() {
            t.start = number(e.member("start"))?;
        }
        if e.member("end").is_some() {
            t.end = number(e.member("end"))?;
        }
        if let Some(curve) = e.member("curve") {
            if !curve_from(curve, &mut t) {
                return Err(invalid(
                    "curve is linear, exponential, logarithmic, s-curve, {kind: db, min, max} (-144 <= min < max <= 0) or {kind: power, exponent} (0.1 to 10)",
                ));
            }
        }
        if e.member("relative").is_some() {
            t.relative = super::boolean(e.member("relative"))?;
        }
        if let Some(off) = e.member("offIn") {
            let Value::Array(ids) = off else { return Err(invalid("offIn is an array of scene IDs")) };
            for x in ids {
                if t.off_in.len() == 256 {
                    return Err(invalid("At most 256 scenes"));
                }
                t.off_in.push(integer(Some(x), u32::MAX)?);
            }
        }
        targets.push(t);
    }
    Ok(targets)
}

/// The most bytes of graph.get's controls that still take an edit: with what one more request can add, a graph's reply stays
/// within the 1 MiB a client's queue holds, past which its connection ends.
const MAX_CONTROLS_JSON: usize = MAX_QUEUED_BYTES / 2;

fn room(session: &Session) -> Result<()> {
    if macros_json(session.macros()).len() > MAX_CONTROLS_JSON {
        return Err(Failure::new(-32003, "the Performance's controls and their targets take as much room as they may; remove some first"));
    }
    Ok(())
}

/// controls.*: the Session's refusals answer -32003.
pub(super) fn controls(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    let refused = |e: String| Failure::new(-32003, e);
    let control = |p: &Value| integer(p.member("control"), u32::MAX);
    match method {
        "controls.add" => {
            fields(p, &["name", "part"])?;
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let part = if p.member("part").is_some() { integer(p.member("part"), u32::MAX)? } else { 0 };
            room(session)?;
            let id = session.add_macro(name, part).map_err(refused)?;
            return Ok(format!(r#"{{"control":{id}}}"#));
        }
        "controls.addMorph" => {
            fields(p, &["part"])?;
            room(session)?;
            let id = session.add_morph(integer(p.member("part"), u32::MAX)?).map_err(refused)?;
            return Ok(format!(r#"{{"control":{id}}}"#));
        }
        "controls.copyMorph" => {
            fields(p, &["control", "to"])?;
            let to_b = match string(p.member("to"))? {
                "a" => false,
                "b" => true,
                _ => return Err(invalid("to is a or b")),
            };
            session.copy_morph(control(p)?, to_b).map_err(refused)?;
        }
        "controls.remove" => {
            fields(p, &["control"])?;
            session.remove_macro(control(p)?).map_err(refused)?;
        }
        "controls.name" => {
            fields(p, &["control", "name"])?;
            let id = control(p)?;
            room(session)?;
            session.set_macro_name(id, string(p.member("name"))?).map_err(refused)?;
        }
        "controls.targets" => {
            fields(p, &["control", "targets"])?;
            let id = control(p)?;
            let targets = targets_from(session, p.member("targets"))?;
            if !targets.is_empty() {
                room(session)?;
            }
            session.set_macro_targets(id, &targets).map_err(refused)?;
        }
        "controls.source" => {
            fields(p, &["control", "node", "lane"])?;
            let from = if p.member("node").is_some() { node(session, p.member("node"))? } else { 0 };
            let id = control(p)?;
            let lane = if from != 0 && p.member("lane").is_some() { integer(p.member("lane"), u32::MAX)? } else { 0 };
            session.set_macro_source(id, from, lane).map_err(refused)?;
        }
        _ => {
            fields(p, &["control", "value"])?;
            let v = number(p.member("value"))?;
            if !(0.0..=1.0).contains(&v) {
                return Err(invalid("value is 0..1"));
            }
            session.set_macro(control(p)?, v).map_err(refused)?;
        }
    }
    Ok(ACCEPTED.to_owned())
}

/// graph.map and graph.unmap: a lane of one plugin to a parameter of another, staged.
pub(super) fn graph_map(session: &mut Session, p: &Value, map: bool) -> Result<String> {
    if map {
        fields(p, &["from", "lane", "to", "param"])?;
    } else {
        fields(p, &["from", "lane"])?;
    }
    let from = node(session, p.member("from"))?;
    let lane = integer(p.member("lane"), u32::MAX)?;
    if map {
        let to = node(session, p.member("to"))?;
        let param = parameter(session, to, p.member("param"))?;
        session.map_parameter(from, lane, to, param).map_err(|e| Failure::new(-32003, e))?;
    } else {
        session.unmap_parameter(from, lane);
    }
    Ok(ACCEPTED.to_owned())
}

/// macrosJson: graph.get's controls.
pub(super) fn macros_json(macros: &[Macro]) -> String {
    let flag = |b: bool| if b { "true" } else { "false" };
    let out: Vec<String> = macros
        .iter()
        .map(|m| {
            let targets: Vec<String> = m
                .targets
                .iter()
                .filter(|_| !m.morph) // the parameters its versions have apart: their number is enough, and there may be many
                .map(|t| {
                    let off: Vec<String> = t.off_in.iter().map(u32::to_string).collect();
                    format!(
                        r#"{{"kind":"{}","node":{},"param":{},"part":{},"bus":{},"control":{},"from":{},"to":{},"start":{},"end":{},"curve":{},"relative":{},"base":{},"offIn":{}}}"#,
                        kind_name(t.kind),
                        t.node,
                        t.param,
                        t.part,
                        t.bus,
                        t.macro_id,
                        t.scene_from,
                        t.scene_to,
                        encode(t.start),
                        encode(t.end),
                        curve_json(t),
                        flag(t.relative),
                        encode(t.base),
                        join(&off)
                    )
                })
                .collect();
            let source = if m.source_node != 0 { format!(r#"{{"node":{},"lane":{}}}"#, m.source_node, m.source_lane) } else { "null".to_owned() };
            let morph = if m.morph { format!(r#","morph":{}"#, m.targets.len()) } else { String::new() };
            format!(
                r#"{{"id":{},"part":{},"name":{},"value":{},"targets":{},"source":{source}{morph}}}"#,
                m.id,
                m.part,
                json::quote(&m.name),
                encode(m.value),
                join(&targets)
            )
        })
        .collect();
    join(&out)
}
