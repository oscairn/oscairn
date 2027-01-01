// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Plugins page, the question after an update, and the Parts list's quick fix (#893, RFC 0043), against
//! the fake engines, by the dial and buttons only.

use super::library::{info, labels, rows, value_of};
use super::settings::Rig;
use super::settings_fake::{Reads, Settings as Fake};
use super::*;
use crate::settings_app::Id;
use crate::{NoticeState, PartsState};
use serde_json::Value;

const OFFICIAL: &str = "https://packages.oscairn.org";
const OFFICIAL_KEY: &str = "6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841";

fn item(id: &str, name: &str, kind: &str, library: &str) -> Value {
    json!({"id": id, "name": name, "kind": kind, "library": library, "readOnly": !library.is_empty(), "open": false})
}

/// One version of the report: `to` null when no newer one opens its state.
fn group(id: &str, version: &str, status: &str, to: Value, changes: &str, items: Vec<Value>) -> Value {
    json!({"format": "clap", "id": id, "version": version, "name": id.to_uppercase(), "status": status, "to": to, "opensStateFrom": "1.0.0",
           "soundChanges": changes, "automatic": null, "items": items, "libraries": [], "nodes": []})
}

fn own() -> Vec<Value> {
    vec![item("s1", "Warm Keys", "sound", ""), item("s2", "Bright Keys", "sound", ""), item("p1", "Ballad", "performance", "")]
}

fn report(groups: Vec<Value>) -> Value {
    json!({"plugins": groups, "unreadable": []})
}

fn job(items: Value, pruned: Value) -> Value {
    json!({"state": "done", "error": "", "checked": 2, "total": 2, "items": items, "claim": null, "move": "m1", "pruned": pruned})
}

/// The Plugins page with `groups` read.
fn page(name: &str, groups: Vec<Value>) -> Rig {
    let mut e = Fake::new();
    e.compat = report(groups);
    let mut r = Rig::new(name, None, e);
    r.e.calls.clear();
    r.page(Id::Plugins);
    r
}

/// Up one level: a first Cancel drops the cursor, as on every list.
fn back(r: &mut Rig) {
    r.act(Action::Cancel(None));
    r.act(Action::Cancel(None));
}

fn panel(r: &Rig) -> String {
    info(r.ui()).join(" ")
}

#[test]
fn each_version_is_a_row_that_says_what_it_would_change() {
    let mut late = group("ep", "1.0.0", "missing", Value::Null, "", vec![item("x", "Lost", "sound", "")]);
    late["name"] = json!("Felt\u{202e}\nEP");
    let mut r = page(
        "plugins-rows",
        vec![group("va", "1.0.0", "outdated", json!("2.0.0"), "", own()), group("fm", "1.0.0", "upgradeable", json!("1.1.0"), "The chorus is wider.", vec![item("f", "Bell", "sound", "")]), late],
    );
    assert_eq!(r.e.called("plugins.compatibilityReport"), [json!({})]);
    assert_eq!(labels(r.ui()), ["VA 1.0.0", "FM 1.0.0", "Felt EP 1.0.0"], "a publisher's text cannot break a line");
    assert_eq!(value_of(r.ui(), "VA 1.0.0"), "3  ·  Sound unchanged ›");
    assert_eq!(value_of(r.ui(), "FM 1.0.0"), "1  ·  May sound different ›");
    assert_eq!(value_of(r.ui(), "Felt EP 1.0.0"), "1  ·  Not installed ›");
    r.act(Action::Move { pane: None, by: 1 });
    assert!(panel(&r).contains("Version 1.0.0 is installed") && panel(&r).contains("3 sounds of your own"), "{}", panel(&r));
    r.act(Action::Move { pane: None, by: 1 });
    assert!(panel(&r).contains("The chorus is wider.") && panel(&r).contains("silent until"), "{}", panel(&r));
    // The version nothing opens offers its install alone.
    r.press_row("Felt EP 1.0.0");
    assert_eq!(labels(r.ui()), ["Install 1.0.0"]);
    assert_eq!(r.e.methods(), ["plugins.compatibilityReport", "plugins.removeUnused"], "looking changes nothing");
}

