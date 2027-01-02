// SPDX-License-Identifier: AGPL-3.0-or-later
//! Installing an archive and exporting an item (ui/LIBRARY-APP.md D1 to D3, D12, C8) against the fake engine: the file
//! chooser over a real folder, the install choices and the warnings for code from an unknown source, the export's
//! choices and signature, a file written over only once the new one is written.

use super::library::*;
use super::library_items::options_for;
use super::*;
use crate::library::Outcome;
use crate::client::Error;
use crate::menu;

/// The id of the choice at `path` in a menu's items, through its submenus.
pub fn pick(items: &[menu::Item], path: &[&str]) -> usize {
    let found = items.iter().find(|i| i.label == path[0] || i.label.starts_with(&format!("{} ", path[0])) && path.len() == 1).unwrap_or_else(|| panic!("{} in {:?}", path[0], items.iter().map(|i| &i.label).collect::<Vec<_>>()));
    match &found.kind {
        menu::Kind::Choice(id) => *id,
        menu::Kind::Sub(inner) => pick(inner, &path[1..]),
        menu::Kind::Head => panic!("{} is a heading", path[0]),
    }
}

pub fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oscairn-ui-lib-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn archive(kind: &str, items: &[(&str, &str, &str)], code: serde_json::Value) -> serde_json::Value {
    json!({"id": "friend-pack", "name": "Friend Pack", "kind": kind,
        "items": items.iter().map(|(k, id, name)| json!({"kind": k, "id": id, "name": name})).collect::<Vec<_>>(),
        "code": code, "signer": {"kind": "archive", "name": "", "version": "", "platform": "", "status": "trusted", "key": "0123456789abcdef", "keyName": "Quill", "publicKey": ""},
        "license": "CC0", "source": {"url": "https://example.org/pack", "revision": "v1"}})
}

/// The menu entry that exports an item (actions.rs).
const EXPORT: usize = 8;

/// The chooser opened on `dir` by Install... then File.
fn open_chooser(r: &mut Rig, dir: &std::path::Path) {
    r.c.set_files_dir(dir.to_path_buf());
    r.tool("Install");
    let (_, items) = r.c.take_menu().expect("the Install menu");
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Package Manager", "File"], "exactly two ways");
    r.c.chosen(2);
}

