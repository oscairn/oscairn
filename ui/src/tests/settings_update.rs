// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Update page (ui/SETTINGS-APP.md U; RFC 0028, #219) against the fake engine, by the dial and a press.

use super::library::{info, labels, rows, value_of};
use super::settings::{wrapped, Rig};
use super::settings_fake::Settings as Fake;
use crate::settings_app::Id;
use serde_json::{json, Value};

const LABELS: [&str; 6] = ["Version", "Check online", "Check USB drive", "Install update", "Go back", "Next power-on"];

/// The page on the keyboard, running 1.0.0, each word asked for doing what `does` says.
fn update(name: &str, state: Value, does: Value) -> Rig {
    let mut e = Fake::null();
    let mut all = json!({"did": "status", "error": "", "available": "", "skipped": [], "running": "1.0.0", "next": "", "previous": "", "failed": "", "blocked": ""});
    for (k, v) in state.as_object().unwrap() {
        all[k] = v.clone();
    }
    e.update = Some(all);
    e.update_does = does.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut r = Rig::new(name, Some("fantom-07"), e);
    r.page(Id::Update);
    r
}

/// The words asked for since the page opened, its own status left out.
fn asked(r: &Rig) -> Vec<String> {
    r.e.called("system.update").iter().filter_map(|p| p["do"].as_str()).filter(|w| *w != "status").map(String::from).collect()
}

fn values(r: &Rig) -> Vec<String> {
    rows(r.ui()).iter().map(|x| x.value.to_string()).collect()
}

/// The rows that wait, and those that cannot be pressed.
fn busy(r: &Rig) -> Vec<String> {
    rows(r.ui()).iter().filter(|x| x.busy).map(|x| x.label.to_string()).collect()
}

fn off(r: &Rig) -> Vec<String> {
    rows(r.ui()).iter().filter(|x| x.off).map(|x| x.label.to_string()).collect()
}

fn says(r: &Rig, text: &str) -> bool {
    info(r.ui()).join(" ").contains(text)
}

// Online: a release found, asked first, installed while the row waits calmly, then ready for the next power-on.
#[test]
fn an_update_is_found_online_asked_first_and_waited_for() {
    let mut r = update("update-online", json!({}), json!({"check": {"available": "1.1.0"}, "download": {"next": "1.1.0"}}));
    assert_eq!(labels(r.ui()), LABELS);
    assert_eq!((value_of(r.ui(), "Version").as_str(), busy(&r)), ("Working...", vec!["Version".to_string()]), "until the first answer");
    r.later_all();
    assert_eq!(values(&r), ["1.0.0", " ›", " ›", "None found", "No earlier version", "No change"]);
    assert_eq!(off(&r), ["Install update", "Go back"]);
    r.press_row("Install update");
    assert!(r.notice.is_none() && asked(&r).is_empty(), "nothing found, nothing to install");

    r.press_row("Check online");
    assert_eq!((value_of(r.ui(), "Check online").as_str(), busy(&r)), ("Checking...", vec!["Check online".to_string()]));
    assert!(r.danger_lines().is_empty(), "a wait is no fault");
    r.press_row("Check USB drive");
    assert_eq!(asked(&r), ["check"], "one at a time");
    r.later_all();
    assert_eq!((labels(r.ui()), value_of(r.ui(), "Install update").as_str()), (LABELS.map(String::from).to_vec(), "1.1.0 ›"), "no row moved");

    r.press_row("Install update");
    assert_eq!(r.notice.as_ref().unwrap().0, "Install 1.1.0?");
    r.answer_notice("Cancel");
    assert_eq!(asked(&r), ["check"], "nothing before it is confirmed");
    r.press_row("Install update");
    r.answer_notice("Install");
    assert_eq!(asked(&r), ["check", "download"]);
    assert_eq!((value_of(r.ui(), "Install update").as_str(), busy(&r)), ("Installing...", vec!["Install update".to_string()]));
    // Left and opened again meanwhile: still installing, and asked about once at a time.
    r.page(Id::About);
    r.page(Id::Update);
    assert_eq!(busy(&r), ["Install update"]);
    r.later_all();
    assert_eq!(asked(&r), ["check", "download"]);
    assert_eq!((value_of(r.ui(), "Next power-on").as_str(), value_of(r.ui(), "Install update").as_str(), busy(&r).len()), ("1.1.0", "None found", 0));
    assert!(says(&r, "turn the power off and on") && r.danger_lines().is_empty(), "{:?}", info(r.ui()));
}

