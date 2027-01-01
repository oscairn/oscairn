// SPDX-License-Identifier: AGPL-3.0-or-later
//! The long requests the Library makes: an install, an export, a build copied in, a library uninstalled, a
//! plugin removed, a folder indexed (ui/LIBRARY-APP.md C8, D2, D8 to D11). The JUCE app runs each on a connection that
//! waits its turn behind another's long request (Engine.cpp `refreshSounds`); the Rust shell has one, so one the
//! engine refuses as busy (-32009: it did not run) is asked again after 100 ms, and the line under the list says
//! what is going on.

use super::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// library.install, from an archive.
    Install,
    /// packages.job of an archive's install that first fetches the packages it needs (#892); its `params` are the install's.
    InstallPoll(u64),
    /// library.export: where the archive was really written, and the key it was signed with.
    Export(Option<export::ReplaceInfo>, Option<String>),
    /// library.exportLibrary.
    ExportLibrary(Option<export::ReplaceInfo>),
    /// plugins.addBuild, for this platform.
    AddBuild(String),
    /// library.uninstall: the library's name.
    Uninstall(String),
    /// packages.removePart: the part's name.
    RemovePart(String),
    /// plugins.remove: the plugin's name and version.
    RemovePlugin(String),
    /// library.addFolder: the folder's name.
    AddFolder(String),
    /// library.removeFolder.
    RemoveFolder,
    /// performance.import.
    Import,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub kind: Kind,
    pub method: &'static str,
    pub params: Value,
}

/// The archive's notes, each as a sentence after the message ("Installed 2. Skipped one.").
fn with_notes(mut said: String, notes: &Value) -> String {
    for n in notes.as_array().into_iter().flatten().filter_map(Value::as_str) {
        said += &format!(" {n}.");
    }
    said
}

/// An install's job ended, as `library.install` itself would have answered.
fn job_ended(state: &Value) -> Result<Value, Error> {
    if state["state"] == "failed" {
        let data = json!({"reason": state["reason"], "code": state["installed"]["code"]});
        return Err(Error { code: -32005, message: state["error"].as_str().unwrap_or_default().into(), data });
    }
    Ok(state["installed"].clone())
}

impl Screen {
    /// Starts a long request: the line says what, and the answer is `Request::Job`'s.
    pub(super) fn start_job(&mut self, kind: Kind, method: &'static str, params: Value, saying: &str) {
        self.say(saying);
        self.push(Request::Job(Job { kind, method, params: params.clone() }), method, params);
    }

    fn poll_install(&mut self, job: Job, n: u64) {
        self.push_after(Duration::from_millis(100), Request::Job(Job { kind: Kind::InstallPoll(n), ..job }), "packages.job", json!({"job": n}));
    }

