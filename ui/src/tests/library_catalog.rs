// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Package Manager (#991; ui/LIBRARY-APP.md D4 to D7) against the fake engine: the repositories read one after another
//! by jobs asked about until they end, the Available, Installed and Updates views narrowed by a repository, a tag and a
//! search, the detail panel with a package's parts under it, installing and uninstalling one, the questions for code this
//! device does not trust and for a different build already here, optional parts, and an install from a .olib file.

use super::library::*;
use super::*;
use crate::library::Outcome;
use std::collections::BTreeMap;

fn version(v: &str, types: serde_json::Value) -> serde_json::Value {
    json!({"version": v, "channel": "stable", "yanked": "", "incompatible": "", "sha256": format!("sha-{v}-0123456789abcdef"), "size": 5_242_880, "installed": 12_582_912,
        "types": types, "dependencies": [], "withdrawn": null, "exports": [{"platform": "", "address": format!("https://repo.example/exports/{v}.olib")}]})
}

fn package(id: &str, name: &str, versions: Vec<serde_json::Value>) -> serde_json::Value {
    json!({"id": id, "name": name, "summary": "Invented", "license": "CC0", "publisher": "Quill", "publisherKey": "0123456789abcdef", "tags": ["demo"], "versions": versions})
}

/// A library whose engine has one repository with a Performance package, a plugin and a Sounds package.
fn rig() -> Rig {
    let mut r = Rig::new(library());
    r.e.repos = vec![("https://repo.example".into(), "Example".into(), true), ("https://off.example".into(), "Off".into(), false)];
    r.e.repo_packages = vec![(
        "https://repo.example".into(),
        Ok(vec![
            package("org.example.pads", "Dawn Pads", vec![version("1.0.0", json!({"oscairn.performance": 3})), version("1.1.0", json!({"oscairn.performance": 3}))]),
            package("org.example.fuzz", "Fuzz Box", vec![version("2.0.0", json!({"clap": 1}))]),
            package("org.example.keys", "Felt Keys", vec![version("1.0.0", json!({"oscairn.sound": 5}))]),
        ]),
    )];
    r
}

/// Opens the Package Manager from Install..., answers what it asks (the plugin scan with `bundled`) and the jobs until it is read.
fn catalog(r: &mut Rig, bundled: &[(&str, &str)]) {
    r.tool("Install");
    r.c.take_menu().unwrap();
    r.c.chosen(1);
    r.settle();
    assert!(r.c.take_scan(), "the app's plugins are scanned each time the Package Manager opens");
    r.c.scanned(bundled.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<BTreeMap<_, _>>());
    r.c.show(); // as the shell does after each call into the Library
    r.later_all();
}

fn row(ui: &Shell, label: &str) -> crate::SettingData {
    rows(ui).into_iter().find(|r| r.label == label).unwrap_or_else(|| panic!("{label} in {:?}", labels(ui)))
}

/// A row's second line and its status.
fn about(ui: &Shell, label: &str) -> (String, String) {
    let r = row(ui, label);
    (r.detail.to_string(), r.status.to_string())
}

/// The cursor onto row `label`: the panel shows its package.
fn look(r: &mut Rig, label: &str) {
    let target = labels(r.ui()).iter().position(|l| l == label).unwrap_or_else(|| panic!("{label} in {:?}", labels(r.ui())));
    r.c.tap(target as i32);
    r.settle();
}

/// The panel's pinned button, as the window has it.
fn action(ui: &Shell) -> String {
    ui.global::<crate::PartState>().get_action().to_string()
}

/// The question open, answered with `choice`.
fn answer(r: &mut Rig, choice: Option<usize>) -> (String, String, Vec<String>) {
    let q = r.c.take_notice().expect("a question");
    r.c.noticed(choice);
    r.settle();
    r.later_all();
    q
}