// Install... is Catalog and File; File is the chooser over the folder, which lists the folders and the .olib files; a file
// chosen has its contents read (`library.contents`) and the choices are asked.
#[test]
fn a_file_is_chosen_and_its_contents_asked_about() {
    let dir = folder("install");
    std::fs::write(dir.join("pack.olib"), b"x").unwrap();
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    std::fs::create_dir(dir.join("Songs")).unwrap();
    let mut r = Rig::new(library());
    r.e.archives = vec![(dir.join("pack.olib").display().to_string(), archive("library", &[("performance", "x1", "Dawn Pad"), ("sound", "x2", "Warm Bass"), ("performance", "x3", "Dusk Lead")], json!([])))];
    open_chooser(&mut r, &dir);
    assert_eq!(labels(r.ui()), ["‹ Up", "Songs", "pack.olib"]);
    assert_eq!(r.c.path()[2], "Install a library, an exported Performance or Sound, or a plugin package");
    r.e.calls.clear();
    r.press_row("pack.olib");
    assert_eq!(r.e.methods(), ["library.contents"]);
    assert_eq!(r.e.called("library.contents"), [json!({"file": dir.join("pack.olib").display().to_string()})]);
    // The choices are a modal over the list (#990): the destination a toggle outside its rows, a library archive
    // locked by default; Performances first, then Sounds; Cancel and Install at its foot, the cursor on Install.
    let ui = r.ui().clone_strong();
    let pre = ui.global::<crate::PreinstallState>();
    assert_eq!(stops(r.ui()), ["Import to My Library (editable)", "Install as Locked Pack", "Dawn Pad", "Dusk Lead", "Warm Bass", "Cancel", "Install"]);
    assert!(!pre.get_own(), "a library archive goes in locked");
    assert_eq!(pre.get_cursor(), 4, "the cursor starts on Install");
    let items: Vec<crate::SettingData> = pre.get_rows().iter().collect();
    assert!(items.iter().all(|x| x.on && x.switch), "every item ticked, as a checkbox");
    assert_eq!(items[0].value.to_string(), "Performance");
    assert_eq!(pre.get_contents_head().as_str(), "Contents: 2 Performances · 1 Sound");
    assert_eq!(pre.get_title().as_str(), "Install Friend Pack");
    let text = preinstall_text(r.ui());
    assert!(text.contains("pack.olib  ·  Signed by Quill (0123 4567 89ab cdef), a key you trust"), "{text}");
    assert!(text.contains("CC0") && text.contains("Source: https://example.org/pack at v1"), "{text}");
    assert_eq!(r.c.path(), ["Library", "Performances"], "the list stays under it");
    // Everything ticked is all of it: an empty list. A press goes to Install, where the cursor starts.
    r.e.calls.clear();
    r.act(Action::Confirm(None));
    assert!(!pre.get_open(), "the modal closes as the install goes");
    assert_eq!(r.e.called("library.install"), [json!({"file": dir.join("pack.olib").display().to_string(), "asLibrary": true, "items": [], "acceptUnsignedCode": false})]);
    assert_eq!(footer(r.ui()).0, "Installed 3.");
    assert!(r.c.take_rescan_plugins(), "installing an .olib triggers a plugin rescan (#1008)");
    assert!(!r.c.take_rescan_plugins(), "rescan flag is consumed once");
    assert_eq!(r.c.path(), ["Library", "Performances"], "back on the list");
    assert!(labels(r.ui()).contains(&"Dawn Pad".to_string()) && value_of(r.ui(), "Dawn Pad") == "Locked");
    assert!(r.e.methods().contains(&"library.libraries".to_string()), "the libraries read again: {:?}", r.e.methods());
}

// Which items go and how: own or locked, a choice of some; none ticked is said; the ones already here are counted.
#[test]
fn the_choices_make_the_request() {
    let dir = folder("choices");
    std::fs::write(dir.join("pack.olib"), b"x").unwrap();
    let mut r = Rig::new(library());
    r.e.archives = vec![(dir.join("pack.olib").display().to_string(), archive("performance", &[("performance", "x1", "Dawn Pad"), ("performance", "p4", "Brass Corner"), ("sound", "x2", "Warm Bass")], json!([])))];
    open_chooser(&mut r, &dir);
    r.press_row("pack.olib");
    // An exported item is installed as the user's own by default; the toggle says what each does.
    let ui = r.ui().clone_strong();
    let pre = ui.global::<crate::PreinstallState>();
    assert!(pre.get_own());
    assert!(pre.get_helper().contains("to edit"), "{}", pre.get_helper());
    r.press_choice("Install as Locked Pack");
    assert!(!pre.get_own() && pre.get_helper().contains("locked"), "{}", pre.get_helper());
    r.press_choice("Import to My Library (editable)");
    // Untick two: one is asked for.
    r.press_choice("Brass Corner");
    r.press_choice("Warm Bass");
    r.e.calls.clear();
    r.press_choice("Install");
    assert_eq!(r.e.called("library.install")[0]["items"], json!(["x1"]));
    assert_eq!(r.e.called("library.install")[0]["asLibrary"], false);
    // None ticked.
    open_chooser(&mut r, &dir);
    r.press_row("pack.olib");
    for name in ["Dawn Pad", "Brass Corner", "Warm Bass"] {
        r.press_choice(name);
    }
    r.e.calls.clear();
    r.press_choice("Install");
    assert!(r.e.calls.is_empty());
    assert_eq!((pre.get_note().as_str(), pre.get_note_warn()), ("Choose at least one item.", true), "said at the modal's foot");
    r.press_choice("Cancel");
    assert!(!pre.get_open());
    assert_eq!(r.c.path(), ["Library", "Performances"], "Cancel closes the choices, as the JUCE dialog's does");
    // Back cancels too.
    open_chooser(&mut r, &dir);
    r.press_row("pack.olib");
    r.act(Action::Cancel(None));
    assert!(!pre.get_open() && r.e.called("library.install").is_empty());
    // The ones already here are counted.
    open_chooser(&mut r, &dir);
    r.press_row("pack.olib");
    r.press_choice("Install");
    assert!(footer(r.ui()).0.starts_with("Installed 1, 2 already here."), "{}", footer(r.ui()).0);
}

