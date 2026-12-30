// SPDX-License-Identifier: AGPL-3.0-or-later
//! Uninstalling a package from the Package Manager (#991; moved from the Settings app's Installed page, ui/SETTINGS-APP.md
//! P): its question opens at once ("Checking what uses it..."), `packages.removal` is asked, and its answer words the
//! questions: what uses the package (Cancel / Remove anyway), else the plain Remove?; then, when it has dependencies
//! nothing else uses, whether those go too, each with its size; then, for a package carrying an app, whether its data
//! goes too (RFC 0022: kept unless asked). One `packages.uninstall` follows, and `packages.installed` is read until the
//! package is gone. A package's parts (RFC 0050) are never removed on their own here: they go with it.

use super::catalog_flow::{installed_map, Req};
use super::files::size_text;
use super::*;

/// How often, and how soon after, the list is read while an accepted removal still shows (5 s at most).
const FOLLOW: u32 = 25;
const FOLLOW_AFTER: Duration = Duration::from_millis(200);

/// The package being removed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    pub version: String,
    /// plugin, asset, library or package.
    pub kind: String,
    pub name: String,
    /// It carries an app, whose data folder stays unless the removal says otherwise.
    pub app: bool,
}

impl Item {
    pub fn of(o: &Offer) -> Item {
        Item { id: o.package.id.clone(), version: o.record.version.clone(), kind: o.record.kind.clone(), name: crate::apps::prompt::clean(o.title()), app: o.record.app }
    }

    /// What the two removal requests name: a plugin package's versions install side by side, so its version too.
    pub fn params(&self) -> Value {
        match self.kind == "plugin" && !self.version.is_empty() {
            true => json!({"id": self.id, "version": self.version}),
            false => json!({"id": self.id}),
        }
    }

    /// The same package still installed.
    fn listed(&self, installed: &std::collections::BTreeMap<String, InstalledPackage>) -> bool {
        installed.get(&self.id).is_some_and(|p| self.kind != "plugin" || p.version == self.version)
    }
}

/// The removal being asked about: which question is open, and what the answers so far make of the request.
#[derive(Clone, Debug, PartialEq)]
pub struct Asking {
    pub item: Item,
    /// Something uses it: the first question offers Remove anyway.
    used: bool,
    /// Its dependencies nothing else uses: id and "Name (size)".
    unused: Vec<(String, String)>,
    /// The second question is the one open.
    second: bool,
    /// The question about an app's data is the one open, and what was answered: its data goes too.
    third: bool,
    data: bool,
}

/// The question `packages.removal`'s answer words, and what it asks about.
pub fn first_question(item: Item, r: &Value) -> ((String, String, Vec<String>), Asking) {
    let list = |k: &str| r[k].as_array().cloned().unwrap_or_default();
    let dependents: Vec<String> = list("dependents")
        .iter()
        .map(|d| {
            let n = d["items"].as_u64().unwrap_or(0);
            match (d["kind"].as_str().unwrap_or_default(), crate::apps::prompt::clean(d["name"].as_str().unwrap_or_default())) {
                ("own", _) => format!("{n} of your own"),
                (_, name) if n > 0 => format!("{name} ({n} {})", if n == 1 { "item" } else { "items" }),
                (_, name) => name,
            }
        })
        .collect();
    let unused = list("unused").iter().map(|u| (u["id"].as_str().unwrap_or_default().to_string(), format!("{} ({})", crate::apps::prompt::clean(u["name"].as_str().unwrap_or_default()), size_text(u["bytes"].as_u64().unwrap_or(0))))).collect();
    let title = format!("Remove {}?", item.name);
    let notice = match dependents.is_empty() {
        true => (title, "It is removed from this device, with every part it holds.".into(), vec!["Remove".into(), "Cancel".into()]),
        false => (title, format!("Used by: {}. What uses it will not work until it is installed again.", dependents.join(", ")), vec!["Cancel".into(), "Remove anyway".into()]),
    };
    (notice, Asking { item, used: !dependents.is_empty(), unused, second: false, third: false, data: false })
}

