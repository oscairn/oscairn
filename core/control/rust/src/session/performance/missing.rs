// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a saved Performance uses that is not here, by ID and version, for a DAW's project to name and an app to find
//! (RFC 0047, #300). The load says the same in words for a person, and decides alone what opens.
use super::load::{array, boolean, field, read_document, text};
use super::{assets_root, item_dependency, missing_items_of, saved_item_dependencies};
use crate::json::Value;
use crate::session::packages_read::asset_library_root;
use crate::session::Session;
use std::collections::BTreeMap;
use std::path::Path;

/// A plugin, sample library, sample or model item a Performance uses that is not here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Missing {
    /// "plugin", "library" (of samples), "sample" or "waveform" (by its content's ID), or a model item's type.
    pub kind: String,
    pub id: String,
    /// A plugin's as saved. A library's is not in the document; the DAW plugin saves it beside. Else empty.
    pub version: String,
    /// Empty: the document has none.
    pub name: String,
    pub reason: String,
}

fn assets(node: &Value) -> Result<&[Value], String> {
    node.member("assets").map_or(Ok(&[]), |a| array(a, 65536))
}

impl Session {
    /// The sample libraries a saved Performance uses, each with the version installed here; those that are packages.
    pub fn library_versions(&self, directory: &str) -> Result<BTreeMap<String, String>, String> {
        let (doc, root, mut out) = (read_document(Path::new(directory))?, assets_root()?, BTreeMap::new());
        for node in array(field(&doc, "nodes")?, 256)? {
            for asset in assets(node)? {
                let id = text(asset.member("library"))?;
                if out.contains_key(id) {
                    continue;
                }
                if let Some(version) = asset_library_root(&root, id).as_deref().and_then(Path::file_name) {
                    out.insert(id.to_owned(), version.to_string_lossy().into_owned());
                }
            }
        }
        Ok(out)
    }

    /// What the Performance in `directory` uses that is not here, each once. `open`: it is the one just loaded, so its plugins
    /// say themselves why they do not play; else only whether a build is installed is looked at, not its version.
    pub fn missing_in(&mut self, directory: &str, open: bool) -> Result<Vec<Missing>, String> {
        let doc = read_document(Path::new(directory))?;
        let failed: BTreeMap<String, String> = if open { self.session_status().failures.into_iter().map(|f| (f.name, f.reason)).collect() } else { BTreeMap::new() };
        let mut libraries = BTreeMap::new();
        for l in doc.member("libraries").map_or(Ok(&[][..]), |l| array(l, 4096))? {
            libraries.insert(text(l.member("id"))?, text(l.member("name"))?);
        }
        let mut out: BTreeMap<(String, String, String), (Missing, usize)> = BTreeMap::new();
        let mut add = |m: Missing| out.entry((m.kind.clone(), m.id.clone(), m.version.clone())).or_insert((m, 0)).1 += 1;
        for node in array(field(&doc, "nodes")?, 256)? {
            let (name, plugin) = (text(node.member("name"))?, field(node, "plugin")?);
            let of = |k: &str| text(plugin.member(k));
            let reason = if open { failed.get(name).cloned() } else { self.no_build(of("format")?, of("id")?, of("version")?, of("pathHint")?, directory) };
            if let Some(reason) = reason {
                add(Missing { kind: "plugin".into(), id: of("id")?.to_owned(), version: of("version")?.to_owned(), name: name.to_owned(), reason });
            }
            for asset in assets(node)? {
                let (library, path, sha256) = (text(asset.member("library"))?, text(asset.member("path"))?, text(asset.member("sha256"))?);
                let optional = asset.member("optional").is_some() && boolean(field(asset, "optional")?)?;
                if item_dependency(library, path, sha256, optional)?.is_some() {
                    continue; // below
                }
                let Err(reason) = self.resolve_asset(library, path, sha256) else { continue };
                let content = path.split_once(':').filter(|(kind, _)| library.is_empty() && matches!(*kind, "sample" | "waveform"));
                let (kind, id) = content.unwrap_or(("library", library));
                let name = libraries.get(library).copied().unwrap_or_default().to_owned();
                add(Missing { kind: kind.into(), id: id.into(), name, reason, ..Missing::default() });
            }
        }
        let wanted = saved_item_dependencies(&doc)?;
        if !wanted.is_empty() {
            let lib = self.library()?;
            for d in missing_items_of(wanted, &lib.types, lib.all_items()) {
                add(Missing { kind: d.kind, id: d.id, reason: "not installed".into(), ..Missing::default() });
            }
        }
        let counted = |(mut m, n): (Missing, usize)| {
            if m.kind == "library" && n > 1 {
                m.reason = format!("{n} files are not here, e.g. {}", m.reason);
            }
            m
        };
        Ok(out.into_values().map(counted).collect())
    }

