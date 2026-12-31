// SPDX-License-Identifier: AGPL-3.0-or-later
//! scenes.* and master.set (json_rpc.cpp), and the scenes, untouched parameters and master graph.get prints
//! (scenesJson).

use super::{encode, fields, integer, invalid, join, node, number, string, zones_json, Failure, Result};
use crate::json::{self, Value};
use crate::session::{
    Launch, PartUntouchedKind, SceneCurve, Session, UntouchedPart, WireKind, WireRef, SCENE_CURVES, SCENE_KINDS, SCENE_LAUNCHES,
};
use crate::transport::TempoCurve;

const ACCEPTED: &str = r#"{"accepted":true}"#;

/// scenes.*: the Session's refusals answer -32003.
pub(super) fn scenes(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    let refused = |e: String| Failure::new(-32003, e);
    let scene = |p: &Value| integer(p.member("scene"), u32::MAX);
    match method {
        "scenes.add" => {
            fields(p, &["name"])?;
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let id = session.add_scene(name).map_err(refused)?;
            return Ok(format!(r#"{{"scene":{id}}}"#));
        }
        "scenes.store" | "scenes.select" | "scenes.remove" => {
            fields(p, &["scene"])?;
            let id = scene(p)?;
            match method {
                "scenes.store" => session.store_scene(id),
                "scenes.select" => session.select_scene(id),
                _ => session.remove_scene(id),
            }
            .map_err(refused)?;
        }
        "scenes.name" => {
            fields(p, &["scene", "name"])?;
            let (id, name) = (scene(p)?, string(p.member("name"))?);
            session.set_scene_name(id, name).map_err(refused)?;
        }
        "scenes.scope" => {
            fields(p, &["scene", "scope"])?;
            let Some(Value::Array(list)) = p.member("scope") else { return Err(invalid("scope is an array of kinds")) };
            let mut scope = 0u32;
            for e in list {
                let name = string(Some(e))?;
                let at = SCENE_KINDS.iter().position(|k| *k == name).ok_or_else(|| invalid("a kind is enabled, mutes, mix, parameters, mappings or zones"))?;
                scope |= 1 << at;
            }
            session.set_scene_scope(scene(p)?, scope).map_err(refused)?;
        }
        "scenes.transition" => {
            fields(p, &["scene", "glide", "curve", "launch"])?;
            let pick = |key: &str, names: &[&str]| -> Result<usize> {
                let Some(v) = p.member(key) else { return Ok(0) };
                let name = string(Some(v))?;
                names.iter().position(|n| *n == name).ok_or_else(|| invalid("curve is linear, ease or equal-power; launch is now, beat or bar"))
            };
            let glide = if p.member("glide").is_some() { integer(p.member("glide"), u32::MAX)? } else { 0 };
            let id = scene(p)?;
            let curve = match pick("curve", &SCENE_CURVES)? {
                1 => SceneCurve::Ease,
                2 => SceneCurve::EqualPower,
                _ => SceneCurve::Linear,
            };
            let launch = match pick("launch", &SCENE_LAUNCHES)? {
                1 => Launch::Beat,
                2 => Launch::Bar,
                _ => Launch::Now,
            };
            session.set_scene_transition(id, glide, curve, launch).map_err(refused)?;
        }
        "scenes.tempo" => {
            fields(p, &["scene", "tempo", "seconds", "beats", "curve"])?;
            let (tempo, seconds, beats) = (p.member("tempo"), p.member("seconds"), p.member("beats"));
            if seconds.is_some() && beats.is_some() {
                return Err(invalid("A scene tempo change is over seconds or beats, not both"));
            }
            if (seconds.is_some() || beats.is_some() || p.member("curve").is_some()) && tempo.is_none() {
                return Err(invalid("A scene tempo change needs a tempo"));
            }
            let positive = |v: Option<&Value>| -> Result<bool> { Ok(v.is_none() || number(v)? > 0.0) };
            if !positive(seconds)? || !positive(beats)? {
                return Err(invalid("A scene tempo change takes a positive length"));
            }
            let mut curve = TempoCurve::Linear;
            if p.member("curve").is_some() {
                curve = match string(p.member("curve"))? {
                    "linear" => TempoCurve::Linear,
                    "exponential" => TempoCurve::Exponential,
                    "s-curve" => TempoCurve::SCurve,
                    _ => return Err(invalid("Unknown tempo curve")),
                };
            }
            let id = scene(p)?;
            let tempo = if tempo.is_some() { Some(number(tempo)?) } else { None };
            let length = if seconds.is_some() {
                number(seconds)?
            } else if beats.is_some() {
                -number(beats)?
            } else {
                0.0
            };
            session.set_scene_tempo(id, tempo, length, curve).map_err(refused)?;
        }
        "scenes.untouched" => {
            fields(p, &["parameters", "parts"])?;
            if p.member("parameters").is_none() && p.member("parts").is_none() {
                return Err(invalid("parameters or parts is required"));
            }
            let parameters = if let Some(v) = p.member("parameters") {
                let Value::Array(list) = v else { return Err(invalid("parameters is an array of {node, param}")) };
                let mut parameters = Vec::new();
                for e in list {
                    fields(e, &["node", "param"])?;
                    if parameters.len() == 65536 {
                        return Err(invalid("At most 65536 untouched parameters"));
                    }
                    parameters.push((node(session, e.member("node"))?, integer(e.member("param"), u32::MAX)?));
                }
                Some(parameters)
            } else {
                None
            };
            let parts = if let Some(v) = p.member("parts") {
                let Value::Array(list) = v else { return Err(invalid("parts is an array of {part, kind}")) };
                let mut parts = Vec::new();
                for e in list {
                    fields(e, &["part", "kind"])?;
                    if parts.len() == 512 {
                        return Err(invalid("At most 512 untouched part controls"));
                    }
                    let part = integer(e.member("part"), u32::MAX)?;
                    let kind = PartUntouchedKind::from_name(string(e.member("kind"))?)
                        .ok_or_else(|| invalid("kind is level or sends"))?;
                    parts.push(UntouchedPart { part, kind });
                }
                Some(parts)
            } else {
                None
            };
            session.set_scene_untouched_all(parameters, parts).map_err(refused)?;
        }
        _ => return Err(Failure::new(-32601, "Method not found")),
    }
    Ok(ACCEPTED.to_owned())
}

/// master.set.
pub(super) fn master_set(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["level", "pan"])?;
    let (level, pan) = (number(p.member("level"))?, number(p.member("pan"))?);
    session.set_master(level, pan).map_err(|e| Failure::new(-32602, e))?;
    Ok(ACCEPTED.to_owned())
}

fn flag(b: bool) -> &'static str {
    if b {
        "true"
    } else {
        "false"
    }
}