#[test]
fn a_missing_version_another_plays_on_its_own_says_which() {
    let mut lined = group("ep", "1.0.0", "upgradeable", Value::Null, "", vec![item("x", "Lost", "sound", "")]);
    lined["automatic"] = json!("1.2.0");
    let mut r = page("plugins-automatic", vec![lined]);
    assert_eq!(value_of(r.ui(), "EP 1.0.0"), "1  ·  Plays on 1.2.0 ›");
    r.act(Action::Move { pane: None, by: 1 });
    assert!(panel(&r).contains("Version 1.2.0 plays these sounds in its place."), "{}", panel(&r));
}

#[test]
fn nothing_to_do_and_an_engine_that_cannot_say_are_calm_and_plain() {
    let r = page("plugins-none", vec![]);
    assert_eq!(labels(r.ui()), ["Every sound has its plugin"]);
    assert!(r.danger_lines().is_empty());
    let mut r = Rig::new("plugins-odd", None, Fake::new());
    r.e.compat = json!({"plugins": [null, 3, {"id": 4, "items": "x", "libraries": [null], "nodes": {}}], "unreadable": [1, "Bad\u{7}Song"]});
    r.page(Id::Plugins);
    assert_eq!(rows(r.ui()).len(), 3, "an answer that makes no sense breaks nothing");
    for at in 0..3 {
        r.press_index(at);
        r.press_index(0);
        back(&mut r);
        back(&mut r);
        r.page(Id::Plugins);
    }
    assert!(panel(&r).contains("Could not be read"), "{}", panel(&r));
}

#[test]
fn upgrade_all_asks_says_how_far_it_is_and_what_became_of_each() {
    let mut r = page("plugins-all", vec![group("va", "1.0.0", "outdated", json!("2.0.0"), "Brighter filter.", own())]);
    r.press_row("VA 1.0.0");
    assert_eq!(labels(r.ui()), ["Upgrade all (3)", "Review & pick", "Remove 1.0.0 when nothing uses it"]);
    r.press_row("Upgrade all (3)");
    let (title, message, choices) = r.notice.clone().unwrap();
    assert_eq!(title, "Upgrade 3 sounds to 2.0.0?");
    assert!(message.contains("may sound different: Brighter filter."), "{message}");
    assert_eq!(choices, ["Upgrade", "Cancel"]);
    r.answer_notice("Cancel");
    assert!(r.e.called("plugins.upgradeItems").is_empty(), "nothing before the answer");

    r.press_row("Remove 1.0.0 when nothing uses it");
    assert!(rows(r.ui())[2].on);
    r.press_row("Upgrade all (3)");
    assert!(r.notice.as_ref().unwrap().1.contains("is removed once nothing uses it"));
    r.e.upgrade = job(
        json!([{"id": "s1", "name": "Warm Keys", "status": "moved", "reason": ""}, {"id": "s2", "name": "Bright Keys", "status": "moved", "reason": ""}, {"id": "p1", "name": "Ballad", "status": "savedSince", "reason": ""}]),
        json!({"removed": false, "keptBy": [{"kind": "own", "id": "p1", "name": "Ballad"}]}),
    );
    r.e.compat_after = report(vec![group("va", "1.0.0", "outdated", json!("2.0.0"), "Brighter filter.", vec![item("p1", "Ballad", "performance", "")])]);
    r.answer_notice("Upgrade");
    assert_eq!(r.e.called("plugins.upgradeItems"), [json!({"format": "clap", "pluginId": "va", "fromVersion": "1.0.0", "toVersion": "2.0.0", "scope": "all-user", "prune": true})]);
    r.later();
    assert_eq!(r.said(), "Upgrading 1 of 2...");
    assert!(rows(r.ui()).iter().all(|x| x.off), "nothing else starts meanwhile");
    r.press_row("Upgrade all (3)");
    assert!(r.notice.is_none());
    r.later_all();
    assert!(r.said().contains("2 sounds upgraded.") && r.said().contains("Version 1.0.0 stays: Ballad"), "{}", r.said());
    assert!(r.danger_lines().join(" ").contains("Ballad: it was saved meanwhile"), "{:?}", r.danger_lines());
    assert_eq!(labels(r.ui())[0], "Upgrade all (1)", "read again");
}