    /// Why no build of a saved node's plugin would be tried; None: there is one, or another version plays it (#988).
    fn no_build(&self, format: &str, id: &str, version: &str, hint: &str, directory: &str) -> Option<String> {
        let saved = self.saved_build(hint).filter(|p| p.exists());
        let here = saved.is_some()
            || Session::stored_plugin(format, id, version).is_some()
            || self.bundled_plugin(format, id).is_some()
            || self.played_by_another(&(format.to_owned(), id.to_owned(), version.to_owned()), hint, Path::new(directory));
        (!here).then(|| self.not_installed(hint, saved.as_deref()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn everything_a_performance_lacks_is_named_once_and_hostile_ids_reach_no_file() {
        struct Home(std::path::PathBuf);
        impl Drop for Home {
            fn drop(&mut self) {
                crate::files::TEST_DATA_HOME.set(None);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let home = Home(std::env::temp_dir().join(format!("oscairn-missing-{}", std::process::id())));
        for folder in ["assets", "AssetLibraries/piano/2.1", "outside/3.0"] {
            std::fs::create_dir_all(home.0.join(folder)).unwrap();
        }
        crate::files::TEST_DATA_HOME.set(Some(home.0.clone()));
        let (sample, hash) = ("a".repeat(64), "b".repeat(64));
        let asset = |library: &str, path: &str, sha: &str| format!(r#"{{"library":"{library}","path":"{path}","sha256":"{sha}"}}"#);
        let assets = [asset("piano", "a.wav", &hash), asset("piano", "b.wav", &hash), asset("../outside", "c.wav", &hash), asset("", &format!("sample:{sample}"), &sample)].join(",");
        let node = |name: &str, assets: &str| format!(r#"{{"name":"{name}","plugin":{{"format":"clap","id":"org.example.synth","version":"1.5","pathHint":"/gone.clap"}},"assets":[{assets}]}}"#);
        let document = format!(
            r#"{{"libraries":[{{"id":"piano","name":"Grand","fingerprint":""}}],"dependencies":{{"items":[{{"type":"org.example.model","id":"m","sha256":"{hash}"}}]}},"nodes":[{},{}]}}"#,
            node("One", &assets),
            node("Two", "")
        );
        std::fs::write(home.0.join("performance.json"), document).unwrap();
        let folder = home.0.to_string_lossy().into_owned();
        let mut session = Session::new(48_000.0, 128).unwrap();
        let missing = session.missing_in(&folder, false).unwrap();
        let named: Vec<_> = missing.iter().map(|m| (&m.kind[..], &m.id[..], &m.version[..], &m.name[..])).collect();
        assert_eq!(
            named,
            [("library", "../outside", "", ""), ("library", "piano", "", "Grand"), ("org.example.model", "m", "", ""), ("plugin", "org.example.synth", "1.5", "One"), ("sample", &sample, "", "")]
        );
        assert!(missing[1].reason.starts_with("2 files are not here, e.g. a.wav"), "{}", missing[1].reason);
        assert_eq!(session.library_versions(&folder).unwrap(), BTreeMap::from([("piano".to_owned(), "2.1".to_owned())]), "no folder outside the store is one");
        std::fs::write(home.0.join("performance.json"), r#"{"nodes":[{"name":1}]}"#).unwrap();
        assert!(session.missing_in(&folder, false).is_err() && session.missing_in("/nowhere", false).is_err());
    }
}
