// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Backup page (ui/SETTINGS-APP.md Bk; RFC 0038) against the fake engine: every step by the dial and a
//! press, the requests each sends, and what the page says of how a job ended.

use super::library::{info, labels, value_of};
use super::settings::{folder, wrapped, Rig};
use super::settings_fake::Settings as Fake;
use crate::settings_app::{Id, Outcome};
use serde_json::{json, Value};

const PASS: &str = "correct horse battery";

/// The Backup page on a desktop, its chooser starting in a folder with one in it, "Drive".
fn backup(name: &str) -> (Rig, std::path::PathBuf) {
    let mut e = Fake::new();
    e.backup_passphrase = PASS.into();
    e.backup_holds = json!({
        "folder": "", "profile": "desktop", "platform": "macos-arm64", "performances": 3, "sounds": 2, "setlists": 1, "items": 0, "takes": 4, "samples": 5, "apps": 1, "settings": 6, "bytes": 3_000_000,
        "packages": [{"id": "org.example.piano", "name": "Piano", "version": "1.2", "repository": "", "here": false}, {"id": "org.example.organ", "name": "Organ", "version": "1.0", "repository": "", "here": true}],
        "secrets": true, "otherModel": ["audio.json"], "trusted": ["Friend"], "repositories": ["https://friend.example.org"], "leftOut": [],
    });
    let mut r = Rig::new(name, None, e);
    let dir = std::fs::canonicalize(&r.config).unwrap().join("chooser");
    std::fs::create_dir_all(dir.join("Drive")).unwrap();
    r.c.set_files_dir(dir.clone());
    r.page(Id::Backup);
    (r, dir.join("Drive"))
}

fn choose_drive(r: &mut Rig) -> Outcome {
    r.press_row("Drive");
    r.press_row("Choose this folder")
}

fn review(name: &str) -> (Rig, std::path::PathBuf) {
    let (mut r, drive) = backup(name);
    r.press_row("Restore");
    choose_drive(&mut r);
    r.later_all();
    assert_eq!(r.c.path(), ["Settings", "Backup", "Restore"]);
    (r, drive)
}

fn says(r: &Rig, text: &str) -> bool {
    info(r.ui()).join(" ").contains(text)
}

// A backup without the keys: a folder chosen, the job asked for and polled, how far it is, and how it ended.
#[test]
fn a_backup_is_a_folder_chosen_and_a_wait() {
    let (mut r, drive) = backup("backup-plain");
    assert_eq!(labels(r.ui()), ["Back up", "Include signing keys", "Encrypt everything", "Restore"]);
    assert!(says(&r, "The rest is not encrypted"), "{:?}", info(r.ui()));
    r.press_row("Back up");
    assert_eq!(r.c.path(), ["Settings", "Backup", "Back up to"]);
    assert_eq!(choose_drive(&mut r), Outcome::Stay, "no passphrase without the keys");
    assert_eq!(r.e.called("system.backup"), [json!({"folder": drive.to_string_lossy(), "profile": "desktop"})]);
    assert_eq!(labels(r.ui()), ["Backing up", "Folder", "Cancel"]);
    r.act(crate::nav::Action::Confirm(None));
    assert!(r.e.called("system.backupCancel").is_empty(), "a second press where the folder was chosen cancels nothing");
    assert_eq!(value_of(r.ui(), "Backing up"), "50%");
    assert_eq!(r.delayed.iter().map(|d| d.0.as_str()).collect::<Vec<_>>(), ["system.backupJob"], "asked again later, not at once");
    r.later_all();
    assert_eq!(labels(r.ui()), ["Back up", "Include signing keys", "Encrypt everything", "Restore"]);
    assert!(says(&r, "Backed up") && says(&r, "Without signing keys") && says(&r, "new-file.json"), "{:?}", info(r.ui()));
}