// Code from an unknown source is said and the button says "Install anyway"; unsigned code too; a revoked key's is
// listed as not installed; a package of plugins offers no choice of how.
#[test]
fn code_from_an_unknown_source_is_warned_about() {
    let dir = folder("code");
    std::fs::write(dir.join("synth.olib"), b"x").unwrap();
    let code = json!([
        {"kind": "clap", "name": "Fuzz", "version": "1.2", "platform": "linux-arm64", "status": "unknown", "key": "aaaabbbbccccdddd", "keyName": "", "publicKey": "pub"},
        {"kind": "clap", "name": "Hiss", "version": "0.1", "platform": "macos-arm64", "status": "unsigned", "key": "", "keyName": "", "publicKey": ""},
        {"kind": "clap", "name": "Old", "version": "3", "platform": "linux-arm64", "status": "revoked", "key": "1111222233334444", "keyName": "Pebble", "publicKey": "pub2"},
        {"kind": "clap", "name": "Fine", "version": "1", "platform": "linux-arm64", "status": "trusted", "key": "9999888877776666", "keyName": "Quill", "publicKey": "pub3"}]);
    let mut r = Rig::new(library());
    r.e.archives = vec![(dir.join("synth.olib").display().to_string(), archive("plugin", &[], code))];
    open_chooser(&mut r, &dir);
    r.press_row("synth.olib");
    assert_eq!(stops(r.ui()), ["Install exact versions", "Cancel", "Install anyway"], "a plugin package has no choice of how, exact-versions toggle and foot");
    let ui = r.ui().clone_strong();
    let pre = ui.global::<crate::PreinstallState>();
    assert_eq!(pre.get_cursor(), 3, "with unknown code the cursor starts on Cancel");
    let warnings: Vec<String> = pre.get_warnings().iter().map(|l| l.text.to_string()).collect();
    assert_eq!(warnings[0], "These plugins run code from an unknown source:", "kept in view above the list");
    let text = preinstall_text(r.ui());
    assert!(text.contains("These plugins run code from an unknown source:"), "{text}");
    assert!(text.contains("• Fuzz 1.2 (linux-arm64), signed by unknown key aaaabbbbccccdddd"), "{text}");
    assert!(text.contains("• Hiss 0.1 (macos-arm64), unsigned"), "{text}");
    assert!(text.contains("Signed by a revoked key, so not installed: • Old 3 (linux-arm64)"), "{text}");
    assert!(text.contains("Old 3 (linux-arm64): Signed by Pebble (1111 2222 3333 4444), which is revoked, not installed"), "{text}");
    assert!(!text.contains("• Fine"), "a trusted build is not warned about");
    r.e.calls.clear();
    r.press_choice("Install anyway");
    assert_eq!(r.e.called("library.install"), [json!({"file": dir.join("synth.olib").display().to_string(), "asLibrary": false, "items": [], "acceptUnsignedCode": true})]);
}