#[test]
fn the_sounds_are_picked_one_by_one_and_back_goes_up_a_level() {
    let mut r = page("plugins-pick", vec![group("va", "1.0.0", "outdated", json!("2.0.0"), "", own())]);
    r.press_row("VA 1.0.0");
    r.press_row("Review & pick");
    assert_eq!(labels(r.ui()), ["Upgrade chosen (3)", "Warm Keys", "Bright Keys", "Ballad"]);
    assert!(rows(r.ui())[1..].iter().all(|x| x.switch && x.on));
    r.press_row("Bright Keys");
    r.press_row("Upgrade chosen (2)");
    assert_eq!(r.notice.as_ref().unwrap().0, "Upgrade 2 sounds to 2.0.0?");
    r.answer_notice("Cancel");
    for name in ["Warm Keys", "Ballad"] {
        r.press_row(name);
    }
    r.press_row("Upgrade chosen (0)");
    assert!(r.notice.is_none(), "none chosen: nothing to ask");
    r.press_row("Ballad");
    r.press_row("Upgrade chosen (1)");
    r.e.upgrade = job(json!([{"id": "p1", "name": "Ballad", "status": "moved", "reason": ""}]), Value::Null);
    r.answer_notice("Upgrade");
    assert_eq!(r.e.called("plugins.upgradeItems"), [json!({"format": "clap", "pluginId": "va", "fromVersion": "1.0.0", "toVersion": "2.0.0", "scope": "selected", "items": ["p1"]})]);
    r.later_all();
    // Nothing is left behind now: the list again, saying so.
    assert_eq!(labels(r.ui()), ["Every sound has its plugin"]);
    assert_eq!(r.said(), "1 sound upgraded.");

    let mut r = page("plugins-back", vec![group("fm", "1.0.0", "missing", Value::Null, "", own()), group("va", "1.0.0", "outdated", json!("2.0.0"), "", own())]);
    r.press_row("VA 1.0.0");
    r.press_row("Review & pick");
    assert_eq!(r.c.path(), ["Settings", "Plugins", "VA 1.0.0", "Review & pick"]);
    back(&mut r);
    assert_eq!(rows(r.ui()).iter().position(|x| x.cursor), Some(1), "on Review & pick");
    back(&mut r);
    assert_eq!(rows(r.ui()).iter().position(|x| x.cursor), Some(1), "on the version left");
}

#[test]
fn a_refused_upgrade_says_why_and_leaves_the_page_usable() {
    let mut r = page("plugins-refused", vec![group("va", "1.0.0", "outdated", json!("2.0.0"), "", own())]);
    r.press_row("VA 1.0.0");
    r.press_row("Upgrade all (3)");
    r.e.upgrade = json!({"state": "failed", "error": "there is no space left", "items": [], "claim": null, "move": null});
    r.e.compat_after = r.e.compat.clone();
    r.answer_notice("Upgrade");
    r.later_all();
    assert!(r.danger_lines().join(" ").contains("there is no space left"), "{:?}", r.danger_lines());
    assert!(!r.said().contains("upgraded"), "{}", r.said());
    r.press_row("Upgrade all (3)");
    assert!(r.notice.is_some(), "it can be tried again");
}

