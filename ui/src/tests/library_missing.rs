// SPDX-License-Identifier: AGPL-3.0-or-later
//! The open Performance's missing plugins (RFC 0031 step 12, ui/LIBRARY-APP.md D15) against the fake engine: looked up from
//! the Parts list, those offered ticked and installed one after another, the others saying why not, by buttons and dial.

use super::library::*;
use super::library_shell::Shelf;
use super::*;
use crate::library::Outcome;

const REPO: &str = "https://repo.example";

/// A plugin as `packages.lookup` finds it in one package.
fn found(id: &str, package: &str, yanked: &str, checked: &str) -> serde_json::Value {
    json!({"format": "clap", "id": id, "version": "1.0.0", "sha256": "c".repeat(64), "status": "available", "reason": "", "detail": "",
        "candidates": [{"repository": REPO, "repositoryName": "Example", "package": package, "version": "1.2.0", "yanked": yanked, "publisher": "Quill",
            "publisherKey": "0123456789abcdef", "size": 5_242_880, "installed": 9, "checked": checked}]})
}

fn not_found(id: &str, status: &str, reason: &str, detail: &str) -> serde_json::Value {
    json!({"format": "clap", "id": id, "version": "1.0.0", "sha256": "", "status": status, "reason": reason, "detail": detail, "candidates": []})
}

fn stands(id: &str) -> String {
    format!("{id} 1.0.0 is not here (cannot find it); its place and saved state are kept")
}

fn rig(plugins: Vec<serde_json::Value>) -> Rig {
    let mut r = Rig::new(library());
    r.e.repos = vec![(REPO.into(), "Example".into(), true)];
    let package = |id: &str, code: serde_json::Value| json!({"id": id, "name": id, "versions": [{"version": "1.2.0", "sha256": "s"}], "_code": code});
    let unsigned = json!([{"kind": "plugin", "name": "Fuzz Box", "version": "1.0.0", "platform": "p", "status": "unsigned", "key": "", "keyName": "", "publicKey": ""}]);
    r.e.repo_packages = vec![(REPO.into(), Ok(vec![package("org.example.duo", json!([])), package("org.example.old", json!([])), package("org.example.fuzz", unsigned)]))];
    r.e.lookup = Some(json!({"plugins": plugins, "repositories": [{"address": REPO, "name": "Example", "read": true, "serial": 1, "error": ""}]}));
    r.e.calls.clear();
    r
}

/// The page opened as the Parts list opens it, the first plugin called Felt Keys there, and its lookup answered.
fn open(r: &mut Rig) {
    r.c.missing_for(vec![("Felt Keys".into(), stands("org.example.a"))]);
    r.settle();
    r.later_all();
}

fn said(r: &Rig) -> String {
    info(r.ui()).join(" ")
}