// An app in an archive asks before it goes in (#710): the engine's refusal brings the install prompt (the app's name, its
// publisher and its permissions in plain words, Network asked alone), and the same install goes again with the person's
// yes; declining installs nothing, and nothing is sent between the pages.
#[test]
fn an_app_in_an_archive_asks_what_it_may_do() {
    let dir = folder("app");
    std::fs::write(dir.join("gig.olib"), b"x").unwrap();
    let app = json!({"kind": "app", "id": "com.example.gig", "name": "Gig", "version": "1.0.0", "platform": "macos-arm64", "status": "trusted", "key": "0123456789abcdef", "keyName": "Quill", "publicKey": "pub", "permissions": ["library", "network"], "granted": null});
    for yes in [true, false] {
        let mut r = Rig::new(library());
        r.e.archives = vec![(dir.join("gig.olib").display().to_string(), archive("package", &[], json!([app])))];
        open_chooser(&mut r, &dir);
        r.press_row("gig.olib");
        r.e.calls.clear();
        r.press_choice("Install");
        let (title, message, choices) = r.c.take_notice().expect("the install prompt");
        assert_eq!((title.as_str(), choices.as_slice()), ("Install Gig?", ["Install".to_string(), "Cancel".to_string()].as_slice()));
        assert!(message.contains("Signed by Quill (0123 4567 89ab cdef), a key you trust") && message.contains("• Library: read and change your library") && message.contains("• Network: "), "{message}");
        assert_eq!(r.c.take_notice_warning(), "", "a trusted publisher is not marked");
        r.c.noticed(Some(0));
        r.settle();
        let (title, _, _) = r.c.take_notice().expect("Network asked alone");
        assert_eq!(title, "Allow Network for Gig?");
        assert_eq!(r.e.called("library.install").len(), 1, "nothing sent between the pages");
        r.c.noticed(Some(if yes { 0 } else { 1 }));
        r.settle();
        let sent = r.e.called("library.install");
        if yes {
            assert_eq!(sent[1], json!({"file": dir.join("gig.olib").display().to_string(), "asLibrary": true, "items": [], "acceptUnsignedCode": false, "grant": {"com.example.gig": {"version": "1.0.0", "key": "pub", "permissions": ["library", "network"]}}}));
            assert!(footer(r.ui()).0.starts_with("Installed"), "{:?}", footer(r.ui()));
        } else {
            assert_eq!(sent.len(), 1, "declined: not sent again");
            assert_eq!(footer(r.ui()).0, "Nothing installed.");
        }
    }
}

// A refusal is read by its structured reason, not by the app's name inside the words.
#[test]
fn an_install_refusal_reads_the_reason_not_the_words() {
    let dir = folder("reason");
    std::fs::write(dir.join("pack.olib"), b"x").unwrap();
    let path = dir.join("pack.olib").display().to_string();
    // An app named "unknown source" asking for permissions still brings the install prompt.
    let app = json!({"kind": "app", "id": "com.example.unknown", "name": "unknown source", "version": "1.0.0", "platform": "macos-arm64", "status": "trusted", "key": "0123456789abcdef", "keyName": "Quill", "publicKey": "pub", "permissions": ["play"], "granted": null});
    let mut r = Rig::new(library());
    r.e.archives = vec![(path.clone(), archive("package", &[], json!([app])))];
    open_chooser(&mut r, &dir);
    r.press_row("pack.olib");
    r.press_choice("Install");
    let (title, _, choices) = r.c.take_notice().expect("the install prompt");
    assert_eq!((title.as_str(), choices.as_slice()), ("Install unknown source?", ["Install".to_string(), "Cancel".to_string()].as_slice()));
    r.c.noticed(Some(1));
    r.settle();
    // An unknown-source refusal whose words contain "confirm what it may do" (the app's name) is not the install prompt.
    let named = json!({"kind": "app", "id": "com.example.confirm", "name": "confirm what it may do", "version": "1.0.0", "platform": "macos-arm64", "status": "unsigned", "key": "", "keyName": "", "publicKey": "", "permissions": ["play"], "granted": null});
    let mut r = Rig::new(library());
    r.e.archives = vec![(path, archive("library", &[("performance", "x1", "Dawn Pad")], json!([])))];
    r.e.install_error = Some(Error { code: -32005, message: "it runs code from an unknown source: confirm what it may do 1.0 (macos-arm64) unsigned; install it accepting unsigned code to go ahead".into(), data: json!({"reason": "unknown-source", "code": [named]}) });
    open_chooser(&mut r, &dir);
    r.press_row("pack.olib");
    r.press_choice("Install");
    assert!(r.c.take_notice().is_none(), "an unknown-source refusal is not the app permissions prompt");
    assert!(footer(r.ui()).0.contains("unknown source"), "{:?}", footer(r.ui()));
}