#[test]
fn a_read_only_library_uses_the_newer_version_until_it_is_switched_back() {
    let with = |using: Value| {
        let mut g = group("va", "1.0.0", "upgradeable", json!("2.0.0"), "Brighter filter.", vec![item("l1", "Factory Keys", "sound", "lib")]);
        g["libraries"] = json!([{"id": "lib", "name": "Wicked Synths", "items": 1, "using": using}]);
        report(vec![g])
    };
    let mut r = Rig::new("plugins-library", None, Fake::new());
    (r.e.compat, r.e.compat_after) = (with(Value::Null), with(json!("2.0.0")));
    r.page(Id::Plugins);
    r.press_row("VA 1.0.0");
    assert_eq!(labels(r.ui()), ["Install 1.0.0", "Use 2.0.0 for Wicked Synths", "Update Wicked Synths"], "a read-only sound is not upgraded in place");
    r.press_row("Use 2.0.0 for Wicked Synths");
    let (title, message, _) = r.notice.clone().unwrap();
    assert!(title == "Use 2.0.0 for Wicked Synths?" && message.contains("Brighter filter."), "{title} {message}");
    r.answer_notice("Use it");
    assert_eq!(r.e.called("plugins.upgradeItems"), [json!({"format": "clap", "pluginId": "va", "fromVersion": "1.0.0", "toVersion": "2.0.0", "libraries": ["lib"]})]);
    assert!(rows(r.ui())[1].on);
    r.e.compat_after = with(Value::Null);
    r.press_row("Use 2.0.0 for Wicked Synths");
    assert!(r.notice.is_none(), "back to what it was needs no question");
    assert_eq!(r.e.called("plugins.upgradeItems")[1], json!({"format": "clap", "pluginId": "va", "fromVersion": "1.0.0", "toVersion": "2.0.0", "revertLibraries": ["lib"]}));
    assert!(!rows(r.ui())[1].on);
    r.press_row("Update Wicked Synths");
    assert_eq!(r.c.take_manager(), Some(crate::library::UPDATES), "the Package Manager's Updates");
}

fn offer(id: &str, version: &str) -> Value {
    json!({"id": id, "name": "Example VA", "summary": "", "license": "", "publisher": "", "publisherKey": "", "tags": [],
           "versions": [{"version": version, "channel": "stable", "yanked": "", "incompatible": "", "sha256": "", "size": 1234, "installed": 0, "types": {"clap": 1}, "dependencies": [], "withdrawn": null, "exports": []}]})
}

/// An engine whose official repository offers the plugin `va` at `version`, and installs it.
fn offering(version: &str) -> Fake {
    let mut e = Fake::new();
    let record = |v: &str| json!({"id": "va", "version": v, "kind": "plugin", "repository": OFFICIAL, "sha256": "", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false, "name": "Example VA"});
    e.sources = vec![(OFFICIAL.into(), Reads::Done("Oscairn".into(), OFFICIAL_KEY.into()))];
    e.offers = vec![(OFFICIAL.into(), vec![offer("va", version)])];
    e.installs = vec![(OFFICIAL.into(), "va".into(), version.into(), json!({"added": 1, "skipped": 0, "notes": [], "code": [], "dependencies": []}), record(version))];
    e.installed_packages = vec![record("0.9.0")];
    e
}

#[test]
fn the_missing_version_is_looked_for_and_installed_from_here() {
    let mut e = offering("1.0.0");
    e.compat = report(vec![group("va", "1.0.0", "missing", Value::Null, "", own())]);
    e.compat_after = report(vec![]);
    e.lookup = json!({"format": "clap", "id": "va", "version": "1.0.0", "sha256": "", "status": "available", "reason": "", "detail": "",
        "candidates": [{"repository": OFFICIAL, "repositoryName": "Oscairn", "package": "va", "version": "1.0.0", "yanked": "", "publisher": "Quill", "publisherKey": "0123456789abcdef", "size": 1234, "installed": 0, "checked": "publisher"}]});
    let mut r = Rig::new("plugins-install", None, e);
    r.page(Id::Plugins);
    r.press_row("VA 1.0.0");
    r.press_row("Install 1.0.0");
    assert_eq!(r.e.called("packages.lookup"), [json!({"plugins": [{"format": "clap", "id": "va", "version": "1.0.0"}], "refresh": true})]);
    assert_eq!(r.said(), "Looking for VA 1.0.0...");
    r.later_all();
    assert_eq!(r.notice.as_ref().unwrap().0, "Install VA 1.0.0?");
    assert!(r.e.called("packages.install").is_empty());
    r.answer_notice("Install");
    let sent = r.e.called("packages.install");
    assert_eq!((sent.len(), &sent[0]["source"], &sent[0]["id"], &sent[0]["version"]), (1, &json!(OFFICIAL), &json!("va"), &json!("1.0.0")));
    assert_eq!(r.c.path(), ["Settings", "Packages"], "followed where every install is");
    r.later_all();
    assert!(r.said().contains("va 1.0.0 installed."), "{:?}", r.said());
    assert!(r.notice.is_none(), "nothing was left behind");

    // One no repository has: said, nothing installed.
    let mut r = page("plugins-nowhere", vec![group("va", "1.0.0", "missing", Value::Null, "", own())]);
    r.e.lookup = json!({"format": "clap", "id": "va", "version": "1.0.0", "status": "notFound", "candidates": []});
    r.press_row("VA 1.0.0");
    r.press_row("Install 1.0.0");
    r.later_all();
    assert!(r.notice.is_none() && r.danger_lines().join(" ").contains("isn't in any repository you use."), "{:?}", r.danger_lines());
}