// A USB drive: what it holds is installed from it, and why its other files are not taken is said.
#[test]
fn an_update_is_found_on_a_drive() {
    let mut r = update("update-drive", json!({}), json!({"look": {"skipped": ["/run/media/sda1/old.oupdate: 0.9.0 is not newer than what runs"]}, "usb": {"error": "the update does not unpack: tar failed"}}));
    r.later_all();
    r.press_row("Check USB drive");
    r.later_all();
    assert_eq!(value_of(r.ui(), "Check USB drive"), "Nothing newer ›");
    assert!(says(&r, "old.oupdate") && r.danger_lines().is_empty(), "{:?}", info(r.ui()));
    r.e.update_does[0].1 = json!({"available": "1.1.0"});
    r.press_row("Check USB drive");
    r.later_all();
    r.press_row("Install update");
    r.answer_notice("Install");
    r.later_all();
    assert_eq!(asked(&r), ["look", "look", "usb"], "from the drive, not the network");
    assert_eq!(r.danger_lines(), wrapped("the update does not unpack: tar failed"));
    assert_eq!((value_of(r.ui(), "Install update").as_str(), value_of(r.ui(), "Next power-on").as_str()), ("1.1.0 ›", "No change"), "it can be tried again");
}

// The version before: asked first, then the next to start.
#[test]
fn the_version_before_can_be_gone_back_to() {
    let mut r = update("update-back", json!({"previous": "0.9.0"}), json!({"previous": {"next": "0.9.0", "previous": ""}}));
    r.later_all();
    r.press_row("Go back");
    assert_eq!(r.notice.as_ref().unwrap().0, "Go back to 0.9.0?");
    r.answer_notice("Cancel");
    assert!(asked(&r).is_empty());
    r.press_row("Go back");
    r.answer_notice("Go back");
    assert_eq!((asked(&r), busy(&r)), (vec!["previous".to_string()], vec!["Go back".to_string()]));
    r.later_all();
    assert_eq!((value_of(r.ui(), "Next power-on").as_str(), value_of(r.ui(), "Go back").as_str()), ("0.9.0", "No earlier version"));
}

// Content still inside the system (#220): it can look, not install, and says why. A version that did not start is said calmly.
#[test]
fn what_cannot_be_installed_is_said_before_it_is_tried() {
    let state = json!({"previous": "0.9.0", "blocked": "the user's content is inside the system", "failed": "1.1.0: it did not start"});
    let mut r = update("update-blocked", state, json!({"check": {"available": "1.2.0"}}));
    r.later_all();
    r.press_row("Check online");
    r.later_all();
    assert_eq!((value_of(r.ui(), "Install update").as_str(), off(&r)), ("1.2.0 ›", vec!["Install update".to_string(), "Go back".into()]));
    r.press_row("Install update");
    r.press_row("Go back");
    assert!(r.notice.is_none());
    assert_eq!(asked(&r), ["check"]);
    assert!(says(&r, "content is inside the system") && says(&r, "1.1.0: it did not start") && r.danger_lines().is_empty(), "{:?}", info(r.ui()));
}

// No updater, and one that ended while it was asked: said, never a wait without end, and gone once it answers again.
#[test]
fn an_updater_that_is_not_there_is_said() {
    let mut r = update("update-none", json!({}), json!({}));
    r.later_all();
    r.press_row("Check online");
    r.e.fail = vec![("system.update".into(), "the program that installs them is not running".into())];
    r.later_all();
    assert_eq!(busy(&r).len(), 0);
    assert_eq!(r.danger_lines(), wrapped("the program that installs them is not running"));
    r.e.fail.clear();
    r.page(Id::About);
    r.page(Id::Update);
    r.later_all();
    assert!(r.danger_lines().is_empty() && value_of(r.ui(), "Version") == "1.0.0");
    r.e.update = None;
    r.press_row("Check online");
    assert_eq!(r.danger_lines(), wrapped("This engine cannot install updates."));
}