#[test]
fn what_is_missing_is_looked_up_and_each_says_whether_it_is_offered() {
    let mut r = rig(vec![
        found("org.example.a", "org.example.duo", "", "digest"),
        found("org.example.old", "org.example.old", "loses its\u{202e}\npatch", "publisher"),
        not_found("org.example.n", "newer", "", "3.0.0"),
        not_found("org.example.p", "unavailable", "publisher", "Example"),
        not_found("org.example.f", "unavailable", "platform", ""),
        not_found("org.example.s", "unavailable", "system", "9.0"),
        not_found("org.example.w", "unavailable", "withdrawn", "malware"),
        not_found("org.example.z", "notFound", "", ""),
    ]);
    r.c.missing_for(vec![("Felt Keys".into(), stands("org.example.a"))]);
    r.settle();
    assert_eq!(r.c.path(), ["Library", "Missing plugins"]);
    assert_eq!(labels(r.ui()), ["Looking for them…", "Not now"], "a calm wait");
    assert!(rows(r.ui())[0].busy);
    r.later_all();
    assert_eq!(r.e.called("packages.lookup"), [json!({})], "the engine knows what is missing; nothing is read from the network");
    assert_eq!(
        labels(r.ui()),
        ["Felt Keys", "org.example.old", "org.example.n", "org.example.p", "org.example.f", "org.example.s", "org.example.w", "org.example.z", "Install", "Look again", "Not now"]
    );
    let ticks: Vec<(bool, bool)> = rows(r.ui()).iter().take(8).map(|x| (x.switch, x.on)).collect();
    assert_eq!(ticks[..3], [(true, true), (true, false), (false, false)], "offered and ticked; not recommended, so the person ticks it; not offered");
    let mut whole = String::new();
    for _ in 0..6 {
        whole += &said(&r);
        r.c.scroll_info(1); // the rest of the panel
    }
    for line in [
        "1.0.0 is in Example, by Quill, 5",
        "Its publisher marked it as not recommended: \"loses its patch\". It may not be the build",
        "Version 3.0.0 is published, but it doesn't say it can open sounds saved with 1.0.0.",
        "nothing shows it is from the publisher or the build",
        "published, but not for this device.",
        "needs a system update: Oscairn 9.0 or later.",
        "was withdrawn: \"malware\".",
        "isn't in any repository you use.",
    ] {
        assert!(whole.contains(line), "{line}: {whole}");
    }
    assert!(r.press_row("org.example.z") == Outcome::Stay && footer(r.ui()).0.contains("isn't in any repository you use."), "a press says why: {}", footer(r.ui()).0);
    // Not now: back to the Parts list, nothing sent.
    r.e.calls.clear();
    assert_eq!(r.press_row("Not now"), Outcome::Back);
    assert!(r.e.calls.is_empty(), "{:?}", r.e.calls);
}

#[test]
fn what_is_ticked_is_installed_one_after_another_and_then_the_performance_is_reloaded() {
    let mut r = rig(vec![
        found("org.example.a", "org.example.duo", "", "digest"),
        found("org.example.b", "org.example.duo", "", "digest"),
        found("org.example.fuzz", "org.example.fuzz", "", "publisher"),
        not_found("org.example.z", "notFound", "", ""),
    ]);
    open(&mut r);
    assert!(!labels(r.ui()).contains(&"Reload the Performance".to_string()), "nothing is here yet");
    r.press_row("Install");
    r.press_row("Install"); // pressed again while it installs: nothing more
    assert_eq!(r.e.called("packages.install").len(), 1);
    r.later_all();
    let lock = |id: &str| json!({"format": "clap", "id": id, "version": "1.0.0", "sha256": "c".repeat(64)});
    let sent = r.e.called("packages.install");
    assert_eq!(sent.len(), 2, "a package that brings two once, then the next: {sent:?}");
    assert_eq!((&sent[0]["source"], &sent[0]["id"], &sent[0]["version"]), (&json!(REPO), &json!("org.example.duo"), &json!("1.2.0")));
    assert_eq!(sent[0]["locked"], json!([lock("org.example.a"), lock("org.example.b")]), "held to the builds the Performance locked");
    assert!(sent[1].get("locked").is_none(), "its publisher vouches for it");
    // Its unsigned code asks as any install does.
    let (title, _, choices) = r.c.take_notice().unwrap();
    assert!(!title.is_empty());
    let anyway = choices.iter().position(|c| c.contains("anyway")).unwrap();
    r.c.noticed(Some(anyway));
    r.settle();
    r.later_all();
    assert_eq!(r.e.called("packages.install").len(), 3);
    assert_eq!(r.e.called("packages.lookup").len(), 2, "looked up again once all are in");
    assert_eq!(value_of(r.ui(), "Felt Keys"), "Installed");
    assert_eq!(labels(r.ui())[4..], ["Reload the Performance", "Look again", "Not now"]);
    assert_eq!(r.press_row("Reload the Performance"), Outcome::Reload);
}

