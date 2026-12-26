// SPDX-License-Identifier: AGPL-3.0-or-later
//! `plugins.list`, `plugins.addBuild`, `plugins.remove`, `plugins.keep` and `plugins.removeUnused`,
//! matching `core/control/src/json_rpc.cpp`; `plugins.compatibilityReport` and `plugins.upgradeItems` (#893).

use super::versions::{ids_of, map_error};
use super::{array, boolean, fields, invalid, join, string, Failure, Result};
use crate::files::versions::PluginVersion;
use crate::json::{quote, Value};
use crate::session::{KeptBy, Pruned, Session, Upgrade};

fn or_null(s: &str) -> String {
    if s.is_empty() { "null".to_owned() } else { quote(s) }
}

fn kept_by_json(list: &[KeptBy]) -> String {
    let items: Vec<String> = list.iter().map(|k| format!(r#"{{"kind":{},"name":{}}}"#, quote(&k.kind), quote(&k.name))).collect();
    join(&items)
}

pub(super) fn list(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &[])?;
    let mut out = Vec::new();
    for x in session.installed_plugins().map_err(|e| Failure::new(-32005, e))? {
        let platforms: Vec<String> = x.platforms.iter().map(|s| quote(s)).collect();
        let used: Vec<String> = x.used_by.iter().map(|s| quote(s)).collect();
        out.push(format!(
            r#"{{"format":{},"id":{},"version":{},"name":{},"platforms":{},"bytes":{},"usedBy":{},"open":{},"license":{},"opensStateFrom":{},"soundChanges":{},"claimKey":{},"kept":{},"newest":{},"keptBy":{}}}"#,
            quote(&x.format),
            quote(&x.id),
            quote(&x.version),
            quote(&x.name),
            join(&platforms),
            x.bytes,
            join(&used),
            x.open,
            quote(&x.license),
            or_null(&x.opens_state_from),
            or_null(&x.sound_changes),
            or_null(&x.claim_key),
            x.kept,
            x.newest,
            kept_by_json(&x.kept_by),
        ));
    }
    Ok(format!(r#"{{"plugins":{}}}"#, join(&out)))
}

pub(super) fn add_or_remove(session: &mut Session, p: &Value, add: bool) -> Result<String> {
    if add {
        fields(p, &["format", "id", "version", "platform", "path"])?;
    } else {
        fields(p, &["format", "id", "version", "platform"])?;
    }
    let format = string(p.member("format"))?;
    let id = string(p.member("id"))?;
    let version = string(p.member("version"))?;
    let platform = if p.member("platform").is_some() { string(p.member("platform"))? } else { "" };
    if add {
        let path = string(p.member("path"))?;
        session.add_plugin_build(format, id, version, platform, path).map_err(|e| Failure::new(-32005, e))?;
    } else {
        session.remove_plugin(format, id, version, platform).map_err(|e| Failure::new(-32005, e))?;
    }
    Ok(r#"{"accepted":true}"#.to_owned())
}

pub(super) fn keep(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["format", "id", "version", "keep"])?;
    let plugin = PluginVersion {
        format: string(p.member("format"))?.to_owned(),
        id: string(p.member("id"))?.to_owned(),
        version: string(p.member("version"))?.to_owned(),
    };
    let keep = boolean(p.member("keep"))?;
    session.keep_plugin(&plugin, keep).map_err(|e| Failure::new(-32005, e))?;
    Ok(r#"{"accepted":true}"#.to_owned())
}

pub(super) fn remove_unused(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["remove"])?;
    let mut remove = Vec::new();
    if p.member("remove").is_some() {
        for v in array(p.member("remove"), 4096, 0)? {
            fields(v, &["format", "id", "version"])?;
            remove.push(PluginVersion {
                format: string(v.member("format"))?.to_owned(),
                id: string(v.member("id"))?.to_owned(),
                version: string(v.member("version"))?.to_owned(),
            });
        }
    }
    let done = session.remove_unused_plugins(&remove).map_err(|e| Failure::new(-32005, e))?;
    let mut out = Vec::new();
    for u in &done {
        let tail = if remove.is_empty() {
            String::new()
        } else {
            format!(r#","removed":{},"keptBy":{}"#, u.removed, kept_by_json(&u.kept_by))
        };
        out.push(format!(
            r#"{{"format":{},"id":{},"version":{},"name":{},"bytes":{}{tail}}}"#,
            quote(&u.format),
            quote(&u.id),
            quote(&u.version),
            quote(&u.name),
            u.bytes,
        ));
    }
    Ok(format!(r#"{{"plugins":{}}}"#, join(&out)))
}

pub(super) fn pruned_json(p: &Pruned) -> String {
    format!(r#"{{"removed":{},"keptBy":{}}}"#, p.removed, kept_by_json(&p.kept_by))
}

fn flag(p: &Value, key: &str) -> Result<bool> {
    p.member(key).map_or(Ok(false), |v| boolean(Some(v)))
}

pub(super) fn compatibility_report(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["open"])?;
    let report = session.compatibility_report(flag(p, "open")?).map_err(|e| Failure::new(-32005, e))?;
    let plugins: Vec<String> = report
        .plugins
        .iter()
        .map(|g| {
            let items: Vec<String> = g
                .items
                .iter()
                .map(|i| {
                    format!(
                        r#"{{"id":{},"name":{},"kind":{},"library":{},"readOnly":{},"open":{}}}"#,
                        quote(&i.id),
                        quote(&i.name),
                        quote(&i.kind),
                        or_null(&i.library),
                        i.read_only,
                        i.open
                    )
                })
                .collect();
            let libraries: Vec<String> = g
                .libraries
                .iter()
                .map(|l| format!(r#"{{"id":{},"name":{},"items":{},"using":{}}}"#, quote(&l.id), quote(&l.name), l.items, or_null(&l.using)))
                .collect();
            let nodes: Vec<String> = g.nodes.iter().map(u32::to_string).collect();
            let (to, from, changes) = g.to.as_ref().map_or(("", "", ""), |(v, c)| (v, &c.opens_state_from, &c.sound_changes));
            format!(
                r#"{{"format":{},"id":{},"version":{},"name":{},"status":{},"to":{},"opensStateFrom":{},"soundChanges":{},"automatic":{},"items":{},"libraries":{},"nodes":{}}}"#,
                quote(&g.plugin.format),
                quote(&g.plugin.id),
                quote(&g.plugin.version),
                quote(&g.name),
                quote(g.status),
                or_null(to),
                or_null(from),
                or_null(changes),
                or_null(&g.automatic),
                join(&items),
                join(&libraries),
                join(&nodes),
            )
        })
        .collect();
    let unreadable: Vec<String> = report.unreadable.iter().map(|s| quote(s)).collect();
    Ok(format!(r#"{{"plugins":{},"unreadable":{}}}"#, join(&plugins), join(&unreadable)))
}

pub(super) fn upgrade_items(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["format", "pluginId", "fromVersion", "toVersion", "dryRun", "scope", "items", "libraries", "revertLibraries", "prune"])?;
    let list = |key: &str| p.member(key).map_or(Ok(Vec::new()), |v| ids_of(Some(v)));
    let all_user = match p.member("scope").map(|v| string(Some(v))).transpose()? {
        Some("all-user") => true,
        Some("selected") | None => false,
        Some(_) => return Err(invalid("scope is all-user or selected")),
    };
    let asked = Upgrade {
        plugin: PluginVersion {
            format: p.member("format").map_or(Ok("clap"), |v| string(Some(v)))?.to_owned(),
            id: string(p.member("pluginId"))?.to_owned(),
            version: string(p.member("fromVersion"))?.to_owned(),
        },
        to: string(p.member("toVersion"))?.to_owned(),
        dry_run: flag(p, "dryRun")?,
        all_user,
        items: list("items")?,
        libraries: list("libraries")?,
        revert: list("revertLibraries")?,
        prune: flag(p, "prune")?,
    };
    if all_user && !asked.items.is_empty() {
        return Err(invalid("items go with the scope selected"));
    }
    let started = session.upgrade_items(asked).map_err(|e| map_error(e, true))?;
    let job = started.job.map_or_else(|| "null".to_owned(), |j| j.to_string());
    let pruned = started.pruned.as_ref().map_or_else(|| "null".to_owned(), pruned_json);
    Ok(format!(r#"{{"job":{job},"items":{},"pruned":{pruned}}}"#, started.items))
}