/// What follows an answer: the next question, the `packages.uninstall` params, or nothing (canceled).
#[derive(Debug, PartialEq)]
pub enum Next {
    Ask((String, String, Vec<String>), Asking),
    Uninstall(Item, Value),
    Nothing,
}

/// The answer to the open question.
pub fn answered(mut a: Asking, choice: Option<usize>) -> Next {
    if a.third {
        match choice {
            Some(0) => {}
            Some(1) => a.data = true,
            _ => return Next::Nothing,
        }
        return go_on(a);
    }
    match (a.second, a.used, choice) {
        (false, true, Some(1)) | (false, false, Some(0)) | (true, _, Some(1)) => {}
        (true, _, Some(0)) => a.unused.clear(), // Keep them
        _ => return Next::Nothing,
    }
    go_on(a)
}

/// The second question, when the package has dependencies nothing else uses; the third for an app's data; else the removal.
fn go_on(mut a: Asking) -> Next {
    if !a.unused.is_empty() && !a.second {
        let list = a.unused.iter().map(|u| u.1.as_str()).collect::<Vec<_>>().join(", ");
        a.second = true;
        return Next::Ask(("Also remove what nothing else uses?".into(), list, vec!["Keep them".into(), "Remove them too".into(), "Cancel".into()]), a);
    }
    if a.item.app && !a.third {
        let message = format!("{} keeps its settings and files in a folder of its own, which stays unless it is removed too.", a.item.name);
        a.third = true;
        return Next::Ask(("Remove its data too?".into(), message, vec!["Keep its data".into(), "Remove its data too".into(), "Cancel".into()]), a);
    }
    let mut params = a.item.params();
    if a.data {
        params["withData"] = json!(true);
    }
    if a.used {
        params["evenIfUsed"] = json!(true);
    }
    if !a.unused.is_empty() {
        params["withUnused"] = json!(a.unused.iter().map(|u| u.0.as_str()).collect::<Vec<_>>());
    }
    Next::Uninstall(a.item, params)
}

impl Screen {
    /// Uninstall pressed: what removing it means is asked first; the question opens at once and its answer words it.
    pub(super) fn removal_start(&mut self, item: Item) {
        self.notice = Some((format!("Remove {}?", item.name), "Checking what uses it...".into(), vec!["Cancel".into()]));
        self.notice_for = Some(NoticeFor::Checking(item.clone()));
        let params = item.params();
        self.push(Request::Pkg(Req::Removal(item)), "packages.removal", params);
    }

    pub(super) fn removal_reply(&mut self, item: Item, result: Result<Value, Error>) {
        // Canceled while checking, or the question gone: the answer asks nothing.
        if self.notice_for != Some(NoticeFor::Checking(item.clone())) {
            return;
        }
        match result {
            Ok(r) => {
                let (notice, asking) = first_question(item, &r);
                self.notice = Some(notice);
                self.notice_for = Some(NoticeFor::Removal(Box::new(asking)));
            }
            Err(e) => self.alert(&format!("Remove {}?", item.name), &format!("What uses it could not be read: {}", e.message)),
        }
    }

    /// The answer to a removal's question: the next one, else the removal itself.
    pub(super) fn removal_answer(&mut self, a: Asking, choice: Option<usize>) {
        match answered(a, choice) {
            Next::Ask(notice, a) => {
                self.notice = Some(notice);
                self.notice_for = Some(NoticeFor::Removal(Box::new(a)));
            }
            Next::Uninstall(item, params) => {
                self.say(format!("Removing {}...", item.name));
                self.push(Request::Pkg(Req::Uninstall(item)), "packages.uninstall", params);
            }
            Next::Nothing => {}
        }
    }