#[test]
fn a_question_declined_or_an_install_refused_installs_nothing_after_it() {
    let plugins = || vec![found("org.example.fuzz", "org.example.fuzz", "", "digest"), found("org.example.a", "org.example.duo", "", "digest")];
    for answer in [None, Some(99)] {
        let mut r = rig(plugins());
        open(&mut r);
        r.press_row("Install");
        r.later_all();
        r.c.take_notice().unwrap();
        r.c.noticed(answer);
        r.settle();
        r.later_all();
        assert_eq!(r.e.called("packages.install").len(), 1, "{answer:?}");
        assert_eq!(r.e.called("packages.lookup").len(), 2);
        assert_eq!(value_of(r.ui(), "Felt Keys"), "Available");
    }
    let mut r = rig(vec![found("org.example.none", "org.example.none", "", "digest"), found("org.example.a", "org.example.duo", "", "digest")]);
    open(&mut r);
    r.press_row("Install");
    r.later_all();
    assert_eq!(r.c.take_notice().unwrap().0, "Not installed");
    assert_eq!(r.e.called("packages.install").len(), 1);
    // It can be tried again without the one that was refused.
    r.press_row("org.example.none");
    r.press_row("Install");
    r.later_all();
    assert_eq!(r.e.called("packages.install").len(), 2);
    assert_eq!(value_of(r.ui(), "Felt Keys"), "Installed");
}

// Cancel in the top bar while one installs: nothing after it is installed, and Install works again.
#[test]
fn an_install_canceled_installs_nothing_after_it_and_can_be_tried_again() {
    let mut r = rig(vec![found("org.example.a", "org.example.duo", "", "digest"), found("org.example.b", "org.example.old", "", "digest")]);
    open(&mut r);
    r.press_row("Install");
    r.e.canceled.push(2); // the lookup is job 1
    r.later_all();
    assert_eq!((r.e.called("packages.install").len(), r.e.called("packages.lookup").len()), (1, 2));
    assert_eq!(value_of(r.ui(), "Felt Keys"), "Available");
    r.press_row("Install");
    r.later_all();
    assert_eq!(r.e.called("packages.install").len(), 3);
    assert_eq!(value_of(r.ui(), "Felt Keys"), "Installed");
}

#[test]
fn one_its_publisher_does_not_recommend_asks_first() {
    let mut r = rig(vec![found("org.example.old", "org.example.old", "loses its patch", "digest")]);
    open(&mut r);
    r.press_row("Install");
    assert_eq!(footer(r.ui()).0, "Choose at least one plugin.");
    r.press_row("org.example.old");
    for (answer, installs) in [(Some(1), 0), (None, 0), (Some(0), 1)] {
        r.press_row("Install");
        let (title, message, choices) = r.c.take_notice().unwrap();
        assert!(title == "Not recommended" && message.contains("loses its patch") && choices == ["Install anyway", "Cancel"], "{message}");
        r.c.noticed(answer);
        r.settle();
        r.later_all();
        assert_eq!(r.e.called("packages.install").len(), installs, "{answer:?}");
    }
}

#[test]
fn look_again_reads_the_repositories_and_a_lookup_that_fails_says_so() {
    let mut r = rig(vec![not_found("org.example.a", "notRead", "", "")]);
    r.e.lookup.as_mut().unwrap()["repositories"][0]["read"] = json!(false);
    open(&mut r);
    assert!(said(&r).contains("Example hasn't been read on this device yet."), "{}", said(&r));
    r.e.lookup = Some(json!({"plugins": [found("org.example.a", "org.example.duo", "", "digest")], "repositories": [{"address": REPO, "name": "Example", "read": true, "serial": 1, "error": "no network"}]}));
    r.press_row("Look again");
    assert_eq!(footer(r.ui()).0, "Reading your repositories...");
    r.later_all();
    assert_eq!(r.e.called("packages.lookup"), [json!({}), json!({"refresh": true})]);
    assert_eq!(footer(r.ui()).0, "");
    assert!(said(&r).contains("Example could not be read: no network"), "{}", said(&r));
    // A tick taken off stays off through a look.
    r.press_row("Felt Keys");
    r.press_row("Look again");
    r.later_all();
    assert!(!rows(r.ui())[0].on);
    r.e.lookup = Some(json!({"plugins": [], "repositories": []}));
    r.press_row("Look again");
    r.later_all();
    assert_eq!(labels(r.ui()), ["Look again", "Not now"]);
    assert!(said(&r).contains("No repository is on. Settings lists them."));

    // An engine without the method, and one that is busy.
    let mut r = rig(vec![]);
    r.e.lookup = None;
    open(&mut r);
    assert_eq!(labels(r.ui()), ["Look again", "Not now"]);
    assert!(said(&r).contains("This engine can't look for missing plugins yet."), "{}", said(&r));
    r.e.lookup = Some(json!({"plugins": [], "repositories": [{"name": "Example", "read": true, "error": ""}]}));
    r.press_row("Look again");
    r.later_all();
    assert!(said(&r).contains("Every plugin of this Performance is here."), "{}", said(&r));

    // Closed while it looks: the late answer changes nothing.
    let mut r = rig(vec![not_found("org.example.a", "notFound", "", "")]);
    r.c.missing_for(vec![]);
    r.settle();
    assert_eq!(r.c.back(), Outcome::Back);
    r.later_all();
    assert_eq!(r.c.path(), ["Library", "Performances"]);
    // Opened again meanwhile: only the answer to its own lookup is its.
    r.e.job_polls = 0;
    r.c.missing_for(vec![]);
    r.settle();
    r.c.back();
    r.c.missing_for(vec![]);
    r.settle();
    let own = r.waiting.pop().unwrap();
    r.later();
    assert_eq!(labels(r.ui()), ["Looking for them…", "Not now"]);
    r.waiting.push(own);
    r.later_all();
    assert_eq!(labels(r.ui()), ["org.example.a", "Look again", "Not now"]);
}