// Adding an optional part whose missing app waits for consent opens the install prompt and retries with `grant` (#718).
#[test]
fn add_part_refusal_opens_install_prompt_and_retries_with_grant() {
    let repo = "https://packages.oscairn.org";
    let app = json!({"kind": "app", "id": "com.example.gig", "name": "Gig", "version": "1.0.0", "platform": "macos-arm64", "status": "trusted", "key": "0123456789abcdef", "keyName": "Quill", "publicKey": "pub-key", "permissions": ["play", "system"], "granted": null});
    let mut r = Rig::new(library());
    r.e.repos = vec![(repo.into(), "Oscairn".into(), true)];
    r.e.repo_packages = vec![(repo.into(), Ok(vec![json!({"id": "com.example.gig-package", "name": "Gig", "versions": [{"version": "1.0.0", "sha256": ""}], "_code": [app]})]))];
    r.e.installed_packages = vec![json!({"id": "com.example.gig-package", "version": "1.0.0", "kind": "package", "repository": repo, "sha256": "", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false})];

    let ctx = crate::library::AddPartCtx { id: "com.example.gig-package".into(), part: "com.example.gig-package.examples".into(), grant: serde_json::Value::Null };
    // Declining installs nothing and sends no retry.
    r.c.add_package_part(ctx.clone());
    r.settle();
    r.later_all();
    let (title, _, choices) = r.c.take_notice().expect("the install prompt");
    assert_eq!((title.as_str(), choices.as_slice()), ("Install Gig?", ["Install".to_string(), "Cancel".to_string()].as_slice()));
    r.c.noticed(Some(1));
    r.settle();
    assert_eq!(r.e.called("packages.addPart").len(), 1, "declining sends no retry");

    // Accepting the main prompt and the `system` confirmation retries packages.addPart with the bound grant.
    r.c.add_package_part(ctx);
    r.settle();
    r.later_all();
    assert_eq!(r.c.take_notice().expect("the install prompt").0, "Install Gig?");
    r.c.noticed(Some(0));
    r.settle();
    let (sys_title, _, _) = r.c.take_notice().expect("the system permission page");
    assert!(sys_title.contains("Gig") || sys_title.contains("System") || sys_title.contains("system"), "{sys_title}");
    r.c.noticed(Some(0));
    r.settle();
    r.later_all();
    let calls = r.e.called("packages.addPart");
    assert_eq!(calls.len(), 3, "two initial attempts plus one retry with grant: {calls:?}");
    assert!(calls[0].get("grant").is_none());
    assert_eq!(calls[2], json!({"id": "com.example.gig-package", "part": "com.example.gig-package.examples", "grant": {"com.example.gig": {"version": "1.0.0", "key": "pub-key", "permissions": ["play", "system"]}}}));
    assert!(footer(r.ui()).0.contains("Gig 1.0.0 installed."), "{:?}", footer(r.ui()));
}

// A refusal of the engine, and an archive that cannot be read, are said in a question with one answer.
#[test]
fn an_archive_that_cannot_be_read_is_said() {
    let dir = folder("unreadable");
    std::fs::write(dir.join("bad.olib"), b"x").unwrap();
    let mut r = Rig::new(library());
    open_chooser(&mut r, &dir);
    r.press_row("bad.olib");
    let (title, message, choices) = r.c.take_notice().expect("an alert");
    assert_eq!((title.as_str(), choices.as_slice()), ("Not installed", ["OK".to_string()].as_slice()));
    assert!(message.contains("no such archive"), "{message}");
    assert_eq!(r.c.noticed(Some(0)), Outcome::Stay);
    assert_eq!(r.c.path()[0], "Library");
}

