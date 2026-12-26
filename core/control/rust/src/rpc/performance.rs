// SPDX-License-Identifier: AGPL-3.0-or-later
//! `performance.prepare`, `performance.warmth`, `performance.contents`, `performance.import`,
//! `performance.importBlock` (#17) and `performance.reopen`, matching `core/control/src/json_rpc.cpp:863-885, 1641-1657, 1669`,
//! and `performance.new` (#921), which only this engine has.

use super::{array, boolean, fields, integer, invalid, join, string, Failure, Result};
use crate::json::{quote, Value};
use crate::session::{BlockPlace, ChainPlace, Session};

pub(super) fn prepare(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["directory", "directories"])?;
    if let Some(list) = p.member("directories") {
        let mut dirs = Vec::new();
        for d in array(Some(list), 64, 1)? {
            dirs.push(string(Some(d))?.to_owned());
        }
        let held = session.prepare_performances(&dirs).map_err(|e| Failure::new(-32005, e))?;
        let first = held.first().copied().unwrap_or(false);
        let flags: Vec<String> = held.iter().map(|&b| if b { "true" } else { "false" }.to_owned()).collect();
        return Ok(format!(r#"{{"prepared":{},"held":{}}}"#, if first { "true" } else { "false" }, join(&flags)));
    }
    let dir = if p.member("directory").is_some() { string(p.member("directory"))? } else { "" };
    let prepared = session.prepare_performance(dir).map_err(|e| Failure::new(-32005, e))?;
    Ok(if prepared { r#"{"prepared":true}"# } else { r#"{"prepared":false}"# }.to_owned())
}

pub(super) fn warmth(session: &Session, p: &Value) -> Result<String> {
    fields(p, &["directories"])?;
    let mut dirs = Vec::new();
    for d in array(p.member("directories"), 64, 1)? {
        dirs.push(string(Some(d))?.to_owned());
    }
    let warm = session.performance_warmth(&dirs);
    let flags: Vec<String> = warm.iter().map(|&b| if b { "true" } else { "false" }.to_owned()).collect();
    Ok(format!(r#"{{"warm":{}}}"#, join(&flags)))
}

pub(super) fn contents(session: &Session, p: &Value) -> Result<String> {
    fields(p, &["directory", "blocks"])?;
    let dir = string(p.member("directory"))?;
    let with_blocks = p.member("blocks").map_or(Ok(false), |v| boolean(Some(v)))?;
    let held = session.performance_contents(dir, with_blocks).map_err(|e| Failure::new(-32005, e))?;
    let parts: Vec<String> = held
        .parts
        .iter()
        .map(|x| {
            let blocks: Vec<String> = x
                .blocks
                .iter()
                .map(|b| format!(r#"{{"id":{},"name":{},"plugin":{},"version":{}}}"#, quote(&b.id), quote(&b.name), quote(&b.plugin), quote(&b.version)))
                .collect();
            let blocks = if with_blocks { format!(r#","blocks":{}"#, join(&blocks)) } else { String::new() };
            format!(r#"{{"id":{},"name":{},"bus":{}{blocks}}}"#, x.id, quote(&x.name), x.bus)
        })
        .collect();
    let scenes: Vec<String> = held.scenes.iter().map(|x| format!(r#"{{"id":{},"name":{}}}"#, x.id, quote(&x.name))).collect();
    let scene = if with_blocks { format!(r#","scene":{}"#, held.scene) } else { String::new() };
    Ok(format!(r#"{{"parts":{},"scenes":{}{scene}}}"#, join(&parts), join(&scenes)))
}

/// One engine block of a Performance or Sound into a part (#17): where `parts.insert` would put it, or in a node's place.
pub(super) fn import_block(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["directory", "block", "scene", "part", "index", "split", "lane", "replace"])?;
    let number = |name: &str| p.member(name).map(|v| integer(Some(v), u32::MAX)).transpose();
    let scene = number("scene")?;
    let part = integer(p.member("part"), u32::MAX)?;
    let to = match (number("replace")?, number("index")?, number("split")?, number("lane")?) {
        (Some(node), None, None, None) => BlockPlace::Replacing(node),
        (None, Some(index), split, lane) if split.is_some() == lane.is_some() => {
            BlockPlace::At(index, ChainPlace { split: split.unwrap_or(0), lane: lane.unwrap_or(0) })
        }
        _ => return Err(invalid("A block goes at an index, in a split's lane or not, or replaces a node")),
    };
    let r = session.import_block(string(p.member("directory"))?, string(p.member("block"))?, scene, part, to).map_err(|e| Failure::new(-32005, e))?;
    let notes: Vec<String> = r.notes.iter().map(|n| quote(n)).collect();
    Ok(format!(r#"{{"node":{},"notes":{},"missingItems":{}}}"#, r.node, join(&notes), super::packages_install::item_refs_json(&r.missing_items)))
}

pub(super) fn import(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["directory", "parts", "scenes"])?;
    let mut chosen = Vec::new();
    if let Some(list) = p.member("parts") {
        for x in array(Some(list), 256, 0)? {
            chosen.push(integer(Some(x), u32::MAX)?);
        }
    }
    let mut scenes = Vec::new();
    if let Some(list) = p.member("scenes") {
        for x in array(Some(list), 256, 0)? {
            scenes.push(integer(Some(x), u32::MAX)?);
        }
    }
    let dir = string(p.member("directory"))?;
    let r = session.import_performance(dir, &chosen, &scenes).map_err(|e| Failure::new(-32005, e))?;
    let parts: Vec<String> = r.parts.iter().map(u32::to_string).collect();
    let notes: Vec<String> = r.notes.iter().map(|n| quote(n)).collect();
    Ok(format!(r#"{{"parts":{},"notes":{},"missingItems":{}}}"#, join(&parts), join(&notes), super::packages_install::item_refs_json(&r.missing_items)))
}

pub(super) fn reopen(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &[])?;
    let notice = session.reopen_performance().map_err(|_| Failure::new(-32603, "Internal error"))?;
    Ok(format!(r#"{{"notice":{}}}"#, quote(&notice)))
}

pub(super) fn new(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["sound"])?;
    let sound = p.member("sound").map(|v| string(Some(v))).transpose()?;
    session.new_performance(sound).map_err(|e| Failure::new(-32005, e))?;
    Ok(r#"{"loaded":true}"#.to_owned())
}