// With the keys: the passphrase is asked for, a short one again, and it goes with the request; canceled, nothing is asked.
#[test]
fn signing_keys_go_with_a_passphrase() {
    let (mut r, _) = backup("backup-keys");
    r.press_row("Include signing keys");
    r.press_row("Back up");
    assert_eq!(choose_drive(&mut r), Outcome::Prompt("Passphrase for the signing keys".into(), String::new()));
    r.c.not_entered();
    r.settle();
    assert!(r.e.called("system.backup").is_empty());
    r.press_row("Back up");
    choose_drive(&mut r);
    r.type_text("short");
    assert_eq!(r.prompt.take(), Some(("At least 8 characters".into(), String::new())));
    assert!(r.e.called("system.backup").is_empty());
    r.type_text(PASS);
    assert_eq!(r.e.called("system.backup")[0]["passphrase"], PASS);
    r.later_all();
    assert!(says(&r, "With 2 signing keys"), "{:?}", info(r.ui()));
    assert!(!says(&r, PASS));
}

// A restore: the backup is read and shown before anything is asked to change, then a question, then the passphrase.
#[test]
fn a_restore_is_reviewed_then_confirmed() {
    let (mut r, drive) = review("backup-restore");
    assert_eq!(r.e.called("system.restoreRead"), [json!({"folder": drive.to_string_lossy(), "profile": "desktop"})]);
    assert_eq!((value_of(r.ui(), "Performances").as_str(), value_of(r.ui(), "Takes").as_str()), ("3", "4"));
    assert!(says(&r, "Piano") && !says(&r, "Organ"), "only the packages not here: {:?}", info(r.ui()));
    assert!(says(&r, "Friend") && says(&r, "https://friend.example.org") && says(&r, "audio.json"), "{:?}", info(r.ui()));
    r.press_row("Restore");
    assert!(r.notice.as_ref().unwrap().1.contains("that are here stay"));
    r.answer_notice("Cancel");
    r.press_row("Replace settings and app data");
    r.press_row("Restore");
    assert!(r.notice.as_ref().unwrap().1.contains("are replaced"));
    r.answer_notice("Restore");
    assert!(r.e.called("system.restore").is_empty(), "the passphrase first");
    assert_eq!(r.prompt.take().unwrap().0, "The backup's passphrase");
    r.type_text(PASS);
    assert_eq!(r.e.called("system.restore"), [json!({"folder": drive.to_string_lossy(), "profile": "desktop", "settings": true, "passphrase": PASS})]);
    r.later_all();
    assert_eq!(labels(r.ui()), ["Back up", "Include signing keys", "Encrypt everything", "Restore"]);
    assert!(says(&r, "Restart Oscairn to finish"), "{:?}", info(r.ui()));
    assert!(says(&r, "1 package it names is not here") && says(&r, "Restore packages on the Available page"), "{:?}", info(r.ui()));
}

// A wrong passphrase is said, and can be typed again or left: the keys are then not asked for.
#[test]
fn a_wrong_passphrase_can_be_typed_again_or_left() {
    let (mut r, _) = review("backup-wrong");
    r.press_row("Restore");
    r.answer_notice("Restore");
    r.type_text("not the passphrase");
    r.later_all();
    assert_eq!(r.notice.as_ref().unwrap().0, "Wrong passphrase");
    r.prompt = None;
    r.answer_notice("Try again");
    assert_eq!(r.prompt.take().unwrap().0, "The backup's passphrase");
    r.type_text("still not it");
    r.later_all();
    r.answer_notice("Restore without the keys");
    r.later_all();
    let asked: Vec<Value> = r.e.called("system.restore").iter().map(|p| p["passphrase"].clone()).collect();
    assert_eq!(asked, [json!("not the passphrase"), json!("still not it"), Value::Null]);
    assert!(says(&r, "Restart Oscairn to finish"));
}