// Export... of an item: the chooser asks for a name and a place, then the choices; the archive goes where it was said, a
// Performance with its edited parts' Sounds when asked, signed only when a key is chosen.
#[test]
fn an_item_is_exported_with_its_choices() {
    let dir = folder("export");
    let mut r = Rig::new(library());
    r.e.keys = vec![("mine".into(), "0011223344556677".into())];
    r.c.set_files_dir(dir.clone());
    options_for(&mut r, "Brass Corner");
    r.c.chosen(EXPORT);
    assert_eq!(labels(r.ui())[..3], ["‹ Up", "Name", "Save here"]);
    assert_eq!(value_of(r.ui(), "Name"), "Brass Corner ›");
    assert_eq!(r.press_row("Name"), Outcome::Prompt("The file's name".into(), "Brass Corner".into()));
    r.c.entered("Brass Export");
    r.e.calls.clear();
    r.press_row("Save here");
    assert_eq!(r.e.methods(), ["keys.list"], "the keys are listed for the signature");
    assert_eq!(labels(r.ui()), ["With edited parts' Sounds", "Pin exact plugin versions", "Signature", "Export", "Cancel"]);
    assert_eq!(value_of(r.ui(), "Signature"), "Not signed ›");
    assert!(info(r.ui()).join(" ").contains("Samples and the Sounds of unedited parts always go."));
    r.press_row("With edited parts' Sounds");
    assert_eq!(value_of(r.ui(), "With edited parts' Sounds"), "On");
    // Signed with the key.
    r.press_row("Signature");
    let (_, items) = r.c.take_menu().unwrap();
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Not signed", "Sign with mine", "Make a key..."]);
    r.c.chosen(pick(&items, &["Sign with mine"]));
    assert_eq!(value_of(r.ui(), "Signature"), "Sign with mine ›");
    r.e.calls.clear();
    r.press_row("Export");
    let file = dir.join("Brass Export.olib");
    assert_eq!(r.e.called("library.export"), [json!({"id": "p4", "file": file.display().to_string(), "editedSounds": true, "sign": {"key": "mine", "items": true, "archive": true}})]);
    assert_eq!(footer(r.ui()).0, "Exported. Signed with mine.");
    assert!(file.exists());
    assert_eq!(r.c.path(), ["Library", "Performances"]);
}

// A USB drive (#836) is one row from wherever the chooser starts, reached by moves and presses alone: an archive on it is
// installed, an item exported to it, and once it is pulled out the next chooser starts in a folder that is there.
#[test]
fn a_usb_drive_is_a_shortcut_to_install_from_and_export_to() {
    let (dir, stick) = (folder("usb-home"), folder("usb-stick"));
    std::fs::write(stick.join("pack.olib"), b"x").unwrap();
    crate::library::files::plug_in(&[&stick]);
    let mut r = Rig::new(library());
    open_chooser(&mut r, &dir);
    assert_eq!(labels(r.ui()), ["‹ Up", "USB Drive"]);
    r.press_row("USB Drive");
    assert_eq!(labels(r.ui()), ["‹ Up", "USB Drive", "pack.olib"]);
    r.e.calls.clear();
    r.press_row("pack.olib");
    assert_eq!(r.e.called("library.contents")[0]["file"], stick.join("pack.olib").display().to_string());
    let mut r = Rig::new(library());
    r.c.set_files_dir(dir.clone());
    options_for(&mut r, "Brass Corner");
    r.c.chosen(EXPORT);
    r.press_row("USB Drive");
    r.press_row("Save here");
    r.e.calls.clear();
    r.press_row("Export");
    assert_eq!(r.e.called("library.export")[0]["file"], stick.join("Brass Corner.olib").display().to_string());
    crate::library::files::plug_in(&[]);
    std::fs::remove_dir_all(&stick).unwrap();
    options_for(&mut r, "Brass Corner");
    r.c.chosen(EXPORT);
    assert!(!info(r.ui()).join(" ").contains("Cannot read"), "{:?}", info(r.ui()));
}