// The Package Manager asks what is installed and which repositories are on, reads each one that is on by a job asked about
// every 100 ms, and lists what they offer in one list by name: each row its tags, publisher and version, and its status.
#[test]
fn the_repositories_are_read_by_jobs_and_listed() {
    let mut r = rig();
    r.e.calls.clear();
    r.tool("Install");
    r.c.take_menu().unwrap();
    r.c.chosen(1);
    r.settle();
    assert_eq!(r.e.methods(), ["packages.installed", "packages.repositories", "plugins.removeUnused", "packages.list"], "only the repository that is on is read");
    assert_eq!(r.e.called("packages.list"), [json!({"source": "https://repo.example"})]);
    assert_eq!(r.c.path(), ["Library", "Packages"]);
    assert_eq!(tabs(r.ui()), ["Available", "Installed", "Updates"], "views, not kinds: one package can hold several kinds");
    assert!(info(r.ui()).join(" ").contains("Reading Example..."), "{:?}", info(r.ui()));
    assert!(r.delayed.iter().any(|d| d.0 == "packages.job" && d.1 == std::time::Duration::from_millis(100)), "asked about each 100 ms: {:?}", r.delayed);
    r.c.scanned(BTreeMap::new());
    r.later_all();
    assert_eq!(labels(r.ui()), ["Dawn Pads", "Felt Keys", "Fuzz Box"]);
    assert_eq!(about(r.ui(), "Dawn Pads"), ("demo · Quill · v1.1.0".to_string(), "Available".to_string()));
    assert!(info(r.ui()).join(" ").contains("From Example."), "{:?}", info(r.ui()));
    // The sidebar: the repositories, then the tags, as the Library's sidebar has them.
    assert_eq!(r.side_labels(), ["Repositories", "All repositories", "Example", "+ Add repository...", "Manage repositories...", "Tags", "demo"]);
    // Packages are asked about nothing more at rest.
    r.e.calls.clear();
    r.settle();
    assert!(r.e.calls.is_empty());
}

// A repository that cannot be read is named with why, and the rest are listed.
#[test]
fn a_failed_repository_is_named() {
    let mut r = rig();
    r.e.repos.push(("https://broken.example".into(), "Broken".into(), true));
    r.e.repo_packages.push(("https://broken.example".into(), Err("its root key is not one this device trusts".into())));
    r.e.repo_packages[0].1 = Ok(vec![package("org.example.keys", "Felt Keys", vec![version("1.0.0", json!({"oscairn.sound": 5}))])]);
    catalog(&mut r, &[]);
    assert_eq!(labels(r.ui()), ["Felt Keys"]);
    let text = info(r.ui()).join(" ");
    assert!(text.contains("From Example. Not read: Broken (its root key is not one this device trusts)."), "{text}");
}

// With no repository on, the Package Manager says so and where they are turned on, and what is installed still lists; one
// that offers nothing says so.
#[test]
fn nothing_to_list_is_said() {
    let mut r = rig();
    r.e.repos = vec![("https://off.example".into(), "Off".into(), false)];
    r.e.installed_packages = vec![organ_here("1.0.0", json!([]))];
    catalog(&mut r, &[]);
    let text = info(r.ui()).join(" ");
    assert!(text.contains("No repository is on. Settings lists them."), "{text}");
    assert!(text.contains("No package repository is on. Repositories are turned on and added in the Settings app, on its Package repositories page."), "{text}");
    r.c.show_page(1);
    assert_eq!(labels(r.ui()), ["org.example.organ"], "installed, though no repository offers it");
    let mut r = rig();
    r.e.repo_packages = vec![("https://repo.example".into(), Ok(vec![]))];
    catalog(&mut r, &[]);
    assert!(info(r.ui()).join(" ").contains("The repositories you have on offer no packages."), "{:?}", info(r.ui()));
}

// The empty Library has a way to the Package Manager.
#[test]
fn an_empty_library_offers_the_catalog() {
    let mut r = Rig::new(vec![]);
    r.e.repos = vec![("https://repo.example".into(), "Example".into(), true)];
    r.e.repo_packages = vec![("https://repo.example".into(), Ok(vec![package("org.example.keys", "Felt Keys", vec![version("1.0.0", json!({"oscairn.sound": 5}))])]))];
    assert_eq!(labels(r.ui()), ["Browse the Catalog"]);
    r.c.show_page(1);
    r.settle();
    r.press_row("Browse the Catalog");
    r.settle();
    r.c.scanned(BTreeMap::new());
    r.later_all();
    assert_eq!(labels(r.ui()), ["Felt Keys"], "the Package Manager on Available");
    // Back from it is the Library, not Home.
    assert_eq!(r.c.back(), Outcome::Stay);
    assert_eq!(r.c.path(), ["Library", "Sounds"]);
}

