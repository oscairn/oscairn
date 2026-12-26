// SPDX-License-Identifier: AGPL-3.0-or-later
//! `versions.*` JSON-RPC handlers (`core/control/src/json_rpc.cpp`, RFC 0043):
//! `versions.plan`, `versions.move`, `versions.job`, `versions.moves`, `versions.undo`,
//! and `versions.forget`.

use super::{array, boolean, encode, fields, integer, invalid, join, string, Failure, Result};
use crate::files::versions::PluginVersion;
use crate::json::{quote, Value};
use crate::session::{Session, VersionError, VersionScope};

const MAX_ITEMS: usize = 10_000;

pub(super) fn map_error(err: VersionError, is_move: bool) -> Failure {
    match err {
        VersionError::Invalid(m) => Failure::new(-32602, m),
        VersionError::Busy(m) => Failure::with_data(-32007, m, r#"{"reason":"busy"}"#),
        VersionError::Failed(m) => {
            if is_move && m.starts_with("Stop the transport") {
                Failure::with_data(-32005, m, r#"{"reason":"playing"}"#)
            } else {
                Failure::new(-32005, m)
            }
        }
    }
}

pub(super) fn ids_of(v: Option<&Value>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for item in array(v, MAX_ITEMS, 0)? {
        out.push(string(Some(item))?.to_owned());
    }
    Ok(out)
}

fn opt_f64(v: Option<f64>) -> String {
    v.map_or_else(|| "null".to_owned(), encode)
}

fn opt_string(v: Option<&String>) -> String {
    v.map_or_else(|| "null".to_owned(), |s| quote(s))
}

pub(super) fn dispatch(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    match method {
        "parts.useVersion" => {
            fields(p, &["plugin", "to", "nodes", "withoutClaim"])?;
            let plugin = p.member("plugin").ok_or_else(|| invalid("Expected named parameters"))?;
            fields(plugin, &["format", "id", "version"])?;
            let from = PluginVersion {
                format: string(plugin.member("format"))?.to_owned(),
                id: string(plugin.member("id"))?.to_owned(),
                version: string(plugin.member("version"))?.to_owned(),
            };
            let to = string(p.member("to"))?.to_owned();
            let mut nodes = Vec::new();
            if let Some(list) = p.member("nodes") {
                for value in array(Some(list), 256, 0)? {
                    nodes.push(super::node(session, Some(value))?);
                }
            }
            let without_claim = p.member("withoutClaim").is_some() && boolean(p.member("withoutClaim"))?;
            let used = session.use_version(from, to, nodes, without_claim).map_err(|e| match e {
                VersionError::Invalid(m) => Failure::new(-32602, m),
                VersionError::Busy(m) | VersionError::Failed(m) => Failure::new(-32005, m),
            })?;
            let changes: Vec<String> = used
                .changes
                .iter()
                .map(|x| {
                    format!(
                        r#"{{"node":{},"param":{},"name":{},"before":{},"after":{}}}"#,
                        quote(&x.node),
                        x.param,
                        quote(&x.name),
                        opt_f64(x.before),
                        opt_f64(x.after)
                    )
                })
                .collect();
            Ok(format!(r#"{{"revision":{},"changes":[{}]}}"#, used.revision, changes.join(",")))
        }
        "versions.plan" | "versions.move" => {
            let is_move = method == "versions.move";
            if is_move {
                fields(p, &["plugin", "to", "items", "withoutClaim"])?;
            } else {
                fields(p, &["plugin", "to", "scope"])?;
            }
            let plugin = p.member("plugin").ok_or_else(|| invalid("Expected named parameters"))?;
            fields(plugin, &["format", "id", "version"])?;
            let from = PluginVersion {
                format: string(plugin.member("format"))?.to_owned(),
                id: string(plugin.member("id"))?.to_owned(),
                version: string(plugin.member("version"))?.to_owned(),
            };
            let to = string(p.member("to"))?.to_owned();
            let job = if is_move {
                let items = ids_of(p.member("items"))?;
                let without_claim = p.member("withoutClaim").is_some() && boolean(p.member("withoutClaim"))?;
                session.move_versions(from, to, items, without_claim)
            } else {
                let s = p.member("scope").ok_or_else(|| invalid("Expected named parameters"))?;
                fields(s, &["items", "library", "setlist", "all"])?;
                let mut scope = VersionScope::default();
                if s.member("items").is_some() {
                    scope.items = ids_of(s.member("items"))?;
                }
                if s.member("library").is_some() {
                    scope.library = string(s.member("library"))?.to_owned();
                }
                if s.member("setlist").is_some() {
                    scope.setlist = string(s.member("setlist"))?.to_owned();
                }
                scope.all = s.member("all").is_some() && boolean(s.member("all"))?;
                session.plan_version_move(from, to, scope)
            }
            .map_err(|e| map_error(e, is_move))?;
            Ok(format!(r#"{{"job":{job}}}"#))
        }
        "versions.job" => {
            fields(p, &["job"])?;
            let id = u64::from(integer(p.member("job"), u32::MAX)?);
            let j = session.version_job(id).map_err(|e| map_error(e, false))?;
            let items: Vec<String> = j
                .items
                .iter()
                .map(|i| {
                    let changes: Vec<String> = i
                        .changes
                        .iter()
                        .map(|x| {
                            format!(
                                r#"{{"node":{},"param":{},"name":{},"before":{},"after":{}}}"#,
                                quote(&x.node),
                                x.param,
                                quote(&x.name),
                                opt_f64(x.before),
                                opt_f64(x.after)
                            )
                        })
                        .collect();
                    let models: Vec<String> = i
                        .models
                        .iter()
                        .map(|x| {
                            format!(
                                r#"{{"node":{},"picker":{},"type":{},"id":{},"before":{},"after":{}}}"#,
                                quote(&x.node),
                                quote(&x.picker),
                                quote(&x.type_),
                                quote(&x.id),
                                opt_string(x.before.as_ref()),
                                opt_string(x.after.as_ref())
                            )
                        })
                        .collect();
                    format!(
                        r#"{{"id":{},"name":{},"kind":{},"status":{},"locked":{},"nodes":{},"changes":{},"models":{},"reason":{}}}"#,
                        quote(&i.id),
                        quote(&i.name),
                        quote(&i.kind),
                        quote(&i.status),
                        if i.locked { "true" } else { "false" },
                        i.nodes,
                        join(&changes),
                        join(&models),
                        quote(&i.reason)
                    )
                })
                .collect();
            let claim = j.claim.as_ref().map_or_else(
                || "null".to_owned(),
                |c| {
                    let sound_changes = if c.sound_changes.is_empty() { "null".to_owned() } else { quote(&c.sound_changes) };
                    format!(
                        r#"{{"opensStateFrom":{},"soundChanges":{sound_changes},"key":{},"checked":false}}"#,
                        quote(&c.opens_state_from),
                        quote(&c.key)
                    )
                },
            );
            let move_id = if j.move_id.is_empty() { "null".to_owned() } else { quote(&j.move_id) };
            let pruned = j.pruned.as_ref().map_or_else(String::new, |p| format!(r#","pruned":{}"#, super::plugins::pruned_json(p)));
            Ok(format!(
                r#"{{"state":{},"error":{},"checked":{},"total":{},"items":{},"claim":{claim},"move":{move_id}{pruned}}}"#,
                quote(&j.state),
                quote(&j.error),
                j.checked,
                j.total,
                join(&items)
            ))
        }
        "versions.moves" => {
            fields(p, &[])?;
            let out: Vec<String> = session
                .version_moves()
                .into_iter()
                .map(|m| {
                    let ids: Vec<String> = m.items.iter().map(|i| quote(i)).collect();
                    format!(
                        r#"{{"move":{},"date":{},"plugin":{{"format":{},"id":{},"version":{}}},"to":{},"items":{},"undoable":{}}}"#,
                        quote(&m.move_id),
                        quote(&m.date),
                        quote(&m.plugin.format),
                        quote(&m.plugin.id),
                        quote(&m.plugin.version),
                        quote(&m.to),
                        join(&ids),
                        if m.undoable { "true" } else { "false" }
                    )
                })
                .collect();
            Ok(format!(r#"{{"moves":{}}}"#, join(&out)))
        }
        "versions.undo" | "versions.forget" => {
            fields(p, &["move"])?;
            let move_id = string(p.member("move"))?;
            if method == "versions.forget" {
                session.forget_version_move(move_id).map_err(|e| map_error(e, false))?;
                return Ok(r#"{"accepted":true}"#.to_owned());
            }
            let undone = session.undo_version_move(move_id).map_err(|e| map_error(e, false))?;
            let out: Vec<String> =
                undone.iter().map(|u| format!(r#"{{"id":{},"savedSince":{}}}"#, quote(&u.id), if u.saved_since { "true" } else { "false" })).collect();
            Ok(format!(r#"{{"items":{}}}"#, join(&out)))
        }
        _ => Err(Failure::new(-32601, "Method not found")),
    }
}