/// The plugin updated to 2.0.0, as the Plugins page brings an install.
fn update(r: &mut Rig) {
    r.page(Id::Packages);
    r.later_all();
    let ctx = crate::library::InstallCtx { source: OFFICIAL.into(), id: "va".into(), version: "2.0.0".into(), publisher: String::new(), publisher_key: String::new(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
    r.c.bring(ctx, "Example VA");
    r.settle();
    r.later_all();
}

#[test]
fn an_update_that_leaves_sounds_behind_offers_their_review() {
    let old = group("ep", "1.0.0", "outdated", json!("3.0.0"), "", own());
    let mut quiet = group("fm", "1.0.0", "upgradeable", json!("1.1.0"), "", own());
    quiet["automatic"] = json!("1.1.0");
    let left = group("va", "0.9.0", "outdated", json!("2.0.0"), "Brighter filter.", own());
    let mut e = offering("2.0.0");
    (e.compat, e.compat_after) = (report(vec![old.clone()]), report(vec![old.clone(), quiet.clone(), left]));
    let mut r = Rig::new("plugins-after", None, e);
    update(&mut r);
    let (title, message, choices) = r.notice.clone().expect("the sounds left behind are said");
    assert_eq!(title, "Sounds saved with an older version");
    assert_eq!(message, "VA 0.9.0: 3 sounds. Version 2.0.0 may sound different: Brighter filter.", "only what this update left behind");
    assert_eq!(choices, ["Review upgrades", "Not now"]);
    assert!(r.e.called("plugins.upgradeItems").is_empty(), "nothing moves by itself");
    r.answer_notice("Review upgrades");
    assert_eq!(r.c.path(), ["Settings", "Plugins"]);
    assert_eq!(labels(r.ui()), ["EP 1.0.0", "FM 1.0.0", "VA 0.9.0"]);

    // One that leaves nothing new behind asks nothing.
    let mut e = offering("2.0.0");
    (e.compat, e.compat_after) = (report(vec![old.clone()]), report(vec![old, quiet]));
    let mut r = Rig::new("plugins-after-none", None, e);
    update(&mut r);
    assert!(r.said().contains("va 2.0.0 installed."), "{:?}", r.said());
    assert!(r.notice.is_none(), "{:?}", r.notice);
}

// The whole page in the shell from the tabs to the upgrade, by the dial, confirm and Back alone.
#[test]
fn the_page_is_walked_by_the_dial_alone() {
    let mut e = Fake::new();
    e.compat = report(vec![group("va", "1.0.0", "outdated", json!("2.0.0"), "Brighter filter.", own())]);
    e.upgrade = job(json!([{"id": "s1", "name": "Warm Keys", "status": "moved", "reason": ""}]), Value::Null);
    let mut s = super::settings_shell::Shelf::with("plugins-dial", e);
    let ui = s.ui();
    let state = || ui.global::<crate::SettingsState>();
    let mut dial = |s: &mut super::settings_shell::Shelf, action: Action| {
        shell::act(action);
        s.serve();
    };
    let by = |by: i32| Action::Move { pane: None, by };
    shell::goto(shell::Screen::Settings);
    s.serve();
    let want = state().get_pages().iter().position(|p| p == "Plugins").unwrap() as i32;
    for _ in 0..40 {
        if state().get_page_cursor() >= 0 {
            break;
        }
        dial(&mut s, by(-1));
    }
    for _ in 0..40 {
        if state().get_page_cursor() == want {
            break;
        }
        dial(&mut s, by(1));
    }
    assert_eq!(state().get_page_cursor(), want, "the dial reaches the tab");
    dial(&mut s, Action::Confirm(None));
    let onto = |s: &mut super::settings_shell::Shelf, dial: &mut dyn FnMut(&mut super::settings_shell::Shelf, Action), label: &str| {
        for _ in 0..40 {
            if rows(&ui).iter().any(|x| x.cursor && x.label == label) {
                return dial(s, Action::Confirm(None));
            }
            dial(s, by(1));
        }
        panic!("{label} not reached in {:?}", labels(&ui));
    };
    onto(&mut s, &mut dial, "VA 1.0.0");
    onto(&mut s, &mut dial, "Review & pick");
    onto(&mut s, &mut dial, "Bright Keys");
    onto(&mut s, &mut dial, "Ballad");
    for _ in 0..4 {
        if rows(&ui)[0].cursor {
            break;
        }
        dial(&mut s, by(-1));
    }
    onto(&mut s, &mut dial, "Upgrade chosen (1)");
    let notice = ui.global::<NoticeState>();
    assert!(notice.get_open(), "asked first");
    let yes = notice.get_choices().iter().position(|c| c == "Upgrade").unwrap() as i32;
    for _ in 0..4 {
        if notice.get_cursor() == yes {
            break;
        }
        dial(&mut s, by(if notice.get_cursor() < yes { 1 } else { -1 }));
    }
    dial(&mut s, Action::Confirm(None));
    std::thread::sleep(std::time::Duration::from_millis(250)); // two polls of the job
    s.serve();
    let sent = s.e.called("plugins.upgradeItems");
    assert_eq!((sent.len(), &sent[0]["scope"], &sent[0]["items"]), (1, &json!("selected"), &json!(["s1"])));
    assert_eq!(labels(&ui), ["Every sound has its plugin"]);
}

// ---- The Parts list's quick fix ----

fn tools(ui: &Shell) -> Vec<String> {
    ui.global::<PartsState>().get_tools().iter().map(|t| t.label.to_string()).collect()
}

#[test]
fn a_silent_part_offers_both_ways_out_by_the_dial() {
    let mut s = super::library_shell::Shelf::new("plugins-parts");
    let ui = s.ui();
    let mut open = group("org.example.va", "1.0.0", "upgradeable", json!("2.0.0"), "Brighter filter.", vec![]);
    (open["nodes"], open["name"]) = (json!([4]), json!("Example VA"));
    s.e.compat = Some(report(vec![open]));
    s.e.lookup = Some(json!({"plugins": [], "repositories": [{"name": "Example", "read": true, "error": ""}]}));
    let status = |s: &mut super::library_shell::Shelf, failures: Value| {
        s.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.1, "audioDevice": "null", "failures": failures}})));
        s.f.pump();
        s.serve();
    };
    let absent = |id: &str| format!("{id} 1.0.0 is not here (cannot find it); its place and saved state are kept");
    shell::goto(shell::Screen::Parts);
    s.serve();
    status(&mut s, json!([{"node": 4, "name": "Lead", "reason": absent("org.example.va")}]));
    assert_eq!(s.e.called("plugins.compatibilityReport"), [json!({"open": false}), json!({"open": true})]);
    assert_eq!(tools(&ui)[6..], ["Use 2.0.0", "Install 1.0.0"], "both ways out, in place");
    let said = ui.global::<PartsState>().get_message().to_string();
    assert!(said.contains("Example VA 1.0.0 is not installed") && said.contains("may sound different: Brighter filter."), "{said}");

    let ask = |s: &mut super::library_shell::Shelf| {
        shell::act(Action::End(1));
        shell::act(Action::Move { pane: None, by: -1 });
        shell::act(Action::Confirm(None));
        s.serve();
        assert!(ui.global::<NoticeState>().get_open());
    };
    let answer = |s: &mut super::library_shell::Shelf, label: &str| {
        let notice = ui.global::<NoticeState>();
        let want = notice.get_choices().iter().position(|c| c == label).unwrap_or_else(|| panic!("no {label}")) as i32;
        for _ in 0..6 {
            if notice.get_cursor() == want {
                break;
            }
            shell::act(Action::Move { pane: None, by: if notice.get_cursor() < want { 1 } else { -1 } });
        }
        shell::act(Action::Confirm(None));
        s.serve();
    };
    ask(&mut s);
    assert!(ui.global::<NoticeState>().get_message().contains("Brighter filter."), "the whole note before it plays");
    answer(&mut s, "Not now");
    assert!(s.e.called("parts.useVersion").is_empty());
    ask(&mut s);
    answer(&mut s, "Use 2.0.0");
    assert_eq!(s.e.called("parts.useVersion"), [json!({"plugin": {"format": "clap", "id": "org.example.va", "version": "1.0.0"}, "to": "2.0.0"})]);
    ask(&mut s);
    answer(&mut s, "Install 1.0.0");
    assert_eq!(ui.get_screen(), shell::Screen::Library as i32, "the page that looks for it");

    // Another one missing too: the newer version for the first, and the page that looks for them all.
    shell::goto(shell::Screen::Parts);
    s.serve();
    status(&mut s, json!([{"node": 4, "name": "Lead", "reason": absent("org.example.va")}, {"node": 5, "name": "Pad", "reason": absent("org.example.pad")}]));
    assert_eq!(tools(&ui)[6..], ["Use 2.0.0", "Find missing"]);
    status(&mut s, json!([]));
    assert_eq!(tools(&ui).len(), 6);
}

