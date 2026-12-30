// SPDX-License-Identifier: AGPL-3.0-or-later
//! controllers.view, controllers.get, and the external controllers' ports (controllers.inputs, choose and ignore), as
//! json_rpc.cpp has them.

use super::{array, boolean, encode, fields, host_failure, integer, invalid, join, node, string, Failure, Result};
use crate::json::{quote, Value};
use crate::session::{Assignment, AssignmentKind, ControlView, ScreenPage, Session};

/// controllers.view: the part and editor page the controls play, list mode, and the groups' positions.
pub(super) fn view(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["part", "screen", "lists", "positions"])?;
    let mut view = ControlView::default();
    if p.member("lists").is_some() {
        view.lists = Some(boolean(p.member("lists"))?);
    }
    if p.member("part").is_some() {
        view.part = Some(integer(p.member("part"), u32::MAX)?);
    }
    if let Some(s) = p.member("screen") {
        fields(s, &["name", "params"])?;
        let mut page = ScreenPage { name: string(s.member("name"))?.to_owned(), ..ScreenPage::default() };
        for a in array(s.member("params"), 64, 0)? {
            fields(a, &["kind", "node", "param", "id", "high"])?;
            let kind = AssignmentKind::named(string(a.member("kind"))?)
                .filter(|k| match k {
                    AssignmentKind::None
                    | AssignmentKind::Parameter
                    | AssignmentKind::Control
                    | AssignmentKind::PartLevel
                    | AssignmentKind::PartMute
                    | AssignmentKind::PartPan
                    | AssignmentKind::Scene
                    | AssignmentKind::Panic => true,
                    AssignmentKind::SendLevel
                    | AssignmentKind::Bypass
                    | AssignmentKind::Transport
                    | AssignmentKind::RoleOffset => false,
                }) // an editor page shows none
                .ok_or_else(|| invalid("kind is parameter, control, partLevel, partMute, partPan or scene"))?;
            let mut t = Assignment { kind, ..Assignment::default() };
            let mut high = 0;
            if kind == AssignmentKind::Parameter {
                t.node = node(session, a.member("node"))?;
                t.param = integer(a.member("param"), u32::MAX)?;
                if a.member("high").is_some() {
                    high = integer(a.member("high"), u32::MAX)?;
                }
            } else if kind != AssignmentKind::None {
                t.id = integer(a.member("id"), u32::MAX)?;
            }
            page.params.push(t);
            page.highs.push(high);
        }
        view.screen = Some(page);
    }
    if p.member("positions").is_some() {
        for x in array(p.member("positions"), 64, 0)? {
            fields(x, &["group", "position"])?;
            view.positions.push((integer(x.member("group"), u32::MAX)?, integer(x.member("position"), u32::MAX)?));
        }
    }
    session.set_control_view(view).map_err(|e| Failure::new(-32003, &e))?;
    Ok(r#"{"accepted":true}"#.to_owned())
}

/// controllers.get, and the controllers topic: json_rpc.cpp's controllers().
pub(super) fn state(session: &Session) -> String {
    let s = session.controller_state();
    let positions: Vec<String> = s.positions.iter().map(u32::to_string).collect();
    let navigation: Vec<String> = s.navigation.iter().map(|(key, total)| format!("{}:{total}", quote(key))).collect();
    let waiting: Vec<String> = s
        .waiting
        .iter()
        .map(|w| format!(r#"{{"control":{},{},"position":{}}}"#, quote(&w.control), super::assignments::target_fields(&w.target), encode(w.position)))
        .collect();
    format!(
        r#"{{"part":{},"lists":{},"positions":{},"touched":{},"touches":{},"navigation":{{{}}},"waiting":{},"octaveShift":{},"transposeShift":{}}}"#,
        s.part,
        s.lists,
        join(&positions),
        quote(&s.touched),
        s.touches,
        navigation.join(","),
        join(&waiting),
        s.octave_shift,
        s.transpose_shift
    )
}

/// controllers.inputs, controllers.choose and controllers.ignore: their fields checked in the C++ order, then delegated
/// to `Session`'s installed `ControllerHost` (or `-32005` when unset).
pub(super) fn ports(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    let ports = if method == "controllers.choose" {
        fields(p, &["input", "profiles", "automatic"])?;
        let input = string(p.member("input"))?;
        let (list, automatic) = (p.member("profiles"), p.member("automatic"));
        let automatic = automatic.is_some() && boolean(automatic)?;
        if list.is_none() != automatic {
            return Err(invalid("Give the profiles, or automatic: true"));
        }
        let mut ids = Vec::new();
        let profiles = if list.is_some() {
            for id in array(list, 16, 0)? {
                ids.push(string(Some(id))?.to_owned());
            }
            Some(ids.as_slice())
        } else {
            None
        };
        session.choose_midi_port(input, profiles)
    } else if method == "controllers.ignore" {
        fields(p, &["input", "ignored"])?;
        let input = string(p.member("input"))?;
        let ignored = boolean(p.member("ignored"))?;
        session.ignore_midi_port(input, ignored)
    } else {
        fields(p, &[])?;
        session.midi_ports()
    }
    .map_err(host_failure)?;
    let ids = |list: &[String]| {
        let out: Vec<String> = list.iter().map(|id| quote(id)).collect();
        join(&out)
    };
    let out: Vec<String> = ports
        .iter()
        .map(|port| {
            let profiles: Vec<String> = port.profiles.iter().map(|f| format!(r#"{{"id":{},"name":{}}}"#, quote(&f.id), quote(&f.name))).collect();
            format!(
                r#"{{"name":{},"profiles":{},"automatic":{},"chosen":{},"playing":{},"use":{},"ignored":{}}}"#,
                quote(&port.name),
                join(&profiles),
                if port.automatic { "true" } else { "false" },
                ids(&port.chosen),
                ids(&port.playing),
                quote(&port.use_kind),
                if port.ignored { "true" } else { "false" }
            )
        })
        .collect();
    Ok(format!(r#"{{"inputs":{}}}"#, join(&out)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::json::parse;

    #[test]
    fn view_rejects_role_offset_and_accepts_part_pan() {
        let mut session = Session::new(48_000.0, 128).unwrap();
        let bad = parse(br#"{"screen":{"name":"mix","params":[{"kind":"roleOffset","id":1}]}}"#).unwrap();
        assert!(view(&mut session, &bad).is_err(), "roleOffset must be rejected");
        let ok = parse(br#"{"screen":{"name":"mix","params":[{"kind":"partPan","id":1}]}}"#).unwrap();
        assert!(view(&mut session, &ok).is_ok(), "partPan must be accepted");
    }
}