// The whole way in the shell with the dial and buttons only: the Parts list offers the page while a plugin is not here, Not
// now goes back there, and Reload asks for the Performance again.
#[test]
fn the_parts_list_opens_it_and_it_goes_back_there() {
    let mut s = Shelf::new("missing-plugins");
    s.e.lookup = Some(json!({"plugins": [not_found("org.example.a", "installed", "", "")], "repositories": [{"name": "Example", "read": true, "error": ""}]}));
    let ui = s.ui();
    let tools = |ui: &Shell| ui.global::<crate::PartsState>().get_tools().iter().map(|t| t.label.to_string()).collect::<Vec<_>>();
    let status = |s: &mut Shelf, failures: serde_json::Value| {
        s.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.1, "audioDevice": "null", "failures": failures}})));
        s.f.pump();
        s.serve();
    };
    shell::goto(shell::Screen::Parts);
    s.serve();
    status(&mut s, json!([{"node": 3, "name": "Rhodes", "reason": "org.example.a 1.0.0 refused its saved state (no); its place and saved state are kept"}]));
    assert_eq!(tools(&ui).last().unwrap(), "Panel", "one that is here has nothing to look for");
    status(&mut s, json!([{"node": 4, "name": "Felt Keys", "reason": stands("org.example.a")}]));
    assert_eq!(tools(&ui).last().unwrap(), "Find missing");
    let open = |s: &mut Shelf| {
        shell::act(Action::End(1)); // the last button
        shell::act(Action::Confirm(None));
        s.serve();
        assert_eq!(s.ui().get_screen(), shell::Screen::Library as i32);
        assert_eq!(labels(&s.ui()), ["Felt Keys", "Reload the Performance", "Look again", "Not now"]);
    };
    let press = |s: &mut Shelf, label: &str| {
        for _ in 0..8 {
            if rows(&s.ui()).iter().any(|r| r.cursor && r.label.as_str() == label) {
                shell::act(Action::Confirm(None));
                return s.serve();
            }
            shell::act(Action::Move { pane: None, by: 1 });
        }
        panic!("{label} not reached");
    };
    open(&mut s);
    press(&mut s, "Not now");
    assert_eq!(ui.get_screen(), shell::Screen::Parts as i32);
    assert!(!s.e.methods().iter().any(|m| m == "performance.reload" || m == "packages.install"));
    open(&mut s);
    press(&mut s, "Reload the Performance");
    assert_eq!(ui.get_screen(), shell::Screen::Parts as i32);
    assert!(s.e.methods().iter().any(|m| m == "performance.reload"), "{:?}", s.e.methods());
    // Here now: the button goes, and the cursor on it moves to the last one left.
    shell::act(Action::End(1));
    status(&mut s, json!([]));
    assert_eq!(tools(&ui).last().unwrap(), "Panel");
    assert!(ui.global::<crate::PartsState>().get_tools().iter().last().unwrap().cursor);
}