// The search, the repository, the tag and the view narrow the list together.
#[test]
fn the_search_repository_tag_and_view_narrow_together() {
    let mut r = rig();
    r.e.repos.push(("https://community.example".into(), "Community".into(), true));
    let mut organ = package("org.example.organ", "Pipe Organ", vec![version("1.0.0", json!({"oscairn.performance": 1}))]);
    organ["tags"] = json!(["organ", "acoustic"]);
    let mut reverb = package("org.example.reverb", "Hall Reverb", vec![version("1.0.0", json!({"clap": 1})), version("1.2.0", json!({"clap": 1}))]);
    reverb["tags"] = json!(["effects"]);
    r.e.repo_packages.push(("https://community.example".into(), Ok(vec![organ, reverb])));
    r.e.installed_packages = vec![json!({"id": "org.example.reverb", "version": "1.0.0", "kind": "plugin", "repository": "https://community.example", "sha256": "", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false})];
    catalog(&mut r, &[]);
    assert_eq!(labels(r.ui()), ["Dawn Pads", "Felt Keys", "Fuzz Box", "Hall Reverb", "Pipe Organ"]);
    assert_eq!(tabs(r.ui()), ["Available", "Installed", "Updates (1)"]);
    assert_eq!(about(r.ui(), "Hall Reverb"), ("effects · Quill · v1.0.0 → 1.2.0".to_string(), "Update".to_string()));
    // The repository.
    r.pick("Community");
    assert_eq!(labels(r.ui()), ["Hall Reverb", "Pipe Organ"]);
    assert!(r.side().iter().any(|l| l.label == "Community" && l.on), "the chosen repository is lit");
    // A tag, whatever the package holds.
    r.pick("organ");
    assert_eq!(labels(r.ui()), ["Pipe Organ"]);
    r.pick("organ");
    assert_eq!(labels(r.ui()), ["Hall Reverb", "Pipe Organ"], "the chosen tag again lets it go");
    // The views.
    r.c.show_page(1);
    assert_eq!(labels(r.ui()), ["Hall Reverb"]);
    r.c.show_page(2);
    assert_eq!(labels(r.ui()), ["Hall Reverb"]);
    r.c.show_page(0);
    r.pick("All repositories");
    // The search: every word in the name, ID, summary, publisher or a tag.
    assert_eq!(r.c.ask_search(), Outcome::Prompt("Search the Catalog by name, tag or publisher".into(), String::new()));
    r.c.entered("pipe quill");
    assert_eq!(labels(r.ui()), ["Pipe Organ"]);
    assert_eq!(r.ui().global::<crate::LibraryState>().get_search(), "pipe quill", "the box shows it");
    r.c.ask_search();
    r.c.entered("zzz");
    assert!(labels(r.ui()).is_empty());
    assert!(info(r.ui()).join(" ").contains("Nothing here matches the search and filters."));
}

// What is installed says so with its version, an update is offered, a plugin that comes with the app is installed at its
// version, and a package that cannot be installed here is dimmed, with why in the panel.
#[test]
fn what_is_installed_is_marked() {
    let mut r = rig();
    r.e.installed_packages = vec![json!({"id": "org.example.pads", "version": "1.0.0", "kind": "library", "repository": "https://repo.example", "sha256": "sha-1.0.0-0123456789abcdef", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false})];
    let mut bad = version("3.0.0", json!({"oscairn.performance": 1}));
    bad["incompatible"] = json!("it needs a system update: Oscairn 9 or later");
    r.e.repo_packages[0].1.as_mut().unwrap().push(package("org.example.new", "Needs Update", vec![bad]));
    catalog(&mut r, &[("org.example.fuzz", "1.5.0")]);
    assert_eq!(about(r.ui(), "Dawn Pads"), ("demo · Quill · v1.0.0 → 1.1.0".to_string(), "Update".to_string()));
    assert_eq!(about(r.ui(), "Fuzz Box"), ("demo · Quill · v1.5.0 → 2.0.0".to_string(), "Update".to_string()), "built in at 1.5.0");
    look(&mut r, "Dawn Pads");
    let tools: Vec<String> = r.c.bar_tools().iter().map(|t| t.label.to_string()).collect();
    assert_eq!(tools, ["Update", "Uninstall", "Update all", "Install .olib..."], "an update first, and still a way to remove it");
    assert!(row(r.ui(), "Needs Update").off, "dimmed");
    look(&mut r, "Needs Update");
    assert!(info(r.ui()).join(" ").contains("On this device: it needs a system update: Oscairn 9 or later"), "{:?}", info(r.ui()));
    assert_eq!(action(r.ui()), "", "nothing to do here: no button");
    assert_eq!(r.c.path(), ["Library", "Packages"], "a tap shows the package; it opens nothing");
    assert_eq!(r.c.take_notice(), None, "and asks nothing");
}

