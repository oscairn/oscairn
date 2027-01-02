// SPDX-License-Identifier: AGPL-3.0-or-later
//! library.install, packages.list, packages.install, packages.addPart and packages.job,
//! matching core/control/src/json_rpc.cpp.

use super::packages_read::{parts_json, withdrawn_json};
use super::packages_uninstall::signer_json;
use super::{array, boolean, fields, integer, invalid, join, string, Failure, Result, PERMISSION_NAMES};
use crate::json::{quote, Value};
use crate::files::repository::plugin_token;
use crate::session::{AppConsent, FindItemError, InstallError, ItemDependency, Lookup, ModelsFor, PackageJobError, Session, Signer, WantedPlugin, MAX_WANTED};
use std::collections::BTreeMap;

fn strings_of(v: &Value, name: &str) -> Result<Option<Vec<String>>> {
    let Some(o) = v.member(name) else { return Ok(None) };
    let mut out = Vec::new();
    for t in array(Some(o), 4096, 0)? {
        out.push(string(Some(t))?.to_owned());
    }
    Ok(Some(out))
}

fn code_json(list: &[Signer]) -> String {
    let out: Vec<String> = list.iter().map(signer_json).collect();
    join(&out)
}

/// `grantOf` (`json_rpc.cpp`): what the person confirmed in the install prompt, by app ID:
/// `{version, key, permissions}`.
pub(super) fn grant_of(p: &Value) -> Result<BTreeMap<String, AppConsent>> {
    let mut out = BTreeMap::new();
    let Some(g) = p.member("grant") else { return Ok(out) };
    let Value::Object(entries) = g else {
        return Err(invalid("grant is an object of {version, key, permissions} by app ID"));
    };
    if entries.len() > 64 {
        return Err(invalid("grant names at most 64 apps"));
    }
    for (app_id, value) in entries {
        fields(value, &["version", "key", "permissions"])?;
        let version = string(value.member("version"))?.to_owned();
        let key = string(value.member("key"))?.to_owned();
        let mut permissions = Vec::new();
        for x in array(value.member("permissions"), 16, 0)? {
            let name = string(Some(x))?;
            if !PERMISSION_NAMES.contains(&name) {
                return Err(Failure::new(-32602, format!("grant names an unknown permission: {name}")));
            }
            permissions.push(name.to_owned());
        }
        out.insert(app_id.clone(), AppConsent { version, key, permissions });
    }
    Ok(out)
}

pub(super) fn models_for_json(mf: Option<&ModelsFor>) -> String {
    match mf {
        Some(mf) => format!(
            r#","modelsFor":{{"id":{},"version":{},"installed":{},"warning":{},"repository":{},"repositoryName":{}}}"#,
            quote(&mf.id),
            quote(&mf.version),
            if mf.installed { "true" } else { "false" },
            quote(&mf.warning),
            quote(&mf.repository),
            quote(&mf.repository_name),
        ),
        None => String::new(),
    }
}