// A file that is there is asked about, and written over only once the new archive is written: a refused export keeps it.
#[test]
fn a_file_written_over_is_kept_until_the_new_one_is_written() {
    let dir = folder("overwrite");
    std::fs::write(dir.join("Brass Corner.olib"), "last week's").unwrap();
    let mut r = Rig::new(library());
    r.c.set_files_dir(dir.clone());
    options_for(&mut r, "Brass Corner");
    r.c.chosen(EXPORT);
    r.press_row("Save here");
    let (title, _, choices) = r.c.take_notice().expect("Replace?");
    assert_eq!((title.as_str(), choices), ("Replace Brass Corner.olib?", vec!["Replace".to_string(), "Cancel".to_string()]));
    r.c.noticed(None);
    assert_eq!(labels(r.ui())[0], "‹ Up", "Cancel leaves the chooser as it was");
    r.press_row("Save here");
    r.c.take_notice().unwrap();
    r.c.noticed(Some(0));
    r.e.calls.clear();
    r.press_row("Export");
    let written = r.e.called("library.export")[0]["file"].as_str().unwrap().to_string();
    assert!(written.contains(".oscairn-export"), "written beside the old one first: {written}");
    assert_eq!(std::fs::read_to_string(dir.join("Brass Corner.olib")).unwrap(), "an archive", "now it is over the old one");
    assert!(!dir.join(".oscairn-export").exists());
    // A refusal keeps the old archive.
    std::fs::write(dir.join("Brass Corner.olib"), "last week's").unwrap();
    r.e.fail.push(("library.export".into(), "No such signing key".into()));
    options_for(&mut r, "Brass Corner");
    r.c.chosen(EXPORT);
    r.press_row("Save here");
    r.c.take_notice().unwrap();
    r.c.noticed(Some(0));
    r.press_row("Export");
    assert_eq!(footer(r.ui()).0, "No such signing key");
    assert_eq!(std::fs::read_to_string(dir.join("Brass Corner.olib")).unwrap(), "last week's");
    assert!(!dir.join(".oscairn-export").exists());
}

// A key is made from the signature menu: its name asked for, `keys.make`, listed again and chosen; a name the engine
// refuses is said.
#[test]
fn a_signing_key_is_made_and_chosen() {
    let dir = folder("key");
    let mut r = Rig::new(library());
    r.c.set_files_dir(dir);
    options_for(&mut r, "Brass Corner");
    r.c.chosen(EXPORT);
    r.press_row("Save here");
    r.press_row("Signature");
    let (_, items) = r.c.take_menu().unwrap();
    let outcome = r.c.chosen(pick(&items, &["Make a key..."]));
    assert_eq!(outcome, Outcome::Prompt("Make a signing key: its name".into(), String::new()));
    r.e.calls.clear();
    r.c.entered("my key!");
    r.settle();
    assert_eq!(r.e.methods(), ["keys.make"]);
    let (title, message, _) = r.c.take_notice().expect("No key made");
    assert_eq!(title, "No key made");
    assert!(message.contains("letters, digits"), "{message}");
    r.c.noticed(Some(0));
    r.press_row("Signature");
    let (_, items) = r.c.take_menu().unwrap();
    r.c.chosen(pick(&items, &["Make a key..."]));
    r.e.calls.clear();
    r.c.entered("stage-key");
    r.settle();
    assert_eq!(r.e.methods(), ["keys.make", "keys.list"]);
    assert_eq!(value_of(r.ui(), "Signature"), "Sign with stage-key ›", "the new key is chosen");
}