    pub(super) fn uninstall_reply(&mut self, item: Item, result: Result<Value, Error>) {
        match result {
            Err(e) => {
                self.say("");
                self.alert(&format!("{} was not removed", item.name), &e.message);
            }
            Ok(_) => {
                let g = self.catalog_generation;
                self.push(Request::Pkg(Req::Follow(g, item, 0)), "packages.installed", json!({}));
            }
        }
    }

    /// Removed is not always gone at once: the list is read again until the package no longer shows.
    pub(super) fn follow_reply(&mut self, g: u64, item: Item, n: u32, result: Result<Value, Error>) {
        let r = match result {
            Ok(r) => r,
            Err(e) => return self.say(e.message),
        };
        let map = installed_map(&r);
        if item.listed(&map) && n < FOLLOW {
            self.push_after(FOLLOW_AFTER, Request::Pkg(Req::Follow(g, item, n + 1)), "packages.installed", json!({}));
            return;
        }
        let said = if item.listed(&map) { format!("The engine removed {} but still lists it.", item.name) } else { format!("{} removed.", item.name) };
        self.say(said);
        self.want_rescan_plugins = true;
        // The Package Manager's offers follow, and the Library's own lists.
        self.pkg_reply(Req::Installed(g), Ok(r));
        self.refresh_after_job();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(app: bool) -> Item {
        Item { id: "org.example.organ".into(), version: "1.0".into(), kind: "package".into(), name: "Organ".into(), app }
    }

    #[test]
    fn a_package_nothing_uses_is_removed_by_its_id_after_one_question() {
        let (notice, a) = first_question(item(false), &json!({"dependents": [], "unused": []}));
        assert_eq!(notice.0, "Remove Organ?");
        assert_eq!(notice.2, ["Remove", "Cancel"]);
        assert_eq!(answered(a.clone(), Some(1)), Next::Nothing, "Cancel removes nothing");
        assert_eq!(answered(a, Some(0)), Next::Uninstall(item(false), json!({"id": "org.example.organ"})), "a package's parts go with it: only its own id is named");
    }

    #[test]
    fn a_plugin_package_names_its_version() {
        let plugin = Item { kind: "plugin".into(), ..item(false) };
        assert_eq!(plugin.params(), json!({"id": "org.example.organ", "version": "1.0"}));
    }

    #[test]
    fn a_used_package_with_unused_dependencies_and_an_app_asks_three_times() {
        let r = json!({"dependents": [{"kind": "own", "items": 2}, {"kind": "package", "name": "Pipes", "items": 1}], "unused": [{"id": "org.example.samples", "name": "Samples", "bytes": 2048}]});
        let (notice, a) = first_question(item(true), &r);
        assert_eq!(notice.1, "Used by: 2 of your own, Pipes (1 item). What uses it will not work until it is installed again.");
        assert_eq!(notice.2, ["Cancel", "Remove anyway"]);
        let Next::Ask(second, a) = answered(a, Some(1)) else { panic!("the second question") };
        assert_eq!(second.0, "Also remove what nothing else uses?");
        assert_eq!(second.1, "Samples (2.0 KB)");
        let Next::Ask(third, a) = answered(a, Some(1)) else { panic!("the app's question") };
        assert_eq!(third.0, "Remove its data too?");
        let Next::Uninstall(_, params) = answered(a, Some(1)) else { panic!("the removal") };
        assert_eq!(params, json!({"id": "org.example.organ", "withData": true, "evenIfUsed": true, "withUnused": ["org.example.samples"]}));
    }

    #[test]
    fn keeping_the_dependencies_leaves_them_out() {
        let r = json!({"dependents": [], "unused": [{"id": "org.example.samples", "name": "Samples", "bytes": 0}]});
        let (_, a) = first_question(item(false), &r);
        let Next::Ask(_, a) = answered(a, Some(0)) else { panic!("the second question") };
        assert_eq!(answered(a, Some(0)), Next::Uninstall(item(false), json!({"id": "org.example.organ"})));
    }
}