    /// An answer. True when the Performance changed under the screen.
    pub(super) fn job_reply(&mut self, mut job: Job, mut result: Result<Value, Error>) -> bool {
        if let Kind::InstallPoll(n) = job.kind {
            let busy = result.as_ref().is_err_and(|e| e.code == BUSY);
            if busy || result.as_ref().is_ok_and(|state| state["state"] == "running") {
                if let Ok(state) = &result {
                    self.installing = None;
                    self.progress("what it needs", n, state);
                }
                self.poll_install(job, n);
                return false;
            }
            // Ended: the modal closes, and what it came to is said.
            self.installing = None;
            self.install_progress = None;
            result = result.and_then(|state| job_ended(&state));
            if result.as_ref().is_err_and(|e| e.data["reason"] == "canceled") {
                self.say(catalog_flow::CANCELED);
                return false;
            }
            job.kind = Kind::Install;
        } else if let (Kind::Install, Some(n)) = (&job.kind, result.as_ref().ok().and_then(|r| r["job"].as_u64())) {
            self.poll_install(job, n);
            return false;
        }
        if let Err(e) = &result {
            if e.code == BUSY {
                let (method, params) = (job.method, job.params.clone());
                self.push_after(Duration::from_millis(100), Request::Job(job), method, params);
                return false;
            }
        }
        let ok = result.is_ok();
        // An archive written beside the old file goes over it now (or the folder goes if it failed).
        let kind = match job.kind {
            Kind::Export(Some(replace), key) => {
                if let Err(e) = replace.finish(ok) {
                    self.say(e);
                    self.refresh_after_job();
                    return false;
                }
                Kind::Export(None, key)
            }
            Kind::ExportLibrary(Some(replace)) => {
                if let Err(e) = replace.finish(ok) {
                    self.say(e);
                    self.refresh_after_job();
                    return false;
                }
                Kind::ExportLibrary(None)
            }
            k => k,
        };
        let r = match result {
            Ok(r) => r,
            Err(e) => {
                // An app waiting for the person's yes: the install prompt, then the same install with it (#710).
                if kind == Kind::Install && e.data["reason"].as_str() == Some(crate::apps::prompt::REASON_PERMISSIONS) {
                    if let Some(p) = crate::apps::prompt::Prompt::from_code(&e.data["code"]) {
                        self.say("");
                        self.ask_apps(AppsAfter::Archive(job.params), p);
                        return false;
                    }
                }
                // The reason, as the engine words it (the JUCE pane shows `soundMessage`).
                self.say(e.message);
                self.refresh_after_job();
                return false;
            }
        };
        let imported = kind == Kind::Import;
        let said = match kind {
            Kind::Install | Kind::InstallPoll(_) => {
                #[cfg(feature = "widgets")]
                crate::widgets::installed(); // its widgets are checked (RFC 0051)
                self.want_rescan_plugins = true;
                let skipped = r["skipped"].as_u64().unwrap_or(0);
                with_notes(format!("Installed {}{}.", r["added"].as_u64().unwrap_or(0), if skipped > 0 { format!(", {skipped} already here") } else { String::new() }), &r["notes"])
            }
            Kind::Export(_, key) => with_notes(format!("Exported.{}", key.map_or(String::new(), |k| format!(" Signed with {k}."))), &r["notes"]),
            Kind::ExportLibrary(_) => with_notes("Library exported.".into(), &r["notes"]),
            Kind::AddBuild(platform) => {
                self.want_rescan_plugins = true;
                format!("Added the {platform} build.")
            }
            Kind::Uninstall(name) => {
                self.want_rescan_plugins = true;
                format!("{name} uninstalled.")
            }
            Kind::RemovePlugin(name) => {
                self.want_rescan_plugins = true;
                format!("{name} removed.")
            }
            Kind::RemovePart(name) => {
                self.want_rescan_plugins = true;
                // The user's own items that used what it held (each `{kind,id,name}`): said, never refused.
                let used: Vec<String> = r["warnings"].as_array().into_iter().flatten().map(|w| crate::apps::prompt::clean(w["name"].as_str().unwrap_or_default())).collect();
                format!("{name} removed.{}", if used.is_empty() { String::new() } else { format!(" Yours that used it: {}.", used.join(", ")) })
            }
            Kind::AddFolder(name) => format!("{name} is indexed in place."),
            Kind::RemoveFolder => String::new(),
            Kind::Import => "Performance imported.".into(),
        };
        self.say(said);
        self.refresh_after_job();
        imported
    }

    /// What a job may have changed is read again: the list, the libraries installed, the plugin packages.
    pub(super) fn refresh_after_job(&mut self) {
        self.query();
        self.push(Request::Libraries, "library.libraries", json!({}));
        self.push(Request::Plugins, "packages.installed", json!({}));
        self.look_inactive();
        if let Mode::Catalog(c) = &self.mode {
            let g = c.generation();
            self.push(Request::Pkg(catalog_flow::Req::Installed(g)), "packages.installed", json!({}));
            self.push(Request::Pkg(catalog_flow::Req::Unused(g)), "plugins.removeUnused", json!({"remove": []}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // No notes: the message is the whole line.
    #[test]
    fn a_reply_with_no_notes_says_only_the_message() {
        assert_eq!(with_notes("Installed 2.".into(), &json!([])), "Installed 2.");
        assert_eq!(with_notes("Installed 2.".into(), &json!(null)), "Installed 2.");
        assert_eq!(with_notes("Installed 2.".into(), &json!({"why": "kept"})), "Installed 2.");
        assert_eq!(with_notes("Installed 2.".into(), &json!("Skipped one")), "Installed 2.");
    }

    // Each string note becomes a sentence after the message; the others are left out.
    #[test]
    fn the_notes_are_said_each_as_a_sentence_and_the_rest_are_left_out() {
        assert_eq!(
            with_notes("Installed 2.".into(), &json!(["Skipped one", "the old key kept", 5, null, true, {"n": 1}])),
            "Installed 2. Skipped one. the old key kept."
        );
    }

    // A one-sentence note, and long and non-ASCII text all go on as-is.
    #[test]
    fn a_notes_text_is_kept_however_it_is_written() {
        assert_eq!(with_notes("Exported.".into(), &json!(["Signed with mine"])), "Exported. Signed with mine.");
        let long = "a".repeat(40_000);
        assert_eq!(with_notes("Done.".into(), &json!([long.clone()])), format!("Done. {long}."));
        assert_eq!(with_notes("Done.".into(), &json!(["ルーラーと音楽"])), "Done. ルーラーと音楽.");
    }
}