// An archive that needs packages this device lacks is a job (#892): what it downloads is said, Cancel ends it, and its end is
// said as an install's at once is, an app's question included.
#[test]
fn an_archive_that_brings_packages_is_followed_to_its_end() {
    let dir = folder("needs");
    std::fs::write(dir.join("pack.olib"), b"x").unwrap();
    let file = dir.join("pack.olib").display().to_string();
    let start = |code: serde_json::Value| {
        let mut r = Rig::new(library());
        r.e.archives = vec![(file.clone(), archive("library", &[("performance", "x1", "Dawn Pad")], code))];
        (r.e.fetches, r.e.progress) = (true, Some((12 << 20, 340 << 20)));
        open_chooser(&mut r, &dir);
        r.press_row("pack.olib");
        r.press_choice("Install");
        r
    };
    let mut r = start(json!([]));
    r.e.busy = 1; // a poll refused as busy asks about the job again, and never installs a second time
    r.later();
    r.settle();
    r.later();
    r.settle();
    assert_eq!(footer(r.ui()).0, "Installing what it needs... 12.0 MB of 340.0 MB");
    r.later_all();
    assert_eq!(footer(r.ui()).0, "Installed 1.");
    assert!(labels(r.ui()).contains(&"Dawn Pad".to_string()));
    assert_eq!(r.e.called("library.install").len(), 1);

    let mut r = start(json!([]));
    r.later();
    r.settle();
    r.tool("Cancel install");
    r.later_all();
    assert_eq!(r.e.called("packages.cancel").len(), 1);
    assert_eq!(footer(r.ui()).0, "Canceled. Nothing was installed.");
    assert!(!labels(r.ui()).contains(&"Dawn Pad".to_string()));

    let app = json!({"kind": "app", "id": "com.example.gig", "name": "Gig", "version": "1.0.0", "platform": "macos-arm64", "status": "trusted", "key": "0123456789abcdef", "keyName": "Quill", "publicKey": "pub", "permissions": ["library"], "granted": null});
    let mut r = start(json!([app]));
    r.later_all();
    assert_eq!(r.c.take_notice().expect("the install prompt").0, "Install Gig?");
    r.c.noticed(Some(0));
    r.settle();
    r.later_all();
    let sent = r.e.called("library.install");
    assert_eq!((sent.len(), &sent[1]["file"], &sent[1]["grant"]["com.example.gig"]["version"]), (2, &json!(file), &json!("1.0.0")));
    assert_eq!(footer(r.ui()).0, "Installed 1.");
}

// #1037: "Install exact versions" toggle on .olib pre-install modal and "Pin exact plugin versions" toggle on Export.
#[test]
fn exact_versions_on_install_and_pin_plugin_versions_on_export() {
    let dir = folder("exact-and-pin");
    let file = dir.join("pack.olib");
    std::fs::write(&file, b"x").unwrap();
    let mut r = Rig::new(library());
    let mut contents = archive("sound", &[("sound", "s1", "Warm Pad")], json!([]));
    contents["needs"] = json!([{"id": "org.example.synth", "version": "1.0.0", "state": "installed"}]);
    r.e.archives = vec![(file.display().to_string(), contents)];
    open_chooser(&mut r, &dir);
    r.press_row("pack.olib");
    assert!(stops(r.ui()).contains(&"Install exact versions".to_string()), "exact versions toggle shown: {:?}", stops(r.ui()));
    r.press_choice("Install exact versions");
    r.e.calls.clear();
    r.press_choice("Install");
    assert_eq!(r.e.called("library.install"), [json!({"file": file.display().to_string(), "asLibrary": false, "items": [], "acceptUnsignedCode": false, "exactVersions": true})]);

    // Export with "Pin exact plugin versions" toggled on.
    let export_dir = folder("pin-export");
    r.c.set_files_dir(export_dir.clone());
    options_for(&mut r, "Brass Corner");
    r.c.chosen(EXPORT);
    r.press_row("Save here");
    assert_eq!(value_of(r.ui(), "Pin exact plugin versions"), "Off");
    r.press_row("Pin exact plugin versions");
    assert_eq!(value_of(r.ui(), "Pin exact plugin versions"), "On");
    r.e.calls.clear();
    r.press_row("Export");
    let out_file = export_dir.join("Brass Corner.olib");
    assert_eq!(r.e.called("library.export"), [json!({"id": "p4", "file": out_file.display().to_string(), "editedSounds": false, "pinPluginVersions": true})]);
}