/// RFC 0052's missingItems: each `{type, id, sha256}` (json_rpc.cpp's itemRefsJson).
pub(super) fn item_refs_json(list: &[ItemDependency]) -> String {
    let out: Vec<String> = list
        .iter()
        .map(|r| format!(r#"{{"type":{},"id":{},"sha256":{}}}"#, quote(&r.kind), quote(&r.id), quote(&r.sha256)))
        .collect();
    join(&out)
}

pub(super) fn library_install(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["file", "asLibrary", "items", "acceptUnsignedCode", "optional", "grant", "programs", "exactVersions"])?;
    let file = string(p.member("file"))?;
    let mut chosen = Vec::new();
    if let Some(items) = p.member("items") {
        for t in array(Some(items), 65536, 0)? {
            chosen.push(string(Some(t))?.to_owned());
        }
    }
    let grant = grant_of(p)?;
    let as_library = p.member("asLibrary").is_some() && boolean(p.member("asLibrary"))?;
    let accept_unsigned = p.member("acceptUnsignedCode").is_some() && boolean(p.member("acceptUnsignedCode"))?;
    let exact_versions = p.member("exactVersions").is_some() && boolean(p.member("exactVersions"))?;
    let optional = strings_of(p, "optional")?;
    let programs = strings_of(p, "programs")?;
    session.confirm_apps(grant);
    // A whole archive that needs packages this device lacks: a job, as the control thread waits for no download (#892).
    if chosen.is_empty() && programs.is_none() {
        let started = session.install_archive_with_needs(file, as_library, accept_unsigned, optional.as_deref(), exact_versions).transpose();
        if let Some(started) = started {
            session.confirm_apps(BTreeMap::new());
            return map_job_result(started);
        }
    }
    let result = session.install_archive_choice_exact(file, as_library, &chosen, programs.as_deref(), accept_unsigned, optional.as_deref(), exact_versions);
    session.confirm_apps(BTreeMap::new());
    match result {
        Ok(r) => {
            let notes: Vec<String> = r.notes.iter().map(|n| quote(n)).collect();
            let mf = models_for_json(r.models_for.as_ref());
            Ok(format!(
                r#"{{"added":{},"skipped":{},"notes":{},"code":{},"missingItems":{}{mf}}}"#,
                r.added,
                r.skipped,
                join(&notes),
                code_json(&r.code),
                item_refs_json(&r.missing_items)
            ))
        }
        Err(InstallError::CodeRefused(e)) => Err(Failure::with_data(
            -32005,
            e.message,
            format!(r#"{{"reason":{},"code":{}}}"#, quote(&e.reason), code_json(&e.code)),
        )),
        Err(InstallError::Invalid(m)) => Err(Failure::new(-32602, m)),
        Err(InstallError::Failed(m)) => Err(Failure::new(-32005, m)),
    }
}

fn map_job_result(result: std::result::Result<u64, PackageJobError>) -> Result<String> {
    match result {
        Ok(job) => Ok(format!(r#"{{"job":{job}}}"#)),
        Err(PackageJobError::Invalid(m)) => Err(Failure::new(-32602, m)),
        Err(PackageJobError::Busy(m)) => Err(Failure::with_data(-32007, m, r#"{"reason":"busy"}"#)),
        Err(PackageJobError::Failed(m)) => Err(Failure::new(-32005, m)),
    }
}

pub(super) fn packages_list(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["source"])?;
    let source = string(p.member("source"))?;
    session.confirm_apps(BTreeMap::new());
    let result = session.list_repository(source);
    session.confirm_apps(BTreeMap::new());
    map_job_result(result)
}

pub(super) fn packages_find_item(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["type", "sha256", "id"])?;
    let item_type = string(p.member("type"))?;
    let sha256 = string(p.member("sha256"))?;
    let id = match p.member("id") {
        Some(v) => string(Some(v))?,
        None => "",
    };
    let matches = session.find_item(item_type, sha256, id).map_err(|e| match e {
        FindItemError::Invalid(message) => invalid(&message),
        FindItemError::Failed(message) => Failure::new(-32005, message),
    })?;
    let out: Vec<String> = matches
        .iter()
        .map(|x| {
            format!(
                r#"{{"repository":{},"package":{},"release":{},"part":{},"id":{},"sha256":{},"exact":{}}}"#,
                quote(&x.repository),
                quote(&x.package),
                quote(&x.release),
                quote(&x.part),
                quote(&x.id),
                quote(&x.sha256),
                x.exact
            )
        })
        .collect();
    Ok(format!("{{\"matches\":{}}}", join(&out)))
}

/// A list of plugin versions `{format, id, version, sha256}`, the digest optional unless `digests`.
fn plugins_of(v: &Value, digests: bool) -> Result<Vec<WantedPlugin>> {
    let mut out = Vec::new();
    for x in array(Some(v), MAX_WANTED, 0)? {
        fields(x, &["format", "id", "version", "sha256"])?;
        let one = |name: &str| string(x.member(name)).map(str::to_owned);
        let sha256 = if digests || x.member("sha256").is_some() { one("sha256")? } else { String::new() };
        let w = WantedPlugin { format: one("format")?, id: one("id")?, version: one("version")?, sha256 };
        let digest = w.sha256.len() == 64 && w.sha256.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        if !matches!(w.format.as_str(), "clap" | "lv2") || !plugin_token(&w.id) || !plugin_token(&w.version) || !(digest || (w.sha256.is_empty() && !digests)) {
            return Err(invalid("a plugin is {format: clap or lv2, id, version, sha256}, its sha256 64 lowercase hex digits"));
        }
        out.push(w);
    }
    Ok(out)
}

pub(super) fn packages_lookup(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["plugins", "refresh"])?;
    let plugins = p.member("plugins").map(|v| plugins_of(v, false)).transpose()?;
    let refresh = p.member("refresh").is_some() && boolean(p.member("refresh"))?;
    map_job_result(session.lookup_plugins(plugins, refresh))
}

fn lookup_json(l: &Lookup) -> String {
    let plugins: Vec<String> = l
        .plugins
        .iter()
        .map(|f| {
            let candidates: Vec<String> = f
                .candidates
                .iter()
                .map(|c| {
                    format!(
                        r#"{{"repository":{},"repositoryName":{},"package":{},"version":{},"yanked":{},"publisher":{},"publisherKey":{},"size":{},"installed":{},"checked":{}}}"#,
                        quote(&c.repository),
                        quote(&c.repository_name),
                        quote(&c.package),
                        quote(&c.version),
                        quote(&c.yanked),
                        quote(&c.publisher),
                        quote(&c.publisher_key),
                        c.size,
                        c.installed,
                        quote(c.checked)
                    )
                })
                .collect();
            format!(
                r#"{{"format":{},"id":{},"version":{},"sha256":{},"status":{},"reason":{},"detail":{},"candidates":{}}}"#,
                quote(&f.plugin.format),
                quote(&f.plugin.id),
                quote(&f.plugin.version),
                quote(&f.plugin.sha256),
                quote(f.status),
                quote(f.reason),
                quote(&f.detail),
                join(&candidates)
            )
        })
        .collect();
    let repositories: Vec<String> = l
        .repositories
        .iter()
        .map(|r| format!(r#"{{"address":{},"name":{},"read":{},"serial":{},"error":{}}}"#, quote(&r.address), quote(&r.name), r.read, r.serial, quote(&r.error)))
        .collect();
    format!(r#","lookup":{{"plugins":{},"repositories":{}}}"#, join(&plugins), join(&repositories))
}

pub(super) fn packages_install(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["source", "id", "version", "acceptUnsignedCode", "replace", "optional", "grant", "locked"])?;
    let source = string(p.member("source"))?;
    let grant = grant_of(p)?;
    let id = string(p.member("id"))?;
    let version = match p.member("version") {
        Some(v) => string(Some(v))?,
        None => "",
    };
    let accept_unsigned = p.member("acceptUnsignedCode").is_some() && boolean(p.member("acceptUnsignedCode"))?;
    let replace = p.member("replace").is_some() && boolean(p.member("replace"))?;
    let optional = strings_of(p, "optional")?;
    let locked = match p.member("locked") {
        Some(v) => plugins_of(v, true)?,
        None => Vec::new(),
    };
    session.confirm_apps(grant);
    let result = session.install_from_repository(source, id, version, accept_unsigned, replace, optional.as_deref(), &locked);
    session.confirm_apps(BTreeMap::new());
    map_job_result(result)
}

pub(super) fn packages_add_part(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["id", "part", "grant"])?;
    let id = string(p.member("id"))?;
    let part = string(p.member("part"))?;
    let grant = grant_of(p)?;
    session.confirm_apps(grant);
    let result = session.add_package_part(id, part);
    session.confirm_apps(BTreeMap::new());
    map_job_result(result)
}

pub(super) fn packages_job(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["job"])?;
    let id = u64::from(integer(p.member("job"), u32::MAX)?);
    let j = session.package_job(id).map_err(|m| Failure::new(-32602, m))?;
    let packages: Vec<String> = j
        .packages
        .iter()
        .map(|x| {
            let tags: Vec<String> = x.tags.iter().map(|t| quote(t)).collect();
            let versions: Vec<String> = x
                .versions
                .iter()
                .map(|v| {
                    let types: Vec<String> = v.types.iter().map(|(kind, n)| format!("{}:{n}", quote(kind))).collect();
                    let needs: Vec<String> = v
                        .dependencies
                        .iter()
                        .map(|(id, least)| format!(r#"{{"id":{},"version":{}}}"#, quote(id), quote(least)))
                        .collect();
                    let exports: Vec<String> = v
                        .exports
                        .iter()
                        .map(|(platform, address)| format!(r#"{{"platform":{},"address":{}}}"#, quote(platform), quote(address)))
                        .collect();
                    let parts = if v.parts.is_empty() { String::new() } else { format!(r#","parts":{}"#, parts_json(&v.parts)) };
                    let mf = models_for_json(v.models_for.as_ref());
                    format!(
                        r#"{{"version":{},"channel":{},"yanked":{},"incompatible":{},"sha256":{},"size":{},"installed":{},"types":{{{}}},"dependencies":{},"withdrawn":{},"exports":{}{parts}{mf}}}"#,
                        quote(&v.version),
                        quote(&v.channel),
                        quote(&v.yanked),
                        quote(&v.incompatible),
                        quote(&v.sha256),
                        v.size,
                        v.installed,
                        types.join(","),
                        join(&needs),
                        withdrawn_json(&v.withdrawn),
                        join(&exports),
                    )
                })
                .collect();
            format!(
                r#"{{"id":{},"name":{},"summary":{},"license":{},"publisher":{},"publisherKey":{},"tags":{},"versions":{}}}"#,
                quote(&x.id),
                quote(&x.name),
                quote(&x.summary),
                quote(&x.license),
                quote(&x.publisher),
                quote(&x.publisher_key),
                join(&tags),
                join(&versions),
            )
        })
        .collect();
    let notes: Vec<String> = j.installed.notes.iter().map(|n| quote(n)).collect();
    let dependencies: Vec<String> = j
        .installed
        .dependencies
        .iter()
        .map(|(id, version)| format!(r#"{{"id":{},"version":{}}}"#, quote(id), quote(version)))
        .collect();
    let mf = models_for_json(j.installed.models_for.as_ref());
    let missing = if j.installed.missing_items.is_empty() { String::new() } else { format!(r#","missingItems":{}"#, item_refs_json(&j.installed.missing_items)) };
    let progress = j.progress.map_or_else(String::new, |(here, total)| format!(r#","progress":{{"downloaded":{here},"total":{total}}}"#));
    // An install's steps (#986), none for a listing or a lookup.
    let plan = if j.steps.is_empty() {
        String::new()
    } else {
        let steps: Vec<String> = j
            .steps
            .iter()
            .map(|s| {
                format!(
                    r#"{{"kind":{},"id":{},"label":{},"version":{},"detail":{},"totalBytes":{},"doneBytes":{},"state":{}}}"#,
                    quote(&s.kind),
                    quote(&s.id),
                    quote(&s.label),
                    quote(&s.version),
                    quote(&s.detail),
                    s.total_bytes,
                    s.done_bytes,
                    quote(&s.state),
                )
            })
            .collect();
        format!(
            r#","title":{},"steps":{},"currentStep":{},"totalSteps":{},"percent":{},"audioPaused":{}"#,
            quote(&j.title),
            join(&steps),
            j.current_step,
            j.total_steps,
            j.percent,
            j.audio_paused,
        )
    };
    Ok(format!(
        r#"{{"job":{},"state":{},"error":{},"reason":{},"repository":{},"name":{},"claimedName":{},"rootKey":{},"serial":{},"packages":{},"package":{},"version":{},"installed":{{"added":{},"skipped":{},"notes":{},"code":{},"dependencies":{}{missing}{mf}}}{progress}{plan}{}}}"#,
        j.id,
        quote(&j.state),
        quote(&j.error),
        quote(&j.reason),
        quote(&j.repository),
        quote(&j.name),
        quote(&j.claimed_name),
        quote(&j.root_key),
        j.serial,
        join(&packages),
        quote(&j.package),
        quote(&j.version),
        j.installed.added,
        j.installed.skipped,
        join(&notes),
        code_json(&j.installed.code),
        join(&dependencies),
        j.lookup.as_ref().map(lookup_json).unwrap_or_default(),
    ))
}

/// Stops an install the user canceled (RFC 0050): `packages.job` then says `failed`, `reason` `canceled`.
pub(super) fn packages_cancel(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["job"])?;
    let id = u64::from(integer(p.member("job"), u32::MAX)?);
    session.cancel_package_job(id).map_err(|m| Failure::new(-32602, m))?;
    Ok(r#"{"accepted":true}"#.to_owned())
}