// All of it encrypted: the passphrase is asked for whatever the keys' switch says, and `encrypt` goes with the request.
// A folder whose backup has another passphrase is said, typed again or left.
#[test]
fn everything_is_encrypted_with_a_passphrase() {
    let (mut r, drive) = backup("backup-encrypt");
    r.press_row("Encrypt everything");
    assert_eq!(value_of(r.ui(), "Signing keys"), "Included");
    r.press_row("Signing keys");
    assert_eq!(value_of(r.ui(), "Signing keys"), "Included", "no switch while all of it is");
    r.press_row("Back up");
    assert!(!says(&r, "The rest is not encrypted"));
    assert_eq!(choose_drive(&mut r), Outcome::Prompt("Passphrase for the backup".into(), String::new()));
    r.type_text(PASS);
    assert_eq!(r.e.called("system.backup"), [json!({"folder": drive.to_string_lossy(), "profile": "desktop", "passphrase": PASS, "encrypt": true})]);
    r.later_all();
    assert!(says(&r, "All of it is encrypted, with 2 signing keys"), "{:?}", info(r.ui()));
    r.e.backup_encrypted = true;
    r.press_row("Back up");
    choose_drive(&mut r);
    r.type_text("another passphrase");
    r.later_all();
    let (title, why, choices) = r.notice.clone().unwrap();
    assert!(title == "Wrong passphrase" && why.contains("Nothing was changed"), "{why}");
    assert_eq!(choices, ["Try again", "Cancel"]);
    r.prompt = None;
    r.answer_notice("Try again");
    assert_eq!(r.prompt.take().unwrap().0, "The backup's passphrase");
    r.type_text(PASS);
    assert_eq!(r.e.called("system.backup").last().unwrap()["passphrase"], PASS);
    r.later_all();
    r.press_row("Encrypt everything");
    assert_eq!(value_of(r.ui(), "Include signing keys"), "Off", "as it was");
}

// An encrypted backup asks for its passphrase to be read, a wrong one again, and its restore does not ask a second time.
#[test]
fn an_encrypted_backup_is_opened_once() {
    for keys in [true, false] {
        let (mut r, drive) = backup("backup-encrypted");
        r.e.backup_encrypted = true;
        r.press_row("Restore");
        choose_drive(&mut r);
        r.later_all();
        assert_eq!(r.prompt.take().unwrap().0, "The backup's passphrase");
        r.type_text("not the passphrase");
        r.later_all();
        assert_eq!(r.notice.as_ref().unwrap().2, ["Try again", "Cancel"]);
        r.answer_notice("Try again");
        r.prompt = None;
        r.type_text(PASS);
        r.later_all();
        assert_eq!(value_of(r.ui(), "Performances"), "3", "read, and reviewed");
        if !keys {
            r.press_row("Restore signing keys");
        }
        r.press_row("Restore");
        r.answer_notice("Restore");
        assert!(r.prompt.is_none(), "the passphrase is known");
        assert_eq!(r.e.called("system.restore"), [json!({"folder": drive.to_string_lossy(), "profile": "desktop", "settings": false, "passphrase": PASS, "keys": keys})]);
        r.later_all();
        assert!(says(&r, "Restart Oscairn to finish"), "{:?}", info(r.ui()));
        // The next backup read starts without it.
        r.press_row("Restore");
        choose_drive(&mut r);
        assert_eq!(r.e.called("system.restoreRead").last().unwrap().get("passphrase"), None);
    }
}

// The passphrase that opened nothing is not kept for another backup, whose keys ask for their own.
#[test]
fn a_wrong_passphrase_is_forgotten_with_its_backup() {
    let (mut r, _) = backup("backup-forgets");
    r.e.backup_encrypted = true;
    r.press_row("Restore");
    choose_drive(&mut r);
    r.later_all();
    r.prompt = None;
    r.type_text("not the passphrase");
    r.later_all();
    r.answer_notice("Cancel");
    r.e.backup_encrypted = false;
    r.press_row("Restore");
    choose_drive(&mut r);
    r.later_all();
    r.press_row("Restore");
    r.answer_notice("Restore");
    assert_eq!(r.prompt.take().unwrap().0, "The backup's passphrase");
    assert!(r.e.called("system.restore").is_empty());
}

