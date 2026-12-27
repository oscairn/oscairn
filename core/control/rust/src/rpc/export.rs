// SPDX-License-Identifier: AGPL-3.0-or-later
//! `library.export` and `library.exportLibrary`, matching `core/control/src/json_rpc.cpp`.

use super::{array, boolean, fields, integer, join, string, Failure, Result};
use crate::json::{quote, Value};
use crate::session::{ExportSigning, Session};

fn export_signing(v: Option<&Value>) -> Result<ExportSigning> {
    let Some(v) = v else { return Ok(ExportSigning::default()) };
    fields(v, &["key", "items", "archive"])?;
    Ok(ExportSigning {
        key: string(v.member("key"))?.to_owned(),
        items: v.member("items").is_some() && boolean(v.member("items"))?,
        archive: v.member("archive").is_some() && boolean(v.member("archive"))?,
    })
}

pub(super) fn performance_export(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["file", "editedSounds", "sign"])?;
    let file = string(p.member("file"))?;
    let edited_sounds = p.member("editedSounds").is_some() && boolean(p.member("editedSounds"))?;
    let sign = export_signing(p.member("sign"))?;
    let notes = session.export_performance(file, edited_sounds, &sign).map_err(|e| Failure::new(-32005, e))?;
    let encoded: Vec<String> = notes.iter().map(|n| quote(n)).collect();
    Ok(format!(r#"{{"exported":true,"notes":{}}}"#, join(&encoded)))
}

pub(super) fn part_export_sound(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["part", "file", "samples", "sign"])?;
    let part = integer(p.member("part"), u32::MAX)?;
    let file = string(p.member("file"))?;
    let samples = p.member("samples").is_none() || boolean(p.member("samples"))?;
    let sign = export_signing(p.member("sign"))?;
    let notes = session.export_part_as_sound(part, file, samples, &sign).map_err(|e| Failure::new(-32005, e))?;
    let encoded: Vec<String> = notes.iter().map(|n| quote(n)).collect();
    Ok(format!(r#"{{"exported":true,"notes":{}}}"#, join(&encoded)))
}

pub(super) fn library_export(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["id", "file", "editedSounds", "sign"])?;
    let id = string(p.member("id"))?;
    let file = string(p.member("file"))?;
    let edited_sounds = p.member("editedSounds").is_some() && boolean(p.member("editedSounds"))?;
    let sign = export_signing(p.member("sign"))?;
    let notes = session.export_library_item(id, file, edited_sounds, &sign).map_err(|e| Failure::new(-32005, e))?;
    let encoded: Vec<String> = notes.iter().map(|n| quote(n)).collect();
    Ok(format!(r#"{{"exported":true,"notes":{}}}"#, join(&encoded)))
}

pub(super) fn library_export_library(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["file", "name", "setlists", "sign"])?;
    let mut setlists = Vec::new();
    if let Some(list) = p.member("setlists") {
        for s in array(Some(list), 1000, 0)? {
            setlists.push(string(Some(s))?.to_owned());
        }
    }
    let file = string(p.member("file"))?;
    let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
    let sign = export_signing(p.member("sign"))?;
    let notes = session.export_library(file, name, &setlists, &sign).map_err(|e| Failure::new(-32005, e))?;
    let encoded: Vec<String> = notes.iter().map(|n| quote(n)).collect();
    Ok(format!(r#"{{"exported":true,"notes":{}}}"#, join(&encoded)))
}
