// SPDX-License-Identifier: AGPL-3.0-or-later
//! library.contents, library.uninstall, packages.removePart and packages.uninstall,
//! matching core/control/src/json_rpc.cpp.

use super::packages_install::models_for_json;
use super::library::warnings_json;
use super::packages_read::{part_json, parts_json};
use super::{array, boolean, fields, join, string, Failure, Result};
use crate::json::{quote, Value};
use crate::session::{Session, Signer};

pub(super) fn signer_json(s: &Signer) -> String {
    let list = |v: &[String]| {
        let out: Vec<String> = v.iter().map(|x| quote(x)).collect();
        join(&out)
    };
    let app = if s.kind == "app" {
        let granted = match &s.granted {
            Some(g) => list(g),
            None => "null".to_owned(),
        };
        format!(r#","id":{},"permissions":{},"granted":{granted}"#, quote(&s.id), list(&s.permissions))
    } else {
        String::new()
    };
    format!(
        r#"{{"kind":{},"name":{},"version":{},"platform":{},"status":{},"key":{},"keyName":{},"publicKey":{}{app}}}"#,
        quote(&s.kind),
        quote(&s.name),
        quote(&s.version),
        quote(&s.platform),
        quote(&s.status),
        quote(&s.key),
        quote(&s.key_name),
        quote(&s.public_key),
    )
}

pub(super) fn library_contents(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["file"])?;
    let file = string(p.member("file"))?;
    let a = session.archive_contents(file).map_err(|e| Failure::new(-32005, e))?;
    let needs: Vec<String> = session
        .archive_needs(file)
        .map_err(|e| Failure::new(-32005, e))?
        .iter()
        .map(|(d, state)| format!(r#"{{"id":{},"version":{},"state":{}}}"#, quote(&d.id), quote(&d.version), quote(state)))
        .collect();
    let items: Vec<String> = a
        .items
        .iter()
        .map(|i| {
            let part = if i.part.is_empty() { String::new() } else { format!(r#","part":{}"#, quote(&i.part)) };
            format!(r#"{{"kind":{},"id":{},"name":{}{part}}}"#, quote(&i.kind), quote(&i.id), quote(&i.name))
        })
        .collect();
    let code: Vec<String> = a.code.iter().map(signer_json).collect();
    let source = if a.source_url.is_empty() {
        "null".to_owned()
    } else {
        format!(r#"{{"url":{},"revision":{}}}"#, quote(&a.source_url), quote(&a.source_revision))
    };
    let mf = models_for_json(a.models_for.as_ref());
    // Only where there is a choice; its presence says library.install takes programs.
    let programs = if a.items.len() + a.programs.len() < 2 {
        String::new()
    } else {
        let list: Vec<String> = a
            .programs
            .iter()
            .map(|x| format!(r#"{{"kind":{},"id":{},"version":{},"name":{}}}"#, quote(x.kind), quote(&x.id), quote(&x.version), quote(&x.name)))
            .collect();
        format!(r#","programs":{}"#, join(&list))
    };
    Ok(format!(
        r#"{{"id":{},"name":{},"kind":{},"items":{},"code":{},"signer":{},"license":{},"source":{source},"format":{},"release":{},"parts":{},"needs":{}{mf}{programs}}}"#,
        quote(&a.id),
        quote(&a.name),
        quote(&a.kind),
        join(&items),
        join(&code),
        signer_json(&a.signer),
        quote(&a.license),
        a.format,
        quote(&a.release),
        parts_json(&a.parts),
        join(&needs),
    ))
}

pub(super) fn library_uninstall(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["library"])?;
    let id = string(p.member("library"))?;
    session.uninstall_library(id).map_err(|e| Failure::new(-32005, e))?;
    Ok(r#"{"accepted":true}"#.to_owned())
}

pub(super) fn remove_part(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["id", "part"])?;
    let id = string(p.member("id"))?;
    let part = string(p.member("part"))?;
    let warnings = session.remove_package_part(id, part).map_err(|e| Failure::new(-32005, e))?;
    let extra = if warnings.is_empty() { String::new() } else { format!(",\"warnings\":[{}]", warnings_json(&warnings)) };
    Ok(format!(r#"{{"accepted":true{extra}}}"#))
}

pub(super) fn uninstall(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["id", "version", "withUnused", "evenIfUsed", "withData"])?;
    let id = string(p.member("id"))?;
    let version = if p.member("version").is_some() { string(p.member("version"))? } else { "" };
    let w = p.member("withUnused");
    let all_unused = matches!(w, Some(Value::Bool(true)));
    let mut with_unused = Vec::new();
    if w.is_some() && !all_unused {
        for s in array(w, 256, 0)? {
            with_unused.push(string(Some(s))?.to_owned());
        }
    }
    let even_if_used = p.member("evenIfUsed").is_some() && boolean(p.member("evenIfUsed"))?;
    let with_data = p.member("withData").is_some() && boolean(p.member("withData"))?;
    let removed = session
        .uninstall_package(id, version, &with_unused, all_unused, even_if_used, with_data)
        .map_err(|e| Failure::new(-32005, e))?;
    let out: Vec<String> = removed.iter().map(|x| part_json(x, false)).collect();
    Ok(format!(r#"{{"removed":{}}}"#, join(&out)))
}