/// wireRefJson, without its braces.
fn wire_ref_json(r: &WireRef) -> String {
    format!(
        r#""kind":"{}","part":{},"from":{},"to":{},"fromPort":{},"toPort":{},"send":{},"split":{},"lane":{},"fader":{}"#,
        if r.kind == WireKind::Audio { "audio" } else { "notes" },
        r.part,
        r.from,
        r.to,
        r.from_port,
        r.to_port,
        r.send,
        r.split,
        r.lane,
        flag(r.fader)
    )
}

/// scenesJson: graph.get's scenes, sceneUntouched, scene, controls and master, with a leading comma.
pub(super) fn scenes_json(session: &Session) -> String {
    let mut scenes = Vec::new();
    for s in session.scenes() {
        let scope: Vec<String> = SCENE_KINDS.iter().enumerate().filter(|(k, _)| s.scope & (1 << k) != 0).map(|(_, n)| json::quote(n)).collect();
        let off: Vec<String> = s.off.iter().map(u32::to_string).collect();
        let off_wires: Vec<String> = s.off_wires.iter().map(|r| format!("{{{}}}", wire_ref_json(r))).collect();
        let parts: Vec<String> = s
            .parts
            .iter()
            .map(|p| {
                let zones = p.zones.as_ref().map_or(String::new(), |z| format!(r#","zones":{}"#, zones_json(z)));
                let sends: Vec<String> = p.sends.iter().map(|&(bus, level)| format!(r#"{{"bus":{bus},"level":{}}}"#, encode(level))).collect();
                let lanes: Vec<String> = p
                    .lanes
                    .iter()
                    .map(|l| {
                        format!(
                            r#"{{"split":{},"lane":{},"level":{},"pan":{},"mute":{},"solo":{}}}"#,
                            l.split,
                            l.lane,
                            encode(l.level),
                            encode(l.pan),
                            flag(l.mute),
                            flag(l.solo)
                        )
                    })
                    .collect();
                format!(
                    r#"{{"part":{},"level":{},"pan":{},"mute":{},"solo":{},"sends":{},"lanes":{}{zones}}}"#,
                    p.part,
                    encode(p.level),
                    encode(p.pan),
                    flag(p.mute),
                    flag(p.solo),
                    join(&sends),
                    join(&lanes)
                )
            })
            .collect();
        let mixes: Vec<String> = s
            .wires
            .iter()
            .map(|m| {
                format!(r#"{{{},"level":{},"pan":{},"mute":{},"solo":{}}}"#, wire_ref_json(&m.wire), encode(m.level), encode(m.pan), flag(m.mute), flag(m.solo))
            })
            .collect();
        let values: Vec<String> = s.values.iter().map(|&((n, p), v)| format!(r#"{{"node":{n},"param":{p},"value":{}}}"#, encode(v))).collect();
        let macros: Vec<String> = s.macros.iter().map(|&(m, v)| format!(r#"{{"control":{m},"value":{}}}"#, encode(v))).collect();
        let tempo = s.tempo.map_or(String::new(), |t| {
            let length = if s.tempo_length != 0.0 {
                let curve = match s.tempo_curve {
                    TempoCurve::Linear => "linear",
                    TempoCurve::Exponential => "exponential",
                    TempoCurve::SCurve => "s-curve",
                };
                format!(r#","tempoLength":{},"tempoCurve":{}"#, encode(s.tempo_length), json::quote(curve))
            } else {
                String::new()
            };
            format!(r#","tempo":{}{length}"#, encode(t))
        });
        scenes.push(format!(
            r#"{{"id":{},"name":{},"scope":{},"glide":{},"curve":"{}","launch":"{}","off":{},"offWires":{},"parts":{},"wires":{},"values":{},"controls":{},"master":{{"level":{},"pan":{}}}{tempo}}}"#,
            s.id,
            json::quote(&s.name),
            join(&scope),
            s.glide,
            match s.curve {
                SceneCurve::Linear => "linear",
                SceneCurve::Ease => "ease",
                SceneCurve::EqualPower => "equal-power",
            },
            match s.launch {
                Launch::Now => "now",
                Launch::Beat => "beat",
                Launch::Bar => "bar",
            },
            join(&off),
            join(&off_wires),
            join(&parts),
            join(&mixes),
            join(&values),
            join(&macros),
            encode(s.master_level),
            encode(s.master_pan)
        ));
    }
    let untouched: Vec<String> = session.scene_untouched().iter().map(|(n, p)| format!(r#"{{"node":{n},"param":{p}}}"#)).collect();
    let untouched_parts: Vec<String> = session
        .scene_untouched_parts()
        .iter()
        .map(|u| format!(r#"{{"part":{},"kind":"{}"}}"#, u.part, u.kind.name()))
        .collect();
    let (level, pan) = session.master();
    format!(
        r#","scenes":{},"sceneUntouched":{},"sceneUntouchedParts":{},"scene":{},"controls":{},"master":{{"level":{},"pan":{}}}"#,
        join(&scenes),
        join(&untouched),
        join(&untouched_parts),
        session.selected_scene(),
        super::controls::macros_json(session.macros()),
        encode(level),
        encode(pan)
    )
}
