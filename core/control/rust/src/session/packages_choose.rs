// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0006, "Choosing what to import": the chosen items of a package with what each needs, and nothing that only the
//! items left out need. The package is cut down before it is staged, so what is not chosen is never judged or installed.

use super::export::assets_of;
use super::packages_read::{open_library, read_bounded};
use super::packages_uninstall::refuse;
use super::performance::saved_item_dependencies;
use crate::files::{info, item_types, setlist};
use crate::json::{self, Value};
use oscairn_package::manifest::{Item, Kind};
use oscairn_package::read::{Package as Package4, PartState};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const MAX_DOCUMENT_BYTES: u64 = 4 * 1024 * 1024;
const NAMED_IN_NOTE: usize = 8;

pub(super) struct Choice {
    /// The chosen items and those they need, in the package's order.
    pub(super) items: Vec<String>,
    /// The optional parts that hold them, with those asked for by name.
    pub(super) optional: Vec<String>,
    /// What came along unasked; empty for nothing.
    pub(super) note: String,
}

struct Found<'a> {
    item: &'a Item,
    root: PathBuf,
}

fn text(v: Option<&Value>) -> &str {
    match v {
        Some(Value::String(s)) => s,
        _ => "",
    }
}

fn list(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// Cuts `pkg`, unpacked with every optional part its file holds, down to `chosen` items and `programs` (plugin and app
/// IDs), with what they need.
pub(super) fn choose(pkg: &mut Package4, chosen: &[String], programs: &[String], optional: &[String]) -> Result<Choice, String> {
    let types = open_library()?.types;
    let found: Vec<Found> = pkg
        .manifest
        .parts
        .iter()
        .zip(&pkg.parts)
        .filter_map(|(part, state)| match state {
            PartState::Read { root, .. } if part.kind == Kind::Library => Some((part, root)),
            _ => None,
        })
        .flat_map(|(part, root)| part.items.iter().map(|item| Found { item, root: root.join(&item.path) }))
        .collect();
    let mut by_id: BTreeMap<&str, Vec<&Found>> = BTreeMap::new();
    for f in &found {
        by_id.entry(&f.item.id).or_default().push(f);
    }
    let of_kind = |kind: &str, id: &str| by_id.get(id).is_some_and(|l| l.iter().any(|f| f.item.kind == kind));

    let asked: BTreeSet<&str> = chosen.iter().map(String::as_str).collect();
    for id in &asked {
        if !by_id.contains_key(id) {
            return Err(refuse(format!("no item {id} in that package")));
        }
    }
    for id in programs {
        if !pkg.manifest.plugins.iter().any(|q| &q.id == id) && !pkg.manifest.parts.iter().any(|q| q.kind == Kind::App && &q.id == id) {
            return Err(refuse(format!("no plugin or app {id} in that package")));
        }
    }

    let mut wanted: BTreeSet<String> = chosen.iter().cloned().collect();
    let mut plugins: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut assets: BTreeSet<String> = BTreeSet::new();
    // The model items by their content, read once and only when something names one.
    let mut hashes: Option<Vec<(String, String, String)>> = None;
    let mut next: Vec<String> = chosen.to_vec();
    while let Some(id) = next.pop() {
        let mut needs: BTreeSet<String> = BTreeSet::new();
        for f in by_id.get(id.as_str()).into_iter().flatten() {
            let kind = f.item.kind.as_str();
            let Some(t) = item_types::item_type(&types, kind).filter(|_| matches!(kind, "setlist" | "performance" | "sound")) else { continue };
            let file = f.root.join(&t.document);
            let bytes = read_bounded(&file, MAX_DOCUMENT_BYTES).map_err(|e| refuse(format!("{}: {e}", f.item.path)))?;
            if kind == "setlist" {
                let held = setlist::read_setlist(&bytes, &types).map_err(|e| refuse(format!("the setlist {} cannot be read: {e}", f.item.path)))?;
                needs.extend(setlist::setlist_performances(&held).into_iter().filter(|id| of_kind("performance", id)));
                continue;
            }
            let doc = json::parse(&bytes).ok_or_else(|| refuse(format!("invalid JSON in {}", f.item.path)))?;
            for part in list(doc.member("parts")) {
                let sound = text(part.member("from").and_then(|x| x.member("sound")));
                if of_kind("sound", sound) {
                    needs.insert(sound.to_owned());
                }
            }
            for node in list(doc.member("nodes")) {
                if let Some(p) = node.member("plugin") {
                    plugins.insert((text(p.member("format")).to_owned(), text(p.member("id")).to_owned(), text(p.member("version")).to_owned()));
                }
            }
            assets.extend(assets_of(&file).map_err(|e| refuse(format!("{}: {e}", f.item.path)))?.into_iter().map(|a| a.library));
            for d in saved_item_dependencies(&doc).map_err(|e| refuse(format!("{}: {e}", f.item.path)))? {
                // The load rule's order (RFC 0052): its content under any ID, else its ID.
                let by_content = hashes.get_or_insert_with(|| {
                    found
                        .iter()
                        .filter(|f| f.item.kind.contains('.'))
                        .filter_map(|f| {
                            let file = match item_types::item_type(&types, &f.item.kind) {
                                Some(t) if t.indexed() => f.root.join(&t.document),
                                _ => info::dormant_document(&f.root, &f.item.id)?,
                            };
                            Some((f.item.kind.clone(), info::managed_content_hash_file(&file).ok()?, f.item.id.clone()))
                        })
                        .collect()
                });
                match by_content.iter().find(|(kind, hash, _)| *kind == d.kind && *hash == d.sha256) {
                    Some(x) => needs.insert(x.2.clone()),
                    None => of_kind(&d.kind, &d.id) && needs.insert(d.id),
                };
            }
        }
        for id in needs {
            if wanted.insert(id.clone()) {
                next.push(id);
            }
        }
    }

    // A plugin's exact version, or every version of it here when that one is not.
    let mut used: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (format, id, version) in &plugins {
        let here: Vec<_> = pkg.manifest.plugins.iter().filter(|q| &q.format == format && &q.id == id).collect();
        let exact = here.iter().any(|q| &q.version == version);
        used.extend(here.iter().filter(|q| !exact || &q.version == version).map(|q| (q.format.clone(), q.id.clone(), q.version.clone())));
    }
    used.extend(pkg.manifest.plugins.iter().filter(|q| programs.contains(&q.id)).map(|q| (q.format.clone(), q.id.clone(), q.version.clone())));

    let mut came = BTreeSet::new();
    let mut items = Vec::new();
    let mut listed = BTreeSet::new();
    for f in &found {
        if wanted.contains(&f.item.id) && listed.insert(f.item.id.as_str()) {
            items.push(f.item.id.clone());
            if !asked.contains(f.item.id.as_str()) {
                came.insert(f.item.name.clone());
            }
        }
    }

    // A part is the unit: one that holds a used build comes whole.
    let uses = |b: &oscairn_package::manifest::Build| used.contains(&(b.format.clone(), b.id.clone(), b.version.clone()));
    let mut kept_builds: BTreeSet<(String, String, String)> = used.clone();
    for part in pkg.manifest.parts.iter().filter(|q| q.builds.iter().any(uses)) {
        kept_builds.extend(part.builds.iter().map(|b| (b.format.clone(), b.id.clone(), b.version.clone())));
    }
    pkg.manifest.plugins.retain(|q| kept_builds.contains(&(q.format.clone(), q.id.clone(), q.version.clone())));
    for q in &pkg.manifest.plugins {
        assets.extend(q.assets.iter().map(|a| a.id.clone()));
        if !programs.contains(&q.id) {
            came.insert(q.name.clone());
        }
    }

    let parts = std::mem::take(&mut pkg.manifest.parts);
    let states = std::mem::take(&mut pkg.parts);
    let required: BTreeSet<String> = parts.iter().filter(|q| q.kind == Kind::Library && !q.optional).flat_map(|q| q.items.iter().map(|i| i.id.clone())).collect();
    let mut picked = Vec::new();
    for (part, state) in parts.into_iter().zip(states) {
        let keep = match part.kind {
            // An optional part only for what no required one holds, unless it was asked for by name.
            Kind::Library => part.items.iter().any(|i| wanted.contains(&i.id) && (!part.optional || !required.contains(&i.id) || optional.contains(&part.id))),
            Kind::Build => part.builds.iter().any(uses),
            Kind::App => programs.contains(&part.id),
            Kind::Assets => assets.contains(&part.id) || (part.optional && optional.contains(&part.id)),
            _ => true,
        };
        if keep {
            if part.optional {
                picked.push(part.id.clone());
            }
            pkg.manifest.parts.push(part);
            pkg.parts.push(state);
        }
    }

    let mut note = String::new();
    if !came.is_empty() {
        let names: Vec<&str> = came.iter().take(NAMED_IN_NOTE).map(String::as_str).collect();
        note = format!("What you chose needs these, so they came too: {}", names.join(", "));
        if came.len() > NAMED_IN_NOTE {
            note.push_str(&format!(" and {} more", came.len() - NAMED_IN_NOTE));
        }
    }
    Ok(Choice { items, optional: picked, note })
}