// #1037: Clean up unused plugin versions in Settings -> Plugins, and re-checking after Upgrade items finishes.
#[test]
fn clean_up_unused_versions_reclaims_space_and_refreshes_after_upgrade() {
    let mut r = Rig::new("plugins-unused", None, Fake::new());
    r.e.compat = json!({"plugins": [group("va", "1.0.0", "outdated", json!("2.0.0"), "", own())], "unreadable": []});
    r.e.compat_after = json!({"plugins": [], "unreadable": []});
    r.e.upgrade = json!({"state": "done", "error": "", "checked": 3, "total": 3, "items": [
        {"id": "s1", "name": "One", "status": "moved", "reason": ""},
        {"id": "s2", "name": "Two", "status": "moved", "reason": ""},
        {"id": "s3", "name": "Three", "status": "moved", "reason": ""}
    ], "claim": null, "move": null, "pruned": null});
    r.e.unused_after = Some(vec![
        json!({"format": "clap", "id": "org.example.va", "version": "1.0.0", "name": "VA", "bytes": 12 * 1024 * 1024}),
    ]);
    r.page(Id::Plugins);
    assert_eq!(labels(r.ui()), ["VA 1.0.0"], "no cleanup row while 0 unused versions");

    // Upgrade items finishes -> re-checks unused versions -> cleanup row appears immediately.
    r.press_row("VA 1.0.0");
    r.press_row("Upgrade all (3)");
    r.answer_notice("Upgrade");
    r.later_all();
    assert_eq!(labels(r.ui()), ["Clean up unused versions (reclaim 12.0 MB)"]);

    // Pressing the cleanup row sends plugins.removeUnused, shows summary, and refreshes.
    r.e.calls.clear();
    r.press_row("Clean up unused versions (reclaim 12.0 MB)");
    assert_eq!(
        r.e.called("plugins.removeUnused"),
        [
            json!({"remove": [{"format": "clap", "id": "org.example.va", "version": "1.0.0"}]}),
            json!({"remove": []}),
        ]
    );
    assert!(panel(&r).contains("Removed 1 unused version, reclaimed 12.0 MB."), "{}", panel(&r));
    assert_eq!(labels(r.ui()), ["Every sound has its plugin"], "cleanup row gone once reclaimed");
}