// The panel: the package's name, version, where it is from and whether it is signed, its tags and summary, then its details;
// no addresses to download for another device, which it cannot do; the button pinned at its foot.
#[test]
fn the_panel_shows_the_package_and_its_action() {
    let mut r = rig();
    catalog(&mut r, &[]);
    look(&mut r, "Dawn Pads");
    let text = info(r.ui());
    assert_eq!(text[..4], ["Dawn Pads", "v1.1.0 · Example · Signed", "demo", "Invented"], "{text:?}");
    let joined = text.join(" "); // long lines wrap in the panel
    assert!(joined.contains("License: CC0") && joined.contains("Publisher: Quill, key 0123 4567 89ab cdef"), "{text:?}");
    assert!(joined.contains("Size: 5.0 MB to download, 12.0 MB installed"), "{text:?}");
    assert!(!text.iter().any(|t| t.contains("another device") || t.contains(".olib")), "no dead download rows: {text:?}");
    assert_eq!(action(r.ui()), "Install");
    assert_eq!(r.c.bar_tools().iter().map(|t| t.label.to_string()).collect::<Vec<_>>(), ["Install", "Install .olib..."]);
}

// Install asks first, then runs the job in the Package Manager, which stays open: asked about until it ends, then said, and
// the package is Installed in place.
#[test]
fn a_package_is_installed_from_its_row() {
    let mut r = rig();
    catalog(&mut r, &[]);
    r.press_row("Dawn Pads");
    r.e.calls.clear();
    let (title, message, choices) = answer(&mut r, Some(1));
    assert_eq!((title.as_str(), message.as_str(), choices), ("Install Dawn Pads 1.1.0?", "It is offered by Example. It is 5.0 MB.", vec!["Install".to_string(), "Cancel".to_string()]));
    assert!(r.e.called("packages.install").is_empty(), "Cancel installs nothing");
    // The panel's button: the same question.
    r.c.panel_action();
    r.settle();
    answer(&mut r, Some(0));
    assert_eq!(r.e.called("packages.install"), [json!({"source": "https://repo.example", "id": "org.example.pads", "acceptUnsignedCode": false, "replace": false, "version": "1.1.0"})]);
    assert!(r.e.methods().iter().filter(|m| *m == "packages.job").count() >= 2, "asked about until it ended: {:?}", r.e.methods());
    assert_eq!(footer(r.ui()).0, "Dawn Pads 1.1.0 installed. Its builds are in the plugin store.");
    assert_eq!(r.c.path(), ["Library", "Packages"], "the Package Manager stays");
    assert_eq!(about(r.ui(), "Dawn Pads").1, "Installed", "read again: installed in place");
    look(&mut r, "Dawn Pads");
    assert_eq!(action(r.ui()), "Uninstall");
}

