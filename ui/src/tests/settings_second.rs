// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's second cut (ui/SETTINGS-APP.md R, K, B and A6): the package repositories, the signing keys, About and
//! installing a theme, against the fake engine of settings_fake.rs.

use super::library::{info, labels, rows, value_of};
use super::settings::{folder, installed_theme, wrapped, Rig};
use super::settings_fake::{Reads, Repo, Settings as Fake};
use super::*;
use crate::settings_app::Id;
use serde_json::Value;
use crate::settings_repos::{key_id, sha256};

const FRIEND: &str = "30fa782829102c1859d24993dc0349bebd65c09993f440a937213c2c50e81ed2";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// The key's ID is the first 16 hex digits of the SHA-256 of its 32 raw bytes: SHA-256 against its published vectors, and the
// ID against two keys the real engine named (an official repository's root and one `keys.make` made) (R6).
#[test]
fn a_keys_id_is_what_the_engine_says() {
    assert_eq!(hex(&sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(hex(&sha256(&[b'a'; 1000])), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
    assert_eq!(key_id("6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841"), "6a2dd1acf4d4e23c");
    assert_eq!(key_id(FRIEND), "89074b634c0de731");
    assert_eq!(key_id("not a key"), "");
}

fn repositories() -> Rig {
    let mut e = Fake::new();
    e.repos.push(super::settings_fake::Repo { address: "https://friend.example.org".into(), name: "A Friend's".into(), key: FRIEND.into(), origin: "user".into(), enabled: false });
    let mut r = Rig::new("repos", None, e);
    r.page(Id::Repositories);
    r
}

// Each repository is a row with its On switch, the address and the fingerprint of its root key on the panel with what it
// is; the Add row ends the list (R1).
#[test]
fn each_repository_is_a_row_with_its_fingerprint() {
    let mut r = repositories();
    assert_eq!(r.e.methods(), ["packages.repositories"]);
    assert_eq!(labels(r.ui()), ["Oscairn", "A Friend's", "Add a repository"]);
    assert_eq!((value_of(r.ui(), "Oscairn"), value_of(r.ui(), "A Friend's")), ("On".to_string(), "Off".to_string()));
    r.act(Action::Move { pane: None, by: 1 });
    assert_eq!(info(r.ui()).join(" "), "Oscairn https://packages.oscairn.org Root key 6a2d d1ac f4d4 e23c Oscairn's own: it can be turned off, never removed");
    r.act(Action::Move { pane: None, by: 1 });
    assert_eq!(info(r.ui()).join(" "), "A Friend's https://friend.example.org Root key 8907 4b63 4c0d e731 turned off: the Catalog reads nothing from it");
}

// A press turns a repository on or off; it is listed again as the engine kept it; a refusal is said under it (R2).
#[test]
fn a_repository_is_turned_on_and_off() {
    let mut r = repositories();
    r.e.calls.clear();
    r.press_row("A Friend's");
    assert_eq!(r.e.called("packages.enableRepository"), [json!({"address": "https://friend.example.org", "enabled": true})]);
    assert_eq!(r.e.methods(), ["packages.enableRepository", "packages.repositories"], "listed again");
    assert_eq!(value_of(r.ui(), "A Friend's"), "On");
    r.press_row("Oscairn");
    assert_eq!(r.e.called("packages.enableRepository").last().unwrap(), &json!({"address": "https://packages.oscairn.org", "enabled": false}), "the official one can be turned off");
    assert_eq!(value_of(r.ui(), "Oscairn"), "Off");
    r.e.fail = vec![("packages.enableRepository".into(), "the repository list is read-only".into())];
    r.press_row("A Friend's");
    assert_eq!(value_of(r.ui(), "A Friend's"), "On", "as the engine kept it");
    assert_eq!(r.danger_lines(), wrapped("Not changed: the repository list is read-only"));
}

// Remove is for a repository the user added, asked first in the reference's words; the official one is never offered (R3).
#[test]
fn a_repository_is_removed_after_the_question() {
    let mut r = repositories();
    r.act(Action::Move { pane: None, by: 1 });
    assert!(!r.c.bar_tools().iter().find(|t| t.label.starts_with("Remove")).unwrap().enabled, "never the official one");
    r.act(Action::Move { pane: None, by: 1 });
    assert!(r.c.bar_tools().iter().find(|t| t.label.starts_with("Remove")).unwrap().enabled);
    r.e.calls.clear();
    r.tool("Remove");
    let (title, message, choices) = r.notice.clone().unwrap();
    assert_eq!((title.as_str(), choices.as_slice()), ("Remove A Friend's?", ["Remove".to_string(), "Cancel".to_string()].as_slice()));
    assert_eq!(message, "What you installed from it stays. Its root key is no longer trusted for repositories.");
    r.c.noticed(Some(1));
    r.settle();
    assert!(r.e.calls.is_empty(), "Cancel removes nothing");
    r.tool("Remove");
    r.answer_notice("Remove");
    assert_eq!(r.e.called("packages.removeRepository"), [json!({"address": "https://friend.example.org"})]);
    assert_eq!(labels(r.ui()), ["Oscairn", "Add a repository"]);
    // A refusal is said.
    r.e.repos.push(super::settings_fake::Repo { address: "https://other.example.org".into(), name: "Other".into(), key: FRIEND.into(), origin: "user".into(), enabled: true });
    r.page(Id::Appearance);
    r.page(Id::Repositories);
    r.e.fail = vec![("packages.removeRepository".into(), "it is in use".into())];
    r.press_row("Other");
    r.e.fail.clear();
    r.act(Action::Move { pane: None, by: 0 });
    r.e.fail = vec![("packages.removeRepository".into(), "it is in use".into())];
    r.tool("Remove");
    r.answer_notice("Remove");
    assert_eq!(r.danger_lines(), wrapped("Not removed: it is in use"));
}

// Add takes an https address alone, in the reference's words; nothing is asked of the engine for another (R4).
#[test]
fn only_an_https_address_is_added() {
    let mut r = repositories();
    r.e.calls.clear();
    let o = r.tool("Add");
    assert_eq!(o, crate::settings_app::Outcome::Prompt("The repository's https:// address".into(), String::new()));
    r.type_text("http://plain.example.org");
    assert!(r.e.calls.is_empty());
    assert_eq!(r.danger_lines().join(" "), "Not an https address: a repository is added by its https:// address, such as https://packages.example.org. To install from a file, use the Library's Install... > File.");
    r.tool("Add");
    r.type_text("/home/me/a-folder");
    assert!(r.e.calls.is_empty());
    // Cancel on the keyboard asks nothing and says nothing.
    r.tool("Add");
    r.c.not_entered();
    r.settle();
    assert!(r.e.calls.is_empty() && r.danger_lines().is_empty() && r.said().is_empty(), "{:?}", r.said());
}

// A repository that reads is read first, by a job asked about until it ends, then added under the name its root claims
// (R5).
#[test]
fn a_repository_is_read_before_it_is_added() {
    let mut r = repositories();
    r.e.sources = vec![("https://new.example.org".into(), Reads::Done("New Repository".into(), "6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841".into()))];
    r.e.job_polls = 2;
    r.e.calls.clear();
    r.tool("Add");
    r.type_text("https://new.example.org");
    assert_eq!(r.e.methods(), ["packages.list", "packages.job"], "the job is asked about at once, then again later");
    assert!(rows(r.ui()).iter().all(|x| x.off), "every row is faint while a job is out");
    r.prompt = None;
    r.press_row("Add a repository");
    assert!(r.prompt.is_none() && r.e.methods().len() == 2, "and a press does nothing");
    assert_eq!(r.e.called("packages.list"), [json!({"source": "https://new.example.org"})]);
    assert_eq!(r.said(), "Reading https://new.example.org...");
    r.later_all();
    assert_eq!(r.e.methods(), ["packages.list", "packages.job", "packages.job", "packages.job", "packages.addRepository", "packages.repositories"]);
    assert_eq!(r.delayed.len(), 2, "asked about again every 100 ms: {:?}", r.delayed);
    assert!(r.delayed.iter().all(|d| d.0 == "packages.job" && d.1 == std::time::Duration::from_millis(100)));
    assert_eq!(r.e.called("packages.addRepository"), [json!({"address": "https://new.example.org", "key": "6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841", "name": "New Repository"})]);
    assert!(labels(r.ui()).contains(&"New Repository".to_string()));
}

// A root key not trusted yet is offered by its fingerprint; Trust trusts it, the repository is read again and kept (R6, R7).
#[test]
fn a_root_key_is_trusted_only_when_the_player_says_so() {
    let mut r = repositories();
    r.e.sources = vec![("https://friendly.example.org".into(), Reads::Untrusted("Friendly".into(), FRIEND.into()))];
    r.e.job_polls = 0;
    r.e.trusted.retain(|k| k != FRIEND);
    r.tool("Add");
    r.type_text("https://friendly.example.org");
    r.later_all();
    let (title, message, choices) = r.notice.clone().unwrap();
    assert_eq!(title, "Trust this repository?");
    assert_eq!(message, "It calls itself \"Friendly\", signed by the root key whose fingerprint is 8907 4b63 4c0d e731. Trust it only if its publisher gave you that fingerprint.");
    assert_eq!(choices, ["Trust", "Cancel"]);
    assert!(!r.e.trusted.contains(&FRIEND.to_string()), "nothing is trusted before the answer");
    r.e.calls.clear();
    r.answer_notice("Cancel");
    assert!(r.e.called("packages.addRepository").is_empty() && !r.e.trusted.contains(&FRIEND.to_string()));
    assert_eq!(r.danger_lines(), wrapped("Not added: its root key was not trusted."));
    // Again, and Trust.
    r.tool("Add");
    r.type_text("https://friendly.example.org");
    r.later_all();
    r.e.calls.clear();
    r.answer_notice("Trust");
    r.later_all();
    assert_eq!(r.e.methods(), ["packages.addRepository", "packages.list", "packages.job", "packages.addRepository", "packages.repositories"], "trusted with the repository, read again, kept under its name");
    assert!(r.e.trusted.contains(&FRIEND.to_string()));
    assert_eq!(labels(r.ui()), ["Oscairn", "A Friend's", "Friendly", "Add a repository"]);
}

// A repository that does not verify even with its key trusted is taken out again, key and all; any other failure is
// said as it is (R7, R8).
#[test]
fn a_repository_that_does_not_read_is_not_kept() {
    let mut r = repositories();
    r.e.job_polls = 0;
    r.e.sources = vec![("https://broken.example.org".into(), Reads::Fails("its index key is not signed by its root key".into()))];
    r.tool("Add");
    r.type_text("https://broken.example.org");
    r.later_all();
    assert_eq!(r.danger_lines(), wrapped("Not read: its index key is not signed by its root key"));
    assert!(r.e.called("packages.addRepository").is_empty());
    // Unreachable: the engine's own words.
    r.tool("Add");
    r.type_text("https://nowhere.example.org");
    r.later_all();
    assert!(r.danger_lines().join(" ").starts_with("Not read: not a usable repository: cannot fetch repository.json"));
    // Another listing is running: the engine says so, and it is said.
    r.e.fail.clear();
    r.tool("Add");
    r.type_text("https://third.example.org");
    r.later_all();
    // The key trusted, and it still does not verify: removed.
    let mut r = repositories();
    r.e.job_polls = 0;
    r.e.trusted.retain(|k| k != FRIEND);
    r.e.sources = vec![("https://half.example.org".into(), Reads::Untrusted("Half".into(), FRIEND.into()))];
    r.tool("Add");
    r.type_text("https://half.example.org");
    r.later_all();
    r.e.sources = vec![("https://half.example.org".into(), Reads::Fails("its root's signature does not verify (abcd)".into()))];
    r.answer_notice("Trust");
    r.later_all();
    assert_eq!(r.e.called("packages.removeRepository"), [json!({"address": "https://half.example.org"})]);
    assert!(!labels(r.ui()).contains(&"Half".to_string()));
    assert_eq!(r.danger_lines(), wrapped("Not read: its root's signature does not verify (abcd)"));
}

// ---- K: Signing keys ----

fn keys() -> Rig {
    let mut r = Rig::desktop("keys");
    r.e.keys = vec![("Stage".into(), FRIEND.into())];
    r.page(Id::Keys);
    r
}

// ---- P: Packages ----

fn package(id: &str, name: &str, version: &str, kind: &str, repository: &str, signers: &[&str]) -> Value {
    json!({"id": id, "version": version, "kind": kind, "repository": repository, "sha256": "", "signers": signers, "otherBuild": false, "withdrawn": null, "dependency": false, "name": name})
}


// The keys are listed by name with their fingerprint; the row to make one ends the list; with none the page says so (K1).
#[test]
fn the_keys_are_listed_by_fingerprint() {
    let mut r = keys();
    assert_eq!(labels(r.ui()), ["Stage", "Make a signing key"]);
    assert_eq!(value_of(r.ui(), "Stage"), "8907 4b63 4c0d e731");
    let mut e = Rig::desktop("keys-none");
    e.page(Id::Keys);
    assert_eq!(labels(e.ui()), ["Signing keys", "Make a signing key"]);
    assert_eq!(value_of(e.ui(), "Signing keys"), "No keys yet");
    r.e.fail = vec![("keys.list".into(), "no key store".into())];
    r.page(Id::About);
    r.page(Id::Keys);
    assert_eq!(r.danger_lines(), wrapped("no key store"));
    assert!(info(r.ui()).contains(&"The keys could not be read".to_string()));
}

// Make asks for a name on the keyboard and makes the key; a name the engine refuses comes back as a question named "No
// key made" (K2, K3).
#[test]
fn a_key_is_made_from_a_name() {
    let mut r = keys();
    r.e.calls.clear();
    let o = r.press_row("Make a signing key");
    assert_eq!(o, crate::settings_app::Outcome::Prompt("Name of the new signing key".into(), String::new()));
    r.type_text("  Home-Studio_2  ");
    assert_eq!(r.e.methods(), ["keys.make", "keys.list"]);
    assert_eq!(r.e.called("keys.make"), [json!({"name": "Home-Studio_2"})]);
    assert_eq!(labels(r.ui()), ["Stage", "Home-Studio_2", "Make a signing key"]);
    assert_eq!(value_of(r.ui(), "Home-Studio_2").len(), 19, "16 digits in four groups");
    r.press_row("Make a signing key");
    r.type_text("bad name");
    let (title, message, choices) = r.notice.take().unwrap();
    assert_eq!((title.as_str(), choices.as_slice()), ("No key made", ["OK".to_string()].as_slice()));
    assert_eq!(message, "a key's name is letters, digits, '.', '-' and '_', at most 64, not starting with '.'");
    r.press_row("Make a signing key");
    r.type_text("Stage");
    assert_eq!(r.notice.take().unwrap().1, "there is a key named Stage already");
    // Canceling the keyboard asks nothing.
    let n = r.e.calls.len();
    r.press_row("Make a signing key");
    r.c.not_entered();
    r.settle();
    assert_eq!(r.e.calls.len(), n);
}

// ---- B: About ----

// About says Oscairn's version, its source, the engine's version once read, and the license, in the reference's words (B1 to B4).
#[test]
fn about_says_what_this_is() {
    let mut r = Rig::desktop("about");
    r.page(Id::About);
    assert_eq!(r.e.methods(), ["packages.preinstalled", "system.reset"]);
    assert_eq!(labels(r.ui()), ["Oscairn", "Source", "Engine", "License"]);
    // (CMake gives the build the release it is made for: ctest's run is built with it; a plain cargo build has none.)
    assert_eq!(value_of(r.ui(), "Oscairn"), option_env!("OSCAIRN_RELEASE").filter(|v| !v.is_empty()).unwrap_or(env!("CARGO_PKG_VERSION")), "the release the build was given, else its crate's");
    if option_env!("OSCAIRN_SOURCE_COMMIT").is_none_or(str::is_empty) {
        assert_eq!(value_of(r.ui(), "Source"), "Development build");
    }
    assert_eq!(value_of(r.ui(), "Engine"), "0.1.0-alpha.1");
    assert_eq!(value_of(r.ui(), "License"), "AGPL-3.0-or-later");
    let text = info(r.ui()).join(" ");
    assert!(text.contains("Built from a working copy, not a release's commit.") && text.contains("The audio engine this app is connected to.") && text.contains("GNU Affero General Public License") && text.contains("LICENSE and CREDITS.md in the source"), "{text}");
    // A release's: its commit, twelve characters, and the address of the tree at it.
    let about = crate::settings_keys::About::with("0.2.0", "0123456789abcdef0123");
    use crate::settings_app::Page;
    assert_eq!(about.rows()[1].value, "0123456789ab");
    assert!(about.info(Some(1)).iter().any(|l| l.text == "https://github.com/oscairn/oscairn/tree/0123456789abcdef0123"));
    // The engine cannot be asked.
    r.e.fail = vec![("packages.preinstalled".into(), "the packages are not readable".into())];
    r.page(Id::Appearance);
    r.page(Id::About);
    assert_eq!(value_of(r.ui(), "Engine"), "Unknown");
    assert!(r.danger_lines().join(" ").contains("The engine's version could not be read: the packages"), "{:?}", r.danger_lines());
    assert!(!rows(r.ui()).is_empty());
}

// On a device whose engine offers it, About's last row starts Roland's system at the next power-on: the cursor moves
// the panel only, the question comes first and nothing is written until it is confirmed (no restart is offered), a
// press takes it back, and nothing is asked at rest. A desktop never asks; an engine that does not offer it has no row.
#[test]
fn rolands_system_next_time_is_asked_first() {
    let mut r = Rig::new("roland-desktop", None, Fake::new());
    r.e.roland = Some(false);
    r.page(Id::About);
    assert!(!r.e.methods().contains(&"system.rolandNextBoot".to_string()) && labels(r.ui()).len() == 4, "a desktop does not ask");
    let mut r = Rig::new("roland-unoffered", Some("fantom-07"), Fake::new());
    r.page(Id::About);
    assert_eq!(r.e.called("system.rolandNextBoot"), [json!({})]);
    assert_eq!(labels(r.ui()), ["Oscairn", "Source", "Engine", "License"], "an engine that does not offer it: no row");

    let mut r = Rig::new("roland", Some("fantom-07"), Fake::new());
    r.e.roland = Some(false);
    r.page(Id::About);
    assert_eq!(labels(r.ui()).last().map(String::as_str), Some("Roland's system"));
    assert_eq!(value_of(r.ui(), "Roland's system"), "Off ›");
    r.e.calls.clear();
    for _ in 0..5 {
        r.act(Action::Move { pane: None, by: 1 });
    }
    assert!(info(r.ui()).join(" ").contains("Start Roland's own system at the next power-on, once"), "{:?}", info(r.ui()));
    assert!(r.e.calls.is_empty() && r.notice.is_none(), "the cursor moves the panel only: {:?}", r.e.methods());
    r.press_row("Roland's system");
    let (title, message, choices) = r.notice.clone().expect("asked first");
    assert_eq!((title.as_str(), message.as_str()), ("Start Roland's system next time?", "Roland's system will start at the next power-on. Turn the power off and on to start it."));
    assert_eq!(choices, ["Start Roland next time", "Cancel"]);
    assert!(r.e.calls.is_empty() && r.e.roland == Some(false), "nothing until it is confirmed");
    r.answer_notice("Cancel");
    assert!(r.e.calls.is_empty() && r.e.roland == Some(false), "Cancel writes nothing");
    r.press_row("Roland's system");
    r.answer_notice("Start Roland next time");
    assert_eq!(r.e.called("system.rolandNextBoot"), [json!({"set": true})]);
    assert_eq!((r.e.roland, value_of(r.ui(), "Roland's system").as_str()), (Some(true), "Next power-on ›"));
    assert!(r.notice.is_none(), "no restart is offered");
    r.press_row("Roland's system");
    assert!(r.notice.is_none(), "taking it back asks nothing");
    assert_eq!(r.e.called("system.rolandNextBoot"), [json!({"set": true}), json!({"set": false})]);
    assert_eq!(value_of(r.ui(), "Roland's system"), "Off ›");
    // At rest: nothing asked, nothing waiting.
    let before = r.e.calls.len();
    r.settle();
    assert!(r.e.calls.len() == before && r.delayed.is_empty(), "{:?} {:?}", r.e.methods(), r.delayed);
    // A refusal is said, the row as it was.
    r.e.fail = vec![("system.rolandNextBoot".into(), "cannot write /var/oscairn/stock-next-boot".into())];
    r.press_row("Roland's system");
    r.answer_notice("Start Roland next time");
    assert!(r.danger_lines().join(" ").contains("Not changed: cannot write"), "{:?}", r.danger_lines());
    assert_eq!(value_of(r.ui(), "Roland's system"), "Off ›");
}

/// What os/scripts/device-licenses.py makes, in a folder of the test's own: two packages, one with a text of `lines` lines.
fn device_licenses(name: &str, lines: usize) -> std::path::PathBuf {
    let dir = folder(name);
    std::fs::create_dir_all(dir.join("texts")).unwrap();
    let index = json!({"offer": "Ask for the source code.", "components": [
        {"name": "busybox", "version": "1.38.0", "license": "GPL-2.0, bzip2-1.0.6", "texts": [{"name": "LICENSE", "text": "a.txt"}, {"name": "bzip2/LICENSE", "text": "b.txt"}]},
        {"name": "zlib", "version": "1.3.2", "license": "Zlib", "texts": [{"name": "LICENSE", "text": "gone.txt"}]}]});
    std::fs::write(dir.join("index.json"), index.to_string()).unwrap();
    std::fs::write(dir.join("texts/a.txt"), (1..=lines).map(|i| format!("Line {i}\n")).collect::<String>()).unwrap();
    std::fs::write(dir.join("texts/b.txt"), "The bzip2 license\n").unwrap();
    dir
}

// On a device image About opens the image's licenses: the written offer and every package its build named, each with its
// license and its texts whole, all by the dial, Confirm and Cancel, which goes back a level to the row it came from.
#[test]
fn the_licenses_are_read_without_touch() {
    let mut r = Rig::new("licenses", Some("fantom-07"), Fake::new());
    r.e.roland = Some(false);
    r.c.set_licenses(device_licenses("licenses-device", 3000));
    r.page(Id::About);
    assert_eq!(labels(r.ui()), ["Oscairn", "Source", "Engine", "License", "Licenses", "Roland's system"]);
    r.press_row("Roland's system");
    assert_eq!(r.notice.take().expect("still its own row").0, "Start Roland's system next time?");
    r.c.noticed(Some(1));
    r.press_row("Licenses");
    assert_eq!(r.c.path(), ["Settings", "About", "Licenses"]);
    assert_eq!(labels(r.ui()), ["Source code", "busybox 1.38.0", "zlib 1.3.2"], "every package of the index");
    assert!(rows(r.ui()).iter().all(|x| !x.cursor), "a level starts on no row");
    r.press_row("Source code");
    assert_eq!((r.c.path().last().unwrap().as_str(), labels(r.ui())), ("Source code", vec!["Ask for the source code.".to_string()]));
    r.act(Action::Cancel(None));
    assert_eq!(rows(r.ui()).iter().position(|x| x.cursor), Some(0), "back on the row it came from");

    r.press_row("busybox 1.38.0");
    assert_eq!(info(r.ui()).join(" "), "busybox Version 1.38.0 License GPL-2.0, bzip2-1.0.6");
    assert_eq!(labels(r.ui())[..3], ["[LICENSE]", "", "Line 1"]);
    assert!(rows(r.ui()).len() < 100, "only the lines in view are made");
    r.act(Action::Move { pane: None, by: 1 });
    r.act(Action::Confirm(None));
    assert_eq!(r.c.path().len(), 4, "a line opens nothing");
    r.act(Action::End(1));
    assert_eq!(labels(r.ui()).last().unwrap(), "The bzip2 license", "the last line of the last text is reached");
    let view = r.ui().global::<crate::PartState>().get_view().to_string();
    let total = view.rsplit(' ').next().unwrap();
    assert!(view.contains(&format!("–{total} of ")), "and the line under it counts them: {view:?}");
    r.act(Action::Cancel(None));
    r.act(Action::Cancel(None));
    assert_eq!(rows(r.ui()).iter().position(|x| x.cursor), Some(1), "back on busybox");

    // A text that is not there is said, the list as it was.
    r.press_row("zlib 1.3.2");
    assert_eq!(r.c.path().last().unwrap(), "Licenses");
    assert!(r.danger_lines().join(" ").contains("gone.txt"), "{:?}", r.danger_lines());
    r.act(Action::Cancel(None));
    r.act(Action::Cancel(None));
    assert_eq!(r.c.path(), ["Settings", "About"]);
    assert_eq!(rows(r.ui()).iter().position(|x| x.cursor), Some(4), "back on Licenses");
    // Another page, and About again: closed.
    r.press_row("Licenses");
    r.page(Id::Appearance);
    r.page(Id::About);
    assert_eq!(labels(r.ui()).len(), 6);
}

// An index that cannot be read is said on About, not shown as a short list.
#[test]
fn licenses_that_cannot_be_read_are_said() {
    let mut r = Rig::desktop("licenses-broken");
    let dir = device_licenses("licenses-broken-device", 1);
    std::fs::write(dir.join("index.json"), "{\"offer\": \"Ask.\"}").unwrap();
    r.c.set_licenses(dir);
    r.page(Id::About);
    r.press_row("Licenses");
    assert_eq!(r.c.path(), ["Settings", "About"]);
    assert!(r.danger_lines().join(" ").contains("The licenses could not be read: index.json"), "{:?}", r.danger_lines());
}

// Only the profile that says it offers Roland's system (the FANTOM-07's rolandNextBoot) is asked about it: another
// device's profile (the KICK) is not even asked, so it has no row however the engine would answer (B5).
#[test]
fn rolands_system_comes_from_the_profile() {
    let mut r = Rig::new("roland-other-device", Some("kick"), Fake::new());
    r.e.roland = Some(false); // even where the engine would answer, it is not asked
    r.page(Id::About);
    assert!(!r.e.methods().contains(&"system.rolandNextBoot".to_string()) && labels(r.ui()).len() == 4,
        "another device's profile does not ask: {:?}", r.e.methods());
}

// Factory reset (B6), About's last row, on a desktop and on a device under Roland's row: asked first, everything asked
// twice with Cancel first, and taken back by a press until the next start. An engine that does not know it has no row.
#[test]
fn a_factory_reset_is_asked_first_and_everything_twice() {
    let mut r = Rig::desktop("reset-unknown");
    r.page(Id::About);
    assert_eq!(labels(r.ui()), ["Oscairn", "Source", "Engine", "License"], "an engine before it: no row");

    for (name, profile, roland) in [("reset-desktop", None, None), ("reset-device", Some("fantom-07"), Some(false))] {
        let mut r = Rig::new(name, profile, Fake::new());
        r.e.roland = roland;
        r.e.reset = Some("none".into());
        r.page(Id::About);
        assert_eq!(labels(r.ui()).last().map(String::as_str), Some("Factory reset"));
        assert_eq!(value_of(r.ui(), "Factory reset"), "Off ›");
        r.e.calls.clear();

        // Cancel at the first question, and at the second.
        r.press_row("Factory reset");
        let (title, message, choices) = r.notice.clone().expect("asked first");
        assert_eq!((title.as_str(), choices.as_slice()), ("Factory reset?", ["Reset settings", "Erase everything", "Cancel"].map(String::from).as_slice()));
        assert!(message.contains("keeps your Performances, Sounds, Setlists, samples"), "{message}");
        r.answer_notice("Cancel");
        assert!(r.notice.is_none());
        r.press_row("Factory reset");
        r.answer_notice("Erase everything");
        let (title, message, choices) = r.notice.clone().expect("asked again");
        assert_eq!((title.as_str(), choices.as_slice()), ("Erase everything?", ["Cancel", "Hold 3 seconds to erase"].map(String::from).as_slice()));
        assert_eq!(r.c.take_notice_hold(), Some(1), "its answer is held");
        assert!(message.contains("cannot be undone") && message.contains("not securely erased"), "{message}");
        r.answer_notice("Cancel");
        assert!(r.e.calls.is_empty() && r.notice.is_none(), "nothing is asked of the engine until it is confirmed: {:?}", r.e.methods());
        // The second question closed with nothing chosen: the next first question's answer is its own.
        r.press_row("Factory reset");
        r.answer_notice("Erase everything");
        r.notice = None;
        r.c.noticed(None);
        r.settle();
        assert!(r.e.calls.is_empty());

        r.press_row("Factory reset");
        r.answer_notice("Reset settings");
        assert_eq!(r.e.called("system.reset"), [json!({"set": "settings"})], "settings: one question");
        assert_eq!(value_of(r.ui(), "Factory reset"), "Next start ›");
        assert!(info(r.ui()).join(" ").contains("settings go back"), "{:?}", info(r.ui()));
        r.press_row("Factory reset");
        assert!(r.notice.is_none(), "taking it back asks nothing");
        assert_eq!((r.e.reset.as_deref(), value_of(r.ui(), "Factory reset").as_str()), (Some("none"), "Off ›"));

        r.press_row("Factory reset");
        r.answer_notice("Erase everything");
        r.answer_notice("Hold 3 seconds to erase"); // held: tests/settings_shell.rs
        assert_eq!(r.e.called("system.reset").last(), Some(&json!({"set": "everything"})));
        assert!(info(r.ui()).join(" ").contains("Everything of yours is erased"), "{:?}", info(r.ui()));
        r.press_row("Factory reset");
        assert_eq!(r.e.reset.as_deref(), Some("none"));

        // A refusal is said, the row as it was.
        r.e.fail = vec![("system.reset".into(), "cannot write /data/factory-reset".into())];
        r.press_row("Factory reset");
        r.answer_notice("Reset settings");
        assert!(r.danger_lines().join(" ").contains("Not changed: cannot write"), "{:?}", r.danger_lines());
        assert_eq!(value_of(r.ui(), "Factory reset"), "Off ›");
        assert!(!r.e.methods().contains(&"system.rolandNextBoot".to_string()), "Roland's row is another: {:?}", r.e.methods());
    }
}

// ---- A6: installing a theme ----

fn source_of(name: &str, id: &str, change: impl FnOnce(&mut Value)) -> std::path::PathBuf {
    let dir = folder(name);
    installed_theme(&dir, id, "Mine", change);
    dir.join("themes").join(id)
}

// A theme is installed from the folder of its theme.json: read and checked, its files copied under the installed themes,
// then chosen and shown (A6).
#[test]
fn a_theme_is_installed_from_its_folder() {
    let mut r = Rig::desktop("install");
    let source = source_of("install-source", "evening-glass", |d| d["radius"] = json!(12));
    r.c.set_files_dir(source.clone());
    let o = r.tool("Install");
    assert_eq!(o, crate::settings_app::Outcome::Stay, "a chooser, not the keyboard");
    assert_eq!(r.c.path(), ["Settings", "Appearance", "Install a theme"]);
    assert_eq!(labels(r.ui()), ["‹ Up", "fonts", "theme.json"]);
    r.press_row("theme.json");
    assert_eq!(r.c.path(), ["Settings", "Appearance"], "the chooser is closed");
    let kept = r.config.join("themes/evening-glass");
    assert!(kept.join("theme.json").is_file() && kept.join("fonts/Inter-Regular.ttf").is_file() && kept.join("fonts/OFL.txt").is_file());
    assert_eq!(std::fs::read_to_string(r.config.join("appearance.txt")).unwrap(), "evening-glass", "chosen as it is installed");
    assert_eq!(r.ui().global::<crate::Theme>().get_id().as_str(), "evening-glass");
    assert_eq!(value_of(r.ui(), "Mine"), "In use");
    assert!(std::fs::read_dir(r.config.join("themes")).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with('.')), "no staging folder is left");
    // Installed again, identical: no change and no refusal; different under the same id: refused.
    r.c.choose_file(&source.join("theme.json"));
    r.settle();
    assert!(r.danger_lines().is_empty(), "{:?}", r.danger_lines());
    let other = source_of("install-other", "evening-glass", |d| d["radius"] = json!(3));
    r.c.choose_file(&other.join("theme.json"));
    r.settle();
    assert_eq!(r.danger_lines(), wrapped("That theme ID is already installed; use a new ID for a different theme"));
}

// What cannot be installed is refused with the reference's words: a built-in's id, a theme that does not load, a file that is
// not a theme.json (A6).
#[test]
fn a_theme_that_cannot_be_installed_is_refused() {
    let mut r = Rig::desktop("install-refused");
    let built_in = source_of("install-reserved", "oscairn-dark", |_| {});
    r.c.choose_file(&built_in.join("theme.json"));
    r.settle();
    assert_eq!(r.danger_lines(), wrapped("Built-in theme IDs are reserved"));
    let broken = source_of("install-broken", "broken-one", |_| {});
    std::fs::remove_file(broken.join("fonts/OFL.txt")).unwrap();
    r.c.choose_file(&broken.join("theme.json"));
    r.settle();
    assert_eq!(r.danger_lines(), wrapped("Theme file is missing"));
    assert!(!r.config.join("themes/broken-one").exists());
    r.c.choose_file(&broken.join("fonts/Inter-Regular.ttf"));
    r.settle();
    assert_eq!(r.danger_lines(), wrapped("Choose a theme folder or its theme.json"));
}

// ---- P1: Available ----

// What one repository offers, as `packages.job` returns it (the handler's shape; `types` decide the kind).
fn offered(id: &str, name: &str, version: &str, types: Value) -> Value {
    json!({"id": id, "name": name, "summary": "", "license": "", "publisher": "", "publisherKey": "", "tags": [],
           "versions": [{"version": version, "channel": "stable", "yanked": "", "incompatible": "", "sha256": "", "size": 1234, "installed": 0, "types": types, "dependencies": [], "withdrawn": null, "exports": []}]})
}

/// Two enabled repositories, one a needed key trusted, offering five packages: one installed at the offered version,
/// one installed older, three not installed (P1). The listings are read when the Packages page is shown: its installs
/// (a restored backup's, and the one the Plugins page brings) are taken from them.
fn available() -> Rig {
    let mut e = Fake::new();
    e.trusted.push(FRIEND.into());
    e.repos.push(Repo { address: "https://friend.example.org".into(), name: "A Friend's".into(), key: FRIEND.into(), origin: "user".into(), enabled: true });
    e.sources = vec![
        ("https://packages.oscairn.org".into(), Reads::Done("Oscairn".into(), "6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841".into())),
        ("https://friend.example.org".into(), Reads::Done("A Friend's".into(), FRIEND.into())),
    ];
    e.offers = vec![
        ("https://packages.oscairn.org".into(), vec![
            offered("org.alpha", "Alpha Plugin", "1.2.0", json!({"clap": 1})),
            offered("org.delta", "Delta Pack", "3.0.0", json!({"oscairn.asset": 1})),
        ]),
        ("https://friend.example.org".into(), vec![
            offered("org.beta", "Beta Pack", "2.5.0", json!({"oscairn.asset": 1})),
            offered("org.epsilon", "Epsilon Pack", "1.0.0", json!({"oscairn.asset": 1})),
            offered("org.gamma", "Gamma Library", "0.9.0", json!({})),
        ]),
    ];
    e.installed_packages = vec![
        package("org.alpha", "Alpha Plugin", "1.2.0", "plugin", "", &[]),
        package("org.beta", "Beta Pack", "1.0.0", "asset", "", &[]),
    ];
    let mut r = Rig::new("available", None, e);
    r.e.calls.clear();
    r.page(Id::Packages);
    r.later_all();
    r
}

// A failed repository is said with the engine's words in the panel (P1).
#[test]
fn a_failed_repository_is_said_and_the_rest_lists() {
    let mut e = Fake::new();
    e.trusted.push(FRIEND.into());
    e.repos.push(Repo { address: "https://friend.example.org".into(), name: "A Friend's".into(), key: FRIEND.into(), origin: "user".into(), enabled: true });
    e.sources = vec![
        ("https://packages.oscairn.org".into(), Reads::Fails("cannot fetch repository.json: Could not connect to the server.".into())),
        ("https://friend.example.org".into(), Reads::Done("A Friend's".into(), FRIEND.into())),
    ];
    e.offers = vec![("https://friend.example.org".into(), vec![offered("org.gamma", "Gamma Library", "0.9.0", json!({}))])];
    let mut r = Rig::new("available-fail", None, e);
    r.e.calls.clear();
    r.page(Id::Packages);
    r.later_all();
    assert!(info(r.ui()).contains(&"Not read".to_string()), "{:?}", info(r.ui()));
    assert!(r.danger_lines().join(" ").contains("Could not connect to the server"), "the engine's words: {:?}", r.danger_lines());
    r.e.calls.clear();
    assert!(r.e.calls.is_empty(), "at rest nothing more is asked: {:?}", r.e.methods());
}

/// An install as the Plugins page brings one (Go::Install), from `source`.
fn bring(r: &mut Rig, source: &str, id: &str, version: &str, name: &str) {
    let ctx = crate::library::InstallCtx { source: source.into(), id: id.into(), version: version.into(), publisher: String::new(), publisher_key: String::new(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
    r.c.bring(ctx, name);
    r.settle();
}

// The Packages page: three rows, each the Package Manager on its view (#991); Updates says how many there are.
#[test]
fn the_packages_page_opens_the_package_manager() {
    let mut r = available();
    assert_eq!(labels(r.ui()), ["Available packages", "Installed packages", "Updates"]);
    assert_eq!(value_of(r.ui(), "Updates"), "1 ›", "Beta Pack has an update");
    for (label, view) in [("Available packages", crate::library::AVAILABLE), ("Installed packages", crate::library::INSTALLED), ("Updates", crate::library::UPDATES)] {
        r.press_row(label);
        assert_eq!(r.c.take_manager(), Some(view), "{label}");
    }
    assert!(r.c.bar_tools().is_empty(), "no Refresh and no Install of its own: the Package Manager has them");
}

// ---- P1: Available, install and update (I2) ----

// One `packages.install` is sent with the id, version and repository, and its job is asked about every 100 ms until it
// ends; on success both lists are read again, what the job lists as installed is shown, and at rest nothing is asked (P).
#[test]
fn an_update_is_installed_after_the_question_and_the_lists_read_again() {
    let mut r = available();
    r.e.installs = vec![(
        "https://friend.example.org".into(), "org.beta".into(), "2.5.0".into(),
        json!({"added": 1, "skipped": 0, "notes": ["It installed the samples it needs first"], "code": [], "dependencies": [{"id": "org.deps", "version": "1.0.0"}]}),
        package("org.beta", "Beta Pack", "2.5.0", "asset", "https://friend.example.org", &[]),
    )];
    r.e.calls.clear();
    r.delayed.clear();
    bring(&mut r, "https://friend.example.org", "org.beta", "2.5.0", "Beta Pack");
    assert_eq!(r.e.called("packages.install"), [json!({"source": "https://friend.example.org", "id": "org.beta", "version": "2.5.0", "acceptUnsignedCode": false, "replace": false})], "one install, with the row's id, version and repository");
    assert_eq!(r.e.methods().iter().filter(|m| *m == "packages.install").count(), 1, "exactly one install");
    assert_eq!(r.said(), "Installing Beta Pack 2.5.0...", "the row says so while the job runs");
    assert!(rows(r.ui()).iter().all(|x| x.off), "every row is faint while the job runs");
    assert_eq!(r.delayed, [("packages.job".to_string(), std::time::Duration::from_millis(100))], "the job is asked about again, after 100 ms: {:?}", r.delayed);
    r.later_all();
    assert_eq!(r.e.called("packages.install").len(), 1, "still exactly one install");
    assert_eq!(r.e.methods().iter().filter(|m| *m == "packages.repositories").count(), 1, "the repositories are read again after it ends");
    assert_eq!(r.e.methods().iter().filter(|m| *m == "packages.installed").count(), 1, "what is installed is read again");
    assert!(r.said().contains("org.beta 2.5.0 installed.") && r.said().contains("It installed the samples it needs first"), "what the job lists as installed, notes shown: {:?}", r.said());
    assert!(rows(r.ui()).iter().all(|x| !x.off), "the rows are back");
    assert_eq!(value_of(r.ui(), "Updates"), "›", "the update is installed");
    // At rest, and after a refresh, nothing more is asked.
    r.e.calls.clear();
    r.delayed.clear();
    r.act(Action::Move { pane: None, by: 1 });
    assert!(r.e.calls.is_empty() && r.delayed.is_empty(), "idle at rest: {:?}", (r.e.methods(), r.delayed));
}

// An install under way says the bytes as they arrive, and Cancel stops it: the rows come back, and it says so (RFC 0050).
#[test]
fn an_install_says_its_bytes_and_is_canceled() {
    let mut r = available();
    (r.e.progress, r.e.job_polls) = (Some((12 << 20, 340 << 20)), 3);
    r.e.calls.clear();
    bring(&mut r, "https://friend.example.org", "org.beta", "2.5.0", "Beta Pack");
    assert!(r.c.bar_tools().iter().all(|t| t.label != "Cancel install"), "nothing to cancel before the job says so");
    r.later();
    assert_eq!(r.said(), "Installing Beta Pack 2.5.0... 12.0 MB of 340.0 MB");
    r.tool("Cancel install");
    r.later_all();
    assert_eq!(r.e.called("packages.cancel").len(), 1);
    assert!(r.danger_lines().join(" ").contains("Canceled. Nothing was installed."), "{:?}", r.danger_lines());
    assert!(r.c.bar_tools().iter().all(|t| t.label != "Cancel install") && rows(r.ui()).iter().all(|x| !x.off), "the page is as before");
}

// A failed install says the engine's words, the rows come back, nothing is read again (P).
#[test]
fn a_failed_install_says_the_engines_words() {
    let mut r = available();
    r.e.fail = vec![("packages.job".into(), "the package needs an asset library this repository does not offer".into())];
    r.e.calls.clear();
    bring(&mut r, "https://friend.example.org", "org.beta", "2.5.0", "Beta Pack");
    assert_eq!(r.said(), "Installing Beta Pack 2.5.0...");
    r.later_all();
    assert!(r.danger_lines().join(" ").contains("the package needs an asset library this repository does not offer"), "{:?}", r.danger_lines());
    assert_eq!(r.e.called("packages.install").len(), 1, "one install only");
    assert_eq!(r.e.methods().iter().filter(|m| *m == "packages.repositories").count(), 0, "a failure is not a re-read");
    assert!(rows(r.ui()).iter().all(|x| !x.off), "the rows come back after the failure");
    assert!(info(r.ui()).contains(&"Not done".to_string()), "{:?}", info(r.ui()));
}

// A job already running is refused with reason `busy`, and the engine's words say so (P).
#[test]
fn an_install_a_job_already_runs_for_says_busy() {
    let mut r = available();
    r.e.install_busy = true;
    r.e.calls.clear();
    bring(&mut r, "https://friend.example.org", "org.beta", "2.5.0", "Beta Pack");
    assert_eq!(r.e.called("packages.install"), [json!({"source": "https://friend.example.org", "id": "org.beta", "version": "2.5.0", "acceptUnsignedCode": false, "replace": false})]);
    assert!(r.danger_lines().join(" ").contains("a package job is running; wait for it to finish"), "{:?}", r.danger_lines());
    assert!(rows(r.ui()).iter().all(|x| !x.off), "the rows come back");
    assert_eq!(r.e.methods().iter().filter(|m| *m == "packages.repositories").count(), 0, "a busy refusal is not a re-read");
}

// Plugin code this device does not trust: the install asks as the Library's Package Manager asks (catalog_flow.rs
// `install_ended`, the same question), and "Trust and install" trusts the publisher's key for plugins beside what it
// is trusted for (trust.list, then trust.set) and installs again; nothing is trusted or installed before the answer.
#[test]
fn untrusted_plugin_code_asks_and_trusting_installs() {
    const PUBLIC: &str = "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00";
    let mut r = available();
    let signer = json!({"kind": "clap", "name": "Fuzz", "version": "1.0", "platform": "macos-arm64", "status": "unknown", "key": "1234abcd5678ef90", "keyName": "", "publicKey": PUBLIC});
    r.e.install_code = vec![("org.delta".into(), json!([signer]))];
    r.e.installs = vec![(
        "https://packages.oscairn.org".into(), "org.delta".into(), "3.0.0".into(),
        json!({"added": 1, "skipped": 0, "notes": [], "code": [], "dependencies": []}),
        json!({"id": "org.delta", "version": "3.0.0", "kind": "asset", "repository": "https://packages.oscairn.org", "sha256": "", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false, "name": "Delta Pack"}),
    )];
    // The listing names the publisher and its key, as the index does.
    for (_, pkgs) in r.e.offers.iter_mut() {
        for p in pkgs.iter_mut().filter(|p| p["id"] == "org.delta") {
            p["publisher"] = json!("Delta Audio");
            p["publisherKey"] = json!("1234abcd5678ef90");
        }
    }
    // As the Package Manager brings it: the listing's publisher and key go with the install.
    let ctx = crate::library::InstallCtx { source: "https://packages.oscairn.org".into(), id: "org.delta".into(), version: "3.0.0".into(), publisher: "Delta Audio".into(), publisher_key: "1234abcd5678ef90".into(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
    r.c.bring(ctx, "Delta Pack");
    r.settle();
    r.e.calls.clear();
    r.later_all();
    let (title, _, choices) = r.notice.clone().expect("the code question");
    assert_eq!(title, "Trust Delta Audio to install plugins?");
    assert_eq!(choices, ["Trust and install".to_string(), "Cancel".to_string()]);
    assert!(r.e.called("trust.set").is_empty() && r.e.called("packages.install").is_empty(), "nothing before the answer: {:?}", r.e.methods());
    r.answer_notice("Trust and install");
    r.later_all();
    assert_eq!(r.e.called("trust.set"), [json!({"key": PUBLIC, "name": "Delta Audio", "scope": ["plugins"], "revoked": false})], "the publisher's key, for plugins");
    assert_eq!(r.e.called("packages.install"), [json!({"source": "https://packages.oscairn.org", "id": "org.delta", "version": "3.0.0", "acceptUnsignedCode": false, "replace": false})], "installed again, not accepting unsigned code");
    assert!(r.said().contains("org.delta 3.0.0 installed."), "{:?}", r.said());
}

// An app asks before it installs (#710): the install prompt says who published it and what it may do in plain words,
// asks System alone, and only with every page confirmed installs again with the person's yes (`grant`); declining any
// page installs nothing; an unknown publisher is marked, and its yes accepts its code too. Nothing is installed between
// the pages.
#[test]
fn an_app_asks_what_it_may_do_before_it_installs() {
    for (status, answers, installs) in [("trusted", &["Install", "Allow"][..], true), ("trusted", &["Install", "Don't allow"][..], false), ("trusted", &["Cancel"][..], false), ("unknown", &["Install", "Allow"][..], true)] {
        let mut r = available();
        let app = json!({"kind": "app", "id": "com.example.gig", "name": "Gig", "version": "1.0.0", "platform": "macos-arm64", "status": status, "key": "1234abcd5678ef90", "keyName": "Delta Audio", "publicKey": "c0ffee", "permissions": ["play", "system"], "granted": null});
        r.e.install_code = vec![("org.delta".into(), json!([app]))];
        r.e.installs = vec![(
            "https://packages.oscairn.org".into(), "org.delta".into(), "3.0.0".into(),
            json!({"added": 1, "skipped": 0, "notes": [], "code": [], "dependencies": []}),
            json!({"id": "org.delta", "version": "3.0.0", "kind": "package", "repository": "https://packages.oscairn.org", "sha256": "", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false, "name": "Delta Pack"}),
        )];
        bring(&mut r, "https://packages.oscairn.org", "org.delta", "3.0.0", "Delta Pack");
        r.later_all();
        let (title, message, choices) = r.notice.clone().expect("the install prompt");
        assert_eq!(title, "Install Gig?");
        assert!(message.contains("Delta Audio (1234 abcd 5678 ef90)") && message.contains("• Play: ") && message.contains("• System: change the device itself"), "{message}");
        assert_eq!(choices, ["Install", "Cancel"]);
        assert_eq!(r.warning.starts_with("Unknown publisher"), status != "trusted", "{status}: {:?}", r.warning);
        r.e.calls.clear();
        for (i, answer) in answers.iter().enumerate() {
            if i == 1 {
                assert_eq!(r.notice.as_ref().map(|n| n.0.as_str()), Some("Allow System for Gig?"), "System is asked alone");
            }
            r.answer_notice(answer);
            r.later_all();
        }
        let sent = r.e.called("packages.install");
        if installs {
            assert_eq!(sent, [json!({"source": "https://packages.oscairn.org", "id": "org.delta", "version": "3.0.0", "acceptUnsignedCode": status != "trusted", "replace": false, "grant": {"com.example.gig": {"version": "1.0.0", "key": "c0ffee", "permissions": ["play", "system"]}}})], "{status}");
            assert!(r.said().contains("org.delta 3.0.0 installed."), "{:?}", r.said());
        } else {
            assert!(sent.is_empty(), "declined, nothing installed: {sent:?}");
            assert!(r.said().contains("Nothing installed."), "{:?}", r.said());
        }
    }
}

// ---- A restored backup's packages (RFC 0038, "Restoring") ----

const OFFICIAL: &str = "https://packages.oscairn.org";
const FRIENDS: &str = "https://friend.example.org";

/// The Available page after a restore whose backup names `named`: id, version, repository.
fn restored(named: &[(&str, &str, &str)]) -> Rig {
    let mut r = available();
    r.e.restored_packages = named.iter().map(|(id, version, repository)| json!({"id": id, "name": format!("My {id}"), "version": version, "repository": repository})).collect();
    let brings = |id: &str, version: &str, source: &str, needs: Value| (source.to_string(), id.to_string(), version.to_string(), json!({"added": 1, "skipped": 0, "notes": [], "code": [], "dependencies": needs}), package(id, id, version, "asset", source, &[]));
    r.e.installs = vec![
        brings("org.delta", "3.0.0", OFFICIAL, json!([])),
        brings("org.gamma", "0.9.0", FRIENDS, json!([{"id": "org.epsilon", "version": "1.0.0"}])),
        brings("org.epsilon", "1.0.0", FRIENDS, json!([])),
    ];
    r.page(Id::About); // away and back: the page is read again, the backup's list with it
    r.page(Id::Packages);
    r.later_all();
    r.e.calls.clear();
    r
}

fn installed_ids(r: &Rig) -> Vec<String> {
    r.e.called("packages.install").iter().map(|p| format!("{} {} {}", p["id"].as_str().unwrap(), p["version"].as_str().unwrap(), p["source"].as_str().unwrap())).collect()
}

// Asked first, by name, then one after another, each only from the repository it came from: the same ID in another proves
// nothing. The backup's version where it is still offered, else the one the engine would install; what another brought
// is not installed twice. Nothing is asked for when nothing is named.
#[test]
fn a_restored_backups_packages_are_installed_from_where_they_came() {
    assert!(available().c.bar_tools().iter().all(|t| t.label != "Restore packages"), "no backup, no action");
    let mut r = restored(&[("org.gamma", "0.1.0", FRIENDS), ("org.epsilon", "1.0.0", FRIENDS), ("org.delta", "3.0.0", OFFICIAL), ("org.beta2", "1.0.0", FRIENDS), ("org.alpha2", "1.0.0", ""), ("org.stranger", "1.0.0", "https://off.example.org")]);
    // The same ID as one the backup had from the friend's, in the official one: not that package.
    r.e.offers[0].1.push(offered("org.beta2", "Not it", "1.0.0", json!({"clap": 1})));
    r.page(Id::Packages);
    r.later_all();
    r.e.calls.clear();
    r.tool("Restore packages");
    let (title, message, choices) = r.notice.clone().unwrap();
    assert_eq!((title.as_str(), choices), ("Install the backup's packages?", vec!["Install".to_string(), "Forget them".into(), "Cancel".into()]));
    assert!(message.starts_with("My org.gamma 0.9.0, My org.epsilon 1.0.0, My org.delta 3.0.0. 3.6 KB to download."), "{message}");
    assert!(message.ends_with("My org.beta2, My org.alpha2, My org.stranger."), "what cannot come back is named: {message}");
    assert!(r.e.calls.is_empty(), "nothing before the answer");
    r.answer_notice("Install");
    r.later_all();
    assert_eq!(installed_ids(&r), [format!("org.gamma 0.9.0 {FRIENDS}"), format!("org.delta 3.0.0 {OFFICIAL}")], "Epsilon came with Gamma");
    assert!(r.said().contains("org.gamma 0.9.0 installed. org.delta 3.0.0 installed."), "{:?}", r.said());
    assert_eq!(r.e.methods().iter().filter(|m| *m == "packages.repositories").count(), 1, "the lists are read again once, at the end");
}

// An older version the backup had is installed when its repository still has it, not when it is not recommended.
#[test]
fn a_restored_package_comes_back_at_its_own_version() {
    for (yanked, version) in [("", "2.0.0"), ("it crashes", "3.0.0")] {
        let mut r = restored(&[("org.delta", "2.0.0", OFFICIAL)]);
        let mut older = r.e.offers[0].1[1]["versions"][0].clone();
        older["version"] = json!("2.0.0");
        older["yanked"] = json!(yanked);
        r.e.offers[0].1[1]["versions"].as_array_mut().unwrap().push(older);
        r.page(Id::About);
        r.page(Id::Packages);
        r.later_all();
        r.tool("Restore packages");
        r.answer_notice("Install");
        assert_eq!(installed_ids(&r), [format!("org.delta {version} {OFFICIAL}")]);
    }
}

// One that fails is named and the others go on; one declined or canceled ends it. The list stays for another try.
#[test]
fn a_restored_package_that_fails_does_not_stop_the_others() {
    let mut r = restored(&[("org.gamma", "0.9.0", FRIENDS), ("org.delta", "3.0.0", OFFICIAL)]);
    r.e.installs.retain(|i| i.1 != "org.gamma"); // the fake's way to fail one
    r.tool("Restore packages");
    r.answer_notice("Install");
    r.later_all();
    assert_eq!(installed_ids(&r).len(), 2);
    assert!(r.danger_lines().join(" ").contains("My org.gamma: the package needs an asset library"), "{:?}", r.danger_lines());
    assert!(r.said().contains("org.delta 3.0.0 installed."), "{:?}", r.said());
    assert!(r.c.bar_tools().iter().any(|t| t.label == "Restore packages"), "Gamma is still wanted");

    // Code this device does not trust asks as any install does; Cancel ends it all.
    let mut r = restored(&[("org.gamma", "0.9.0", FRIENDS), ("org.delta", "3.0.0", OFFICIAL)]);
    r.e.install_code = vec![("org.gamma".into(), json!([{"kind": "clap", "name": "Fuzz", "version": "1.0", "platform": "macos-arm64", "status": "unknown", "key": "1234abcd5678ef90", "keyName": "", "publicKey": "c0ffee"}]))];
    r.tool("Restore packages");
    r.answer_notice("Install");
    r.later_all();
    r.answer_notice("Cancel");
    r.later_all();
    assert_eq!(installed_ids(&r).len(), 1, "nothing after the one declined");
    assert!(rows(r.ui()).iter().all(|x| !x.off), "the page is usable again");

    let mut r = restored(&[("org.gamma", "0.9.0", FRIENDS), ("org.delta", "3.0.0", OFFICIAL)]);
    (r.e.progress, r.e.job_polls) = (Some((1, 2)), 3);
    r.tool("Restore packages");
    r.answer_notice("Install");
    r.later();
    r.tool("Cancel install");
    r.later_all();
    assert_eq!(installed_ids(&r).len(), 1, "canceled: nothing after it");
}

// What no repository here has can be forgotten, and the action goes.
#[test]
fn a_restored_backups_packages_can_be_forgotten() {
    let mut r = restored(&[("org.stranger", "1.0.0", "https://off.example.org")]);
    r.tool("Restore packages");
    assert_eq!(r.notice.as_ref().unwrap().2, ["Forget them", "Cancel"], "nothing to install");
    r.answer_notice("Cancel");
    assert!(r.e.calls.is_empty());
    r.tool("Restore packages");
    r.answer_notice("Forget them");
    assert_eq!(r.e.called("system.restorePackages"), [json!({"forget": true})]);
    assert!(r.c.bar_tools().iter().all(|t| t.label != "Restore packages"));
    let mut r = restored(&[("org.delta", "3.0.0", OFFICIAL)]);
    r.tool("Restore packages");
    r.answer_notice("Forget them");
    assert!(installed_ids(&r).is_empty() && r.e.restored_packages.is_empty());
}

// A package whose dependency carries an app too (L3 of the #714 review): the engine asks about one package at a time,
// so the prompt comes twice, and the install that goes in carries both yeses, not only the last.
#[test]
fn a_dependencys_app_is_asked_about_and_both_yeses_go_with_the_install() {
    let mut r = available();
    let app = |id: &str, name: &str| json!({"kind": "app", "id": id, "name": name, "version": "1.0.0", "platform": "macos-arm64", "status": "trusted", "key": "1234abcd5678ef90", "keyName": "Delta Audio", "publicKey": "c0ffee", "permissions": ["play"], "granted": null});
    r.e.install_code = vec![("org.delta".into(), json!([app("com.example.gig", "Gig"), app("com.example.dep", "Helper")]))];
    r.e.installs = vec![(
        "https://packages.oscairn.org".into(), "org.delta".into(), "3.0.0".into(),
        json!({"added": 1, "skipped": 0, "notes": [], "code": [], "dependencies": []}),
        json!({"id": "org.delta", "version": "3.0.0", "kind": "package", "repository": "https://packages.oscairn.org", "sha256": "", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false, "name": "Delta Pack"}),
    )];
    bring(&mut r, "https://packages.oscairn.org", "org.delta", "3.0.0", "Delta Pack");
    r.later_all();
    let mut titles = vec![];
    for _ in 0..4 {
        let Some((title, _, _)) = r.notice.clone() else { break };
        titles.push(title);
        r.answer_notice("Install");
        r.later_all();
    }
    assert_eq!(titles, ["Install Gig?", "Install Helper?"], "each app asked about once");
    let sent = r.e.called("packages.install");
    let last = &sent.last().unwrap()["grant"];
    assert_eq!(last.as_object().map(|g| g.keys().cloned().collect::<Vec<_>>()), Some(vec!["com.example.dep".to_string(), "com.example.gig".to_string()]), "{last}");
    assert!(r.said().contains("org.delta 3.0.0 installed."), "{:?}", r.said());
}