// A job can be canceled by its row, a failure is said, a refusal too, and Back closes a level at a time.
#[test]
fn jobs_are_canceled_and_failures_said() {
    let (mut r, _) = backup("backup-cancel");
    r.press_row("Back up");
    choose_drive(&mut r);
    r.press_row("Cancel");
    r.press_row("Cancel");
    assert_eq!(r.e.called("system.backupCancel"), [json!({"job": 1})], "once");
    r.later_all();
    assert!(says(&r, "Backup canceled"), "{:?}", info(r.ui()));
    r.e.backup_fails = "not enough room".into();
    r.press_row("Back up");
    choose_drive(&mut r);
    r.later_all();
    assert_eq!(r.danger_lines(), wrapped("not enough room"));
    r.e.fail = vec![("system.backup".into(), "Stop the transport first".into())];
    r.press_row("Back up");
    choose_drive(&mut r);
    assert_eq!(r.danger_lines(), wrapped("Stop the transport first"));
    assert_eq!(labels(r.ui()).len(), 4, "the page is usable again");
    r.press_row("Restore");
    assert_eq!(r.c.back(), Outcome::Stay, "Back closes the chooser");
    assert_eq!(r.c.path(), ["Settings", "Backup"]);
    assert_eq!(r.c.back(), Outcome::Back);
}

// A backup with no keys offers none, and restoring it asks for no passphrase.
#[test]
fn a_backup_without_keys_asks_no_passphrase() {
    let (mut r, _) = backup("backup-no-keys");
    r.e.backup_holds["secrets"] = false.into();
    r.press_row("Restore");
    choose_drive(&mut r);
    r.later_all();
    assert_eq!(value_of(r.ui(), "Signing keys"), "Not in this backup");
    r.press_row("Restore");
    r.answer_notice("Restore");
    assert!(r.prompt.is_none());
    assert!(r.e.called("system.restore")[0].get("passphrase").is_none());
}

// The settings and themes of a restore waiting for this start are here before the theme is read, by the restore's rule.
#[test]
fn a_waiting_restores_settings_are_taken_at_the_start() {
    for (replace, theme) in [(true, "theirs"), (false, "mine")] {
        let root = folder(&format!("backup-start-{replace}"));
        let (data, config) = (root.join("data"), root.join("config"));
        let put = |path: std::path::PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let read = |path: std::path::PathBuf| std::fs::read_to_string(path).ok();
        put(config.join("appearance.txt"), "mine");
        let stage = data.join(".restore");
        put(stage.join("files/Settings/appearance.txt"), "theirs");
        put(stage.join("files/Settings/start.txt"), "library");
        put(stage.join("files/Settings/audio.json"), "{}");
        put(stage.join("files/themes/night/theme.json"), "{}");
        crate::settings::take_restored(&data, &config);
        assert_eq!(read(config.join("start.txt")), None, "a stage with no mark is not a restore");
        put(stage.join("ready.json"), &json!({"settings": replace}).to_string());
        // A factory reset waits too: the engine does it first, so what was taken now would be removed again.
        oscairn_factory_reset::request(&data, Some(oscairn_factory_reset::Mode::Settings)).unwrap();
        crate::settings::take_restored(&data, &config);
        assert!(stage.join("files/Settings/start.txt").is_file() && !config.join("start.txt").exists());
        oscairn_factory_reset::request(&data, None).unwrap();
        crate::settings::take_restored(&data, &config);
        assert_eq!(read(config.join("appearance.txt")).as_deref(), Some(theme));
        assert_eq!(read(config.join("start.txt")).as_deref(), Some("library"));
        assert!(config.join("themes/night/theme.json").is_file());
        assert!(stage.join("files/Settings/audio.json").is_file() && !config.join("audio.json").exists(), "the engine's is left to it");
    }
}