// Code this device does not trust asks first. Signed by the publisher's own key: trust it (for plugins) and install; a
// stranger's key: trust it, or install this once; unsigned: install this once or not.
#[test]
fn code_from_an_unknown_source_asks_first() {
    let code = |status: &str, key: &str| json!([{"kind": "clap", "name": "Fuzz", "version": "2.0.0", "platform": "linux-arm64", "status": status, "key": key, "keyName": "", "publicKey": "pub-key-bytes"}]);
    let install = |r: &mut Rig| {
        r.press_row("Fuzz Box");
        answer(r, Some(0));
    };
    let mut r = rig();
    let mut fuzz = package("org.example.fuzz", "Fuzz Box", vec![version("2.0.0", json!({"clap": 1}))]);
    fuzz["_code"] = code("unknown", "0123456789abcdef");
    r.e.repo_packages[0].1 = Ok(vec![fuzz]);
    catalog(&mut r, &[]);
    r.e.calls.clear();
    install(&mut r);
    let (title, message, choices) = r.c.take_notice().expect("the question");
    assert_eq!(title, "Trust Quill to install plugins?");
    assert!(message.contains("Key fingerprint: 0123 4567 89ab cdef"), "{message}");
    assert_eq!(choices, ["Trust and install", "Cancel"]);
    assert_eq!(r.e.called("packages.install").len(), 1);
    r.c.noticed(Some(0));
    r.settle();
    r.later_all();
    assert_eq!(r.e.called("trust.set"), [json!({"key": "pub-key-bytes", "name": "Quill", "scope": ["plugins"], "revoked": false})]);
    let installs = r.e.called("packages.install");
    assert_eq!(installs.len(), 2);
    assert_eq!(installs[1]["acceptUnsignedCode"], false);
    assert_eq!(footer(r.ui()).0, "Fuzz Box 2.0.0 installed. Its builds are in the plugin store.");
    // A stranger's key: Install anyway, this once, says yes to the code.
    let mut r = rig();
    let mut fuzz = package("org.example.fuzz", "Fuzz Box", vec![version("2.0.0", json!({"clap": 1}))]);
    fuzz["_code"] = code("unknown", "ffffeeeeddddcccc");
    r.e.repo_packages[0].1 = Ok(vec![fuzz.clone()]);
    catalog(&mut r, &[]);
    install(&mut r);
    let (title, _, choices) = r.c.take_notice().unwrap();
    assert_eq!((title.as_str(), choices), ("Install code from an unknown key?", vec!["Trust this key".to_string(), "Install anyway".to_string(), "Cancel".to_string()]));
    r.e.calls.clear();
    r.c.noticed(Some(1));
    r.settle();
    r.later_all();
    assert!(r.e.called("trust.set").is_empty(), "nothing is trusted unless the user says so");
    assert_eq!(r.e.called("packages.install")[0]["acceptUnsignedCode"], true);
    // Unsigned, canceled: nothing more is asked.
    let mut r = rig();
    let mut unsigned = package("org.example.fuzz", "Fuzz Box", vec![version("2.0.0", json!({"clap": 1}))]);
    unsigned["_code"] = code("unsigned", "");
    r.e.repo_packages[0].1 = Ok(vec![unsigned]);
    catalog(&mut r, &[]);
    install(&mut r);
    let (title, _, choices) = r.c.take_notice().unwrap();
    assert_eq!((title.as_str(), choices.len()), ("Install unsigned code?", 2));
    r.e.calls.clear();
    r.c.noticed(None);
    r.settle();
    r.later_all();
    assert!(r.e.calls.is_empty());
}

// A different build of the same version already here is installed over only when the user says so, having seen both.
#[test]
fn a_different_build_is_replaced_only_when_asked() {
    let mut r = rig();
    r.e.installed_packages = vec![json!({"id": "org.example.pads", "version": "1.1.0", "kind": "library", "repository": "https://repo.example", "sha256": "other-build-sha-0123456789", "signers": ["1111222233334444"], "otherBuild": false, "withdrawn": null, "dependency": false})];
    catalog(&mut r, &[]);
    look(&mut r, "Dawn Pads");
    assert_eq!(action(r.ui()), "Install the repository's build");
    r.e.calls.clear();
    r.press_row("Dawn Pads");
    let (title, message, choices) = r.c.take_notice().expect("the question");
    assert_eq!((title.as_str(), choices), ("Install the repository's build?", vec!["Install the repository's build".to_string(), "Cancel".to_string()]));
    assert!(message.contains("Installed: archive other-build-sha-, signed by key 1111 2222 3333 4444") && message.contains("Example's: archive sha-1.1.0-012345,"), "{message}");
    assert!(r.e.called("packages.install").is_empty());
    r.c.noticed(Some(0));
    r.settle();
    r.later_all();
    assert_eq!(r.e.called("packages.install")[0]["replace"], true);
}

// A refusal of the engine (another job running) is said.
#[test]
fn a_refused_install_is_said() {
    let mut r = rig();
    catalog(&mut r, &[]);
    r.e.fail.push(("packages.install".into(), "another job is running".into()));
    r.press_row("Dawn Pads");
    answer(&mut r, Some(0));
    assert_eq!(footer(r.ui()).0, "another job is running");
    assert_eq!(r.c.path(), ["Library", "Packages"]);
}

/// A package with two optional parts and a required one; the index names none of them.
pub(super) fn organ() -> serde_json::Value {
    let part = |id: &str, role: &str, items: u64| json!({"kind": "library", "role": role, "id": format!("org.example.organ.{id}"), "version": "1.0.0", "name": "", "items": items, "size": 1_048_576, "installed": 2_097_152});
    let mut v = version("1.0.0", json!({"oscairn.performance": 1}));
    v["parts"] = json!([part("init", "required", 1), part("examples", "optional", 24), part("more", "optional", 1)]);
    package("org.example.organ", "Pipe Organ", vec![v])
}

fn organ_here(version: &str, parts: serde_json::Value) -> serde_json::Value {
    json!({"id": "org.example.organ", "version": version, "kind": "package", "repository": "https://repo.example", "sha256": format!("sha-{version}-0123456789abcdef"), "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false, "parts": parts})
}

/// The Parts menu's entries: each one's label and whether it is ticked.
fn parts(r: &mut Rig) -> Vec<(String, bool)> {
    r.tool("Parts...");
    let (_, items) = r.c.take_menu().expect("the Parts menu");
    items.iter().map(|i| (i.label.to_string(), i.tick == Some(true))).collect()
}

// A package's optional parts are ticked in the Parts menu, all for a first install; what is let go of is left out of it.
// The required part is in the panel, marked so, and is no choice.
#[test]
fn optional_parts_are_chosen_for_a_first_install() {
    let mut r = rig();
    r.e.repo_packages[0].1 = Ok(vec![organ()]);
    catalog(&mut r, &[]);
    look(&mut r, "Pipe Organ");
    let text = info(r.ui());
    let at = text.iter().position(|t| t == "Included parts").expect("the parts");
    assert_eq!(text[at + 1..at + 4], ["✓ init  ·  required", "✓ examples  ·  optional", "✓ more  ·  optional"]);
    assert_eq!(parts(&mut r), [("examples".to_string(), true), ("more".to_string(), true)], "the required part is no choice");
    r.c.chosen(0);
    r.settle();
    assert_eq!(parts(&mut r), [("examples".to_string(), false), ("more".to_string(), true)]);
    r.press_row("Pipe Organ");
    answer(&mut r, Some(0));
    assert_eq!(r.e.called("packages.install")[0]["optional"], json!(["org.example.organ.more"]));
}

// An update takes the optional parts installed; one new in it is off until chosen.
#[test]
fn an_update_keeps_the_choice_and_leaves_a_new_part_out() {
    let mut r = rig();
    let named = json!([{"kind": "library", "role": "optional", "id": "org.example.organ.examples", "version": "0.9.0", "name": "Organ Examples"}]);
    r.e.installed_packages = vec![organ_here("0.9.0", named)];
    r.e.repo_packages[0].1 = Ok(vec![organ()]);
    catalog(&mut r, &[]);
    look(&mut r, "Pipe Organ");
    assert_eq!(parts(&mut r), [("Organ Examples".to_string(), true), ("more".to_string(), false)]);
    r.press_row("Pipe Organ");
    let (title, ..) = answer(&mut r, Some(0));
    assert_eq!(title, "Update Pipe Organ 1.0.0?");
    assert_eq!(r.e.called("packages.install")[0]["optional"], json!(["org.example.organ.examples"]));
}

// On a package installed and current a part acts at once: adding one installs it alone, removing one asks first and says
// whose items used it.
#[test]
fn a_part_is_added_to_and_removed_from_a_package_installed() {
    let mut r = rig();
    let named = json!([{"kind": "library", "role": "optional", "id": "org.example.organ.examples", "version": "1.0.0", "name": "Organ Examples"}]);
    r.e.installed_packages = vec![organ_here("1.0.0", named)];
    r.e.repo_packages[0].1 = Ok(vec![organ()]);
    catalog(&mut r, &[]);
    look(&mut r, "Pipe Organ");
    assert_eq!(parts(&mut r), [("Organ Examples".to_string(), true), ("more".to_string(), false)]);
    r.c.chosen(0);
    r.settle();
    let (title, _, choices) = answer(&mut r, Some(1));
    assert_eq!((title.as_str(), choices), ("Remove Organ Examples?", vec!["Remove".to_string(), "Cancel".to_string()]));
    assert!(r.e.called("packages.removePart").is_empty(), "Cancel removes nothing");
    parts(&mut r);
    r.c.chosen(0);
    r.settle();
    answer(&mut r, Some(0));
    assert_eq!(r.e.called("packages.removePart"), [json!({"id": "org.example.organ", "part": "org.example.organ.examples"})]);
    assert_eq!(footer(r.ui()).0, "Organ Examples removed. Yours that used it: Evening Strings.");
    assert_eq!(r.c.path(), ["Library", "Packages"], "the Package Manager stays");
    look(&mut r, "Pipe Organ");
    parts(&mut r);
    r.c.chosen(1);
    r.settle();
    r.later_all();
    assert_eq!(r.e.called("packages.addPart"), [json!({"id": "org.example.organ", "part": "org.example.organ.more"})]);
    assert!(r.e.called("packages.install").is_empty(), "the rest of it is not touched");
}

// RFC 0050 (#991): a package's init library is one of its parts. The Installed view lists the package once, its parts in
// the panel under it, never a row of their own; Uninstall removes the package by its own ID, its parts with it, and the
// list is read until it is gone.
#[test]
fn a_packages_parts_live_under_it_and_go_with_it() {
    let mut r = rig();
    let here = json!([
        {"kind": "library", "role": "required", "id": "org.example.organ.init", "version": "1.0.0", "name": "Organ Init"},
        {"kind": "library", "role": "optional", "id": "org.example.organ.examples", "version": "1.0.0", "name": "Organ Examples"}]);
    r.e.installed_packages = vec![organ_here("1.0.0", here)];
    r.e.repo_packages[0].1 = Ok(vec![organ()]);
    catalog(&mut r, &[]);
    r.c.show_page(1);
    r.settle();
    assert_eq!(labels(r.ui()), ["Pipe Organ"], "one row: no init of its own");
    look(&mut r, "Pipe Organ");
    let text = info(r.ui());
    let at = text.iter().position(|t| t == "Included parts").expect("the parts");
    assert_eq!(text[at + 1..at + 4], ["✓ Organ Init  ·  required", "✓ Organ Examples  ·  optional", "+ more  ·  optional"]);
    assert_eq!(action(r.ui()), "Uninstall");
    r.e.calls.clear();
    r.press_row("Pipe Organ");
    assert_eq!(r.e.called("packages.removal"), [json!({"id": "org.example.organ"})]);
    let (title, message, choices) = answer(&mut r, Some(0));
    assert_eq!((title.as_str(), message.as_str(), choices), ("Remove Pipe Organ?", "It is removed from this device, with every part it holds.", vec!["Remove".to_string(), "Cancel".to_string()]));
    assert_eq!(r.e.called("packages.uninstall"), [json!({"id": "org.example.organ"})], "the package's own ID, never a part's");
    assert_eq!(footer(r.ui()).0, "Pipe Organ removed.");
    assert!(r.c.take_rescan_plugins(), "uninstalling a package triggers a plugin rescan (#1008)");
    assert!(!r.c.take_rescan_plugins(), "rescan flag is consumed once");
    assert!(labels(r.ui()).is_empty(), "nothing installed: {:?}", labels(r.ui()));
    assert!(info(r.ui()).join(" ").contains("Nothing is installed from a package yet."));
    r.c.show_page(0);
    assert_eq!(about(r.ui(), "Pipe Organ").1, "Available");
}

// Canceling while what uses it is checked, or at the question, removes nothing; a refused removal is said.
#[test]
fn a_canceled_or_refused_removal_removes_nothing() {
    let mut r = rig();
    r.e.installed_packages = vec![organ_here("1.0.0", json!([]))];
    r.e.repo_packages[0].1 = Ok(vec![organ()]);
    catalog(&mut r, &[]);
    r.c.show_page(1);
    r.settle();
    look(&mut r, "Pipe Organ");
    // Asked, not yet answered: what uses it is being checked.
    let at = r.c.bar_tools().iter().position(|t| t.label == "Uninstall").unwrap();
    r.c.tool(at);
    let (title, message, choices) = r.c.take_notice().expect("asked at once");
    assert_eq!((title.as_str(), message.as_str(), choices), ("Remove Pipe Organ?", "Checking what uses it...", vec!["Cancel".to_string()]));
    r.c.noticed(None); // canceled before the answer
    r.settle();
    assert_eq!(r.c.take_notice(), None, "the answer asks nothing");
    r.tool("Uninstall");
    answer(&mut r, Some(1));
    assert!(r.e.called("packages.uninstall").is_empty());
    r.e.fail.push(("packages.uninstall".into(), "a job is running".into()));
    r.tool("Uninstall");
    answer(&mut r, Some(0));
    let (title, message, _) = r.c.take_notice().expect("said");
    assert_eq!((title.as_str(), message.as_str()), ("Pipe Organ was not removed", "a job is running"));
    assert_eq!(labels(r.ui()), ["Pipe Organ"]);
}

// Install .olib... is in the row under the top bar (and on the bar): the file chooser for an archive, over the Package
// Manager, which Back returns to.
#[test]
fn an_olib_is_installed_from_the_package_manager() {
    let mut r = rig();
    catalog(&mut r, &[]);
    assert!(r.ui().global::<crate::LibraryState>().get_olib(), "the button shows");
    // By the cursor alone: up from the list to the row, along it to its last stop, a press.
    r.act(Action::Move { pane: None, by: 1 });
    r.act(Action::Move { pane: None, by: -1 });
    r.act(Action::End(1));
    assert!(r.ui().global::<crate::LibraryState>().get_olib_cursor(), "the cursor on Install .olib...");
    r.act(Action::Confirm(None));
    assert_eq!(r.c.path().last().unwrap(), "Install a library, an exported Performance or Sound, or a plugin package");
    assert_eq!(r.c.back(), Outcome::Stay);
    assert_eq!(r.c.path(), ["Library", "Packages"]);
    r.tool("Install .olib...");
    assert_eq!(r.c.path().last().unwrap(), "Install a library, an exported Performance or Sound, or a plugin package");
}

// #1037: Update all sequentially updates every updatable package with calm progress, continues past individual failures,
// refreshes installed packages and unused plugin versions at the end, and Clean up unused versions reclaims space.
#[test]
fn update_all_and_cleanup_unused_versions_in_packages() {
    let mut r = rig();
    r.e.installed_packages = vec![
        json!({"id": "org.example.pads", "version": "1.0.0", "kind": "library", "repository": "https://repo.example", "sha256": "", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false}),
        json!({"id": "org.example.keys", "version": "0.9.0", "kind": "library", "repository": "https://repo.example", "sha256": "", "signers": [], "otherBuild": false, "withdrawn": null, "dependency": false}),
    ];
    r.e.fail_install_ids = vec!["org.example.pads".into()];
    r.e.unused_plugins = vec![
        json!({"format": "clap", "id": "org.example.fuzz", "version": "1.0.0", "name": "Fuzz Box", "bytes": 10 * 1024 * 1024}),
        json!({"format": "clap", "id": "org.example.pads", "version": "0.8.0", "name": "Dawn Pads", "bytes": 5 * 1024 * 1024}),
    ];
    catalog(&mut r, &[]);
    let tools: Vec<String> = r.c.bar_tools().iter().map(|t| t.label.to_string()).collect();
    assert!(tools.contains(&"Update all".to_string()), "Update all shown when updates exist: {tools:?}");
    assert!(tools.contains(&"Clean up unused versions (reclaim 15.0 MB)".to_string()), "Cleanup shown when unused exist: {tools:?}");

    // Trigger Update all: first package fails, second still proceeds, calm progress and summary, refreshes installed & unused.
    r.e.calls.clear();
    r.tool("Update all");
    assert_eq!(footer(r.ui()).0, "Updating 1 of 2…");
    r.later_all();
    let installs = r.e.called("packages.install");
    assert_eq!(installs.len(), 2, "both updatable packages were attempted sequentially: {installs:?}");
    assert_eq!(footer(r.ui()).0, "Updated 1 of 2 (1 failed).");
    assert!(!r.e.called("packages.installed").is_empty(), "installed list refreshed after Update all");
    assert!(r.e.called("plugins.removeUnused").contains(&json!({"remove": []})), "unused versions re-checked after Update all");

    // Clean up unused versions sends the listed PluginVersion entries, shows summary, and refreshes.
    r.e.calls.clear();
    r.tool("Clean up unused versions (reclaim 15.0 MB)");
    assert_eq!(footer(r.ui()).0, "Removed 2 unused versions, reclaimed 15.0 MB.");
    let remove_calls = r.e.called("plugins.removeUnused");
    assert_eq!(
        remove_calls[0],
        json!({"remove": [
            {"format": "clap", "id": "org.example.fuzz", "version": "1.0.0"},
            {"format": "clap", "id": "org.example.pads", "version": "0.8.0"}
        ]})
    );
    assert_eq!(remove_calls[1], json!({"remove": []}), "re-checked after cleanup");
    let tools_after: Vec<String> = r.c.bar_tools().iter().map(|t| t.label.to_string()).collect();
    assert!(!tools_after.iter().any(|t| t.starts_with("Clean up unused versions")), "hidden once reclaimed: {tools_after:?}");
}
