// SPDX-License-Identifier: AGPL-3.0-or-later
//! The install prompt (RFC 0022, "Permissions"; #710): before an app is installed, and before an update that asks for
//! more, the person sees its name, its publisher (and whether its key is trusted) and each permission it asks for in
//! plain words, then confirms or declines. `system`, `network` and `background` are then asked one by one. Declining
//! any page installs nothing. The engine refuses such an install until the trusted client sends the person's yes as
//! `grant` (docs/control-protocol.md, "Apps in packages"); the refusal carries the apps (`code`), which this reads.
//! Each page is a notice (notice.rs): the dial, the knobs and the arrows move between its choices, a press chooses.

use crate::library::{describe_signer, Signer};
use serde_json::{json, Map, Value};

/// Each permission an app may ask for, in plain words: its name, its heading and what it lets the app do. The one table
/// the prompt reads; docs/control-protocol.md lists it, and a test holds the docs and the engine's grant tables to it.
pub const PERMISSIONS: [(&str, &str, &str); 10] = [
    ("play", "Play", "play notes, start and stop the transport, change scenes and move the Performance's controls"),
    ("edit", "Edit", "change the open Performance: its parts, sounds, routing and parameters"),
    ("library", "Library", "read and change your library: Sounds, Performances, setlists and samples"),
    ("system", "System", "change the device itself: install and remove software, trust keys, and set up audio and controllers"),
    ("controls", "Controls", "use the knobs, buttons and pads while it is in front"),
    ("midi", "MIDI", "receive MIDI from the device's inputs and send MIDI to its outputs"),
    ("audio", "Audio", "add its own sound to what you hear"),
    ("background", "Background", "keep its controls, MIDI and sound while another app is in front"),
    ("network", "Network", "connect to your network and the internet"),
    ("files", "Files", "read your library's files, and drives and folders you choose"),
];

/// Asked one by one after the list, each its own yes (RFC 0022).
pub const ALONE: [&str; 3] = ["system", "network", "background"];

/// The engine's machine-readable reason in a code refusal's `data.reason` (performance.cpp `installParts`): code
/// from an unknown source waits for the unsigned-code question, or an app waits for the install prompt's permissions.
pub const REASON_UNKNOWN_SOURCE: &str = "unknown-source";
pub const REASON_PERMISSIONS: &str = "permissions";

/// Format (`Cf`) and default-ignorable/invisible characters that can hide, reorder, or forge text
/// in names or prompts. Matches `core/package/rust/src/rules.rs::is_hidden_or_format` (excluding
/// `Cc` controls, which `clean` turns into spaces).
fn is_hidden_or_format(c: char) -> bool {
    let cp = u32::from(c);
    matches!(
        cp,
        0xAD | 0x34F | 0x61C | 0x6DD | 0x70F | 0x8E2 | 0x3164 | 0xFEFF | 0xFFA0 | 0x110BD | 0x110CD
    ) || [
        (0x600, 0x605),
        (0x890, 0x891),
        (0x115F, 0x1160),
        (0x17B4, 0x17B5),
        (0x180B, 0x180F),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x206F),
        (0xFE00, 0xFE0F),
        (0xFFF9, 0xFFFB),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0000, 0xE007F),
        (0xE0100, 0xE01EF),
    ]
    .iter()
    .any(|&(lo, hi)| (lo..=hi).contains(&cp))
}

/// Strips hidden/format characters and flattens control characters and whitespace into single ASCII spaces.
pub fn clean(text: &str) -> String {
    let flat: String = text.chars().filter(|c| !is_hidden_or_format(*c)).map(|c| if c.is_control() || c.is_whitespace() { ' ' } else { c }).collect();
    flat.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Text from a package as the prompt shows it: a name is not under the app's signature and may hold anything. Line breaks
/// and other control characters become spaces, the characters that reorder or hide text (bidi overrides and isolates,
/// zero-width marks, format/invisible ranges) go, runs of spaces are one, and past `max` characters it is cut with an ellipsis.
pub fn shown(text: &str, max: usize) -> String {
    let one = clean(text);
    if one.chars().count() <= max {
        return one;
    }
    format!("{}…", one.chars().take(max.saturating_sub(1)).collect::<String>().trim_end())
}

/// The longest name, version and key name the prompt shows (`shown`).
const NAME: usize = 40;
const VERSION: usize = 24;

fn words(permission: &str) -> (&str, &str) {
    PERMISSIONS.iter().find(|p| p.0 == permission).map_or((permission, permission), |p| (p.1, p.2))
}

/// An app the install carries, as the engine judged it (`code`, kind `app`).
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub signer: Signer,
    pub id: String,
    pub asks: Vec<String>,
    /// What the newest version here was granted; None for a first install.
    pub granted: Option<Vec<String>>,
}

impl App {
    fn from_json(v: &Value) -> Option<App> {
        if v["kind"] != "app" {
            return None;
        }
        let list = |v: &Value| v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>());
        Some(App { signer: Signer::from_json(v), id: v["id"].as_str().unwrap_or_default().into(), asks: list(&v["permissions"]).unwrap_or_default(), granted: list(&v["granted"]) })
    }

    /// What this install would add: everything for a first install, what the version here lacks for an update.
    fn added(&self) -> Vec<&str> {
        self.asks.iter().map(String::as_str).filter(|p| self.granted.as_ref().is_none_or(|g| !g.iter().any(|x| x == p))).collect()
    }

    /// Whether it waits for the person's yes: a first install, or an update asking for more.
    fn waits(&self) -> bool {
        self.granted.is_none() || !self.added().is_empty()
    }

    fn trusted(&self) -> bool {
        self.signer.status == "trusted"
    }
}

/// One page as a notice shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub title: String,
    /// Said apart from the message, marked: an unknown publisher. Empty when the publisher is trusted.
    pub warning: String,
    pub message: String,
    pub choices: Vec<String>,
}

/// What an answer comes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// The next page to show.
    Next(Page),
    /// Every page confirmed: the install again with this `grant`, and with `acceptUnsignedCode` when `accept` (an app of
    /// an unknown publisher, which the pages marked).
    Confirmed { grant: Value, accept: bool },
    /// Declined or closed: nothing is installed.
    Declined,
}

/// The prompt for the apps an install waits on: a page for each app, then one for each of its `ALONE` permissions new.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    apps: Vec<App>,
    /// Each page: the app, and the permission it asks about alone (None: the app's list).
    pages: Vec<(usize, Option<&'static str>)>,
    at: usize,
}

impl Prompt {
    /// From the signers an install's refusal carries; None when no app among them waits for a yes.
    pub fn from_code(code: &Value) -> Option<Prompt> {
        let apps: Vec<App> = code.as_array()?.iter().filter_map(App::from_json).filter(App::waits).collect();
        let mut pages = Vec::new();
        for (i, a) in apps.iter().enumerate() {
            pages.push((i, None));
            let added = a.added();
            pages.extend(ALONE.iter().filter(|p| added.contains(p)).map(|p| (i, Some(*p))));
        }
        (!apps.is_empty()).then_some(Prompt { apps, pages, at: 0 })
    }

    /// The page shown now.
    pub fn page(&self) -> Page {
        let (i, alone) = self.pages[self.at];
        let a = &self.apps[i];
        let id = shown(&a.id, 64);
        let name = if shown(&a.signer.name, NAME).is_empty() { id.clone() } else { shown(&a.signer.name, NAME) };
        let version = shown(&a.signer.version, VERSION);
        let signer = Signer { key_name: shown(&a.signer.key_name, NAME), ..a.signer.clone() };
        let warning = match a.signer.status.as_str() {
            "trusted" => String::new(),
            "unsigned" => "Unknown publisher: this app is not signed, so who made it cannot be checked.".into(),
            _ => "Unknown publisher: this app is signed by a key you do not trust for apps.".into(),
        };
        let bullets = |list: &[&str]| list.iter().map(|p| format!("• {}: {}", words(p).0, words(p).1)).collect::<Vec<_>>().join("\n");
        if let Some(p) = alone {
            return Page {
                title: format!("Allow {} for {name}?", words(p).0),
                warning,
                message: format!("{name} asks to {}.\n\nIf you do not allow it, nothing is installed.", words(p).1),
                choices: vec!["Allow".into(), "Don't allow".into()],
            };
        }
        let mut message = format!("{name} {version} ({id}). {}.", describe_signer(&signer));
        let asks: Vec<&str> = a.asks.iter().map(String::as_str).collect();
        match &a.granted {
            None if asks.is_empty() => message += "\n\nIt asks for nothing more than every app has: what it needs to show itself, and a folder for its own data.",
            None => message += &format!("\n\nIt will be able to:\n{}", bullets(&asks)),
            Some(granted) => {
                message += &format!("\n\nThis version also asks to:\n{}", bullets(&a.added()));
                let kept: Vec<&str> = granted.iter().map(String::as_str).collect();
                if !kept.is_empty() {
                    message += &format!("\n\nIt can already:\n{}", bullets(&kept));
                }
            }
        }
        let first = a.granted.is_none();
        Page { title: if first { format!("Install {name}?") } else { format!("Update {name} to {version}?") }, warning, message, choices: vec![if first { "Install" } else { "Update" }.into(), "Cancel".into()] }
    }

    /// The answer to the page shown: its first choice goes on, anything else (or none) declines.
    pub fn answer(&mut self, choice: Option<usize>) -> Answer {
        if choice != Some(0) {
            return Answer::Declined;
        }
        self.at += 1;
        if self.at < self.pages.len() {
            return Answer::Next(self.page());
        }
        // Bound to what the pages showed: the engine installs it only for this version and this signing key.
        let grant: Map<String, Value> = self.apps.iter().map(|a| (a.id.clone(), json!({"version": a.signer.version, "key": a.signer.public_key, "permissions": a.asks}))).collect();
        Answer::Confirmed { grant: Value::Object(grant), accept: self.apps.iter().any(|a| !a.trusted()) }
    }
}

/// The person's yes added to what an earlier page of the same install confirmed: a package whose dependency carries an app
/// is asked about one package at a time, and each try must carry every yes given so far.
pub fn merged(earlier: &Value, grant: Value) -> Value {
    let mut all = earlier.as_object().cloned().unwrap_or_default();
    if let Value::Object(more) = grant {
        all.extend(more);
    }
    Value::Object(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn app(status: &str, asks: &[&str], granted: Option<&[&str]>) -> Value {
        json!({"kind": "app", "id": "com.example.gig", "name": "Gig", "version": "2.0.0", "status": status, "key": "0123456789abcdef", "keyName": "Example", "publicKey": "pk", "permissions": asks, "granted": granted})
    }

    /// The yes the prompt sends for `app`'s fixture: bound to its version and key.
    fn yes(permissions: &[&str]) -> Value {
        json!({"com.example.gig": {"version": "2.0.0", "key": "pk", "permissions": permissions}})
    }

    #[test]
    fn a_first_install_lists_every_permission_in_plain_words_then_asks_system_alone() {
        let mut p = Prompt::from_code(&json!([{"kind": "plugin", "name": "Fuzz", "status": "trusted"}, app("trusted", &["play", "library", "system"], None)])).unwrap();
        let page = p.page();
        assert_eq!(page.title, "Install Gig?");
        assert_eq!(page.warning, "", "a trusted publisher is calm");
        assert!(page.message.starts_with("Gig 2.0.0 (com.example.gig). Signed by Example (0123 4567 89ab cdef), a key you trust."), "{}", page.message);
        for (name, heading, words) in PERMISSIONS.iter().filter(|p| ["play", "library", "system"].contains(&p.0)) {
            assert!(page.message.contains(&format!("• {heading}: {words}")), "{name}: {}", page.message);
        }
        assert!(!page.message.contains("• Edit"), "only what it asks for");
        assert_eq!(page.choices, ["Install", "Cancel"]);
        let Answer::Next(alone) = p.answer(Some(0)) else { panic!("system is asked alone") };
        assert_eq!(alone.title, "Allow System for Gig?");
        assert_eq!(alone.choices, ["Allow", "Don't allow"]);
        assert_eq!(p.answer(Some(0)), Answer::Confirmed { grant: yes(&["play", "library", "system"]), accept: false });
    }

    #[test]
    fn declining_any_page_or_closing_installs_nothing() {
        let code = json!([app("trusted", &["system", "network", "background"], None)]);
        for (yes, then) in [(0, Some(1)), (1, Some(1)), (3, Some(1)), (0, None), (2, None)] {
            let mut p = Prompt::from_code(&code).unwrap();
            for _ in 0..yes {
                assert!(matches!(p.answer(Some(0)), Answer::Next(_)));
            }
            assert_eq!(p.answer(then), Answer::Declined, "after {yes} yes");
        }
        // Four pages: the list, then system, network and background one by one.
        let mut p = Prompt::from_code(&code).unwrap();
        let titles: Vec<String> = (0..3).map(|_| match p.answer(Some(0)) { Answer::Next(page) => page.title, other => panic!("{other:?}") }).collect();
        assert_eq!(titles, ["Allow System for Gig?", "Allow Network for Gig?", "Allow Background for Gig?"]);
        assert!(matches!(p.answer(Some(0)), Answer::Confirmed { .. }));
    }

    #[test]
    fn an_update_asking_for_more_shows_what_it_adds_and_what_it_keeps() {
        let mut p = Prompt::from_code(&json!([app("trusted", &["library", "network"], Some(&["library"]))])).unwrap();
        let page = p.page();
        assert_eq!(page.title, "Update Gig to 2.0.0?");
        assert_eq!(page.choices[0], "Update");
        let (added, kept) = page.message.split_once("It can already:").unwrap();
        assert!(added.contains("This version also asks to:\n• Network: connect to your network and the internet") && !added.contains("• Library"), "{}", page.message);
        assert!(kept.contains("• Library"), "{}", page.message);
        assert!(matches!(p.answer(Some(0)), Answer::Next(n) if n.title == "Allow Network for Gig?"));
        assert_eq!(p.answer(Some(0)), Answer::Confirmed { grant: yes(&["library", "network"]), accept: false });
    }

    #[test]
    fn only_apps_that_wait_are_asked_about() {
        // An update asking for nothing new, and a plugin build, wait for no yes.
        assert_eq!(Prompt::from_code(&json!([app("trusted", &["library"], Some(&["library", "play"])), {"kind": "plugin", "status": "unknown"}])), None);
        assert_eq!(Prompt::from_code(&json!({"not": "a list"})), None);
        // A first install asking for nothing still asks: the person sees what it is and who made it.
        let p = Prompt::from_code(&json!([app("trusted", &[], None)])).unwrap();
        assert!(p.page().message.contains("asks for nothing more than every app has"), "{}", p.page().message);
    }

    #[test]
    fn an_unknown_publisher_is_marked_on_every_page_and_its_yes_accepts_its_code() {
        for (status, said) in [("unknown", "a key you do not trust"), ("unsigned", "not signed")] {
            let mut p = Prompt::from_code(&json!([app(status, &["system"], None)])).unwrap();
            assert!(p.page().warning.starts_with("Unknown publisher") && p.page().warning.contains(said), "{status}: {}", p.page().warning);
            let Answer::Next(alone) = p.answer(Some(0)) else { panic!() };
            assert_eq!(alone.warning, p.page().warning, "marked on the page asked alone too");
            assert_eq!(p.answer(Some(0)), Answer::Confirmed { grant: yes(&["system"]), accept: true });
        }
    }

    #[test]
    fn names_are_flattened_stripped_of_hidden_characters_and_cut() {
        assert_eq!(shown("Gig\n\n\nFree\tSynth\r\u{7}", 40), "Gig Free Synth", "control characters are spaces, runs one");
        assert_eq!(shown("\u{202E}gnp.exe\u{202C} Gig\u{200B}\u{2066}x\u{2069}\u{FEFF}", 40), "gnp.exe Gigx", "bidi overrides, isolates and zero-width marks go");
        assert_eq!(
            shown("Gig\u{E0041}\u{FE0F}\u{E0100}\u{034F}\u{3164}\u{115F}\u{FFA0}\u{17B4}\u{180B}\u{0600}\u{13430}\u{1D173}x", 40),
            "Gigx",
            "tag characters, variation selectors, Hangul fillers, CGJ and other Cf/invisible characters go"
        );
        assert_eq!(shown(&"long ".repeat(40), 12), "long long l…", "cut at the limit, with an ellipsis");
        assert_eq!(shown("é章🎹", 3), "é章🎹", "characters, not bytes");
        // On the page: the name flattened in the title and message, the key's name too, the ID shown beside the name.
        let mut code = json!([app("unknown", &["play"], None)]);
        code[0]["name"] = json!(format!("Gig{}\u{202E}Trusted{}", "\n".repeat(60), "!".repeat(200)));
        code[0]["keyName"] = json!("Example\nAudio\u{202D}");
        let page = Prompt::from_code(&code).unwrap().page();
        for text in [&page.title, &page.message] {
            assert!(!text.chars().any(|c| matches!(c, '\u{202A}'..='\u{202E}')), "{text:?}");
        }
        assert!(!page.title.contains('\n') && page.title.chars().count() <= 50, "{:?}", page.title);
        assert!(page.message.starts_with("Gig Trusted!!!") && page.message.contains("… 2.0.0 (com.example.gig). Signed by Example Audio (0123"), "{:?}", page.message);
        assert!(page.warning.starts_with("Unknown publisher"), "the mark stays");
    }

    #[test]
    fn a_yes_is_bound_to_the_version_and_key_shown_and_adds_to_the_earlier_ones() {
        let mut p = Prompt::from_code(&json!([app("trusted", &["play"], None)])).unwrap();
        let Answer::Confirmed { grant, .. } = p.answer(Some(0)) else { panic!() };
        assert_eq!(grant["com.example.gig"], json!({"version": "2.0.0", "key": "pk", "permissions": ["play"]}));
        let earlier = json!({"com.example.dep": {"version": "1.0", "key": "", "permissions": []}});
        let all = merged(&earlier, grant);
        assert_eq!(all.as_object().unwrap().keys().collect::<Vec<_>>(), ["com.example.dep", "com.example.gig"], "a dependency's yes is kept");
        assert_eq!(merged(&Value::Null, json!({"a": 1})), json!({"a": 1}));
    }

    /// The docs list the words as the table has them, and the table names every permission the engine's grant tables know
    /// (json_rpc.cpp `permissionNames`, performance.cpp `appPermissions`, rpc.rs `PERMISSION_NAMES`) and no other.
    #[test]
    fn the_words_match_the_docs_and_the_engines_permission_lists() {
        let read = |path: &str| std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(path)).unwrap();
        let docs = read("docs/control-protocol.md");
        let (_, section) = docs.split_once("| Permission | Heading | In the install prompt, it may |").expect("the docs list the prompt's words");
        let rows: Vec<&str> = section.lines().skip(2).map(str::trim).take_while(|l| l.starts_with('|')).collect();
        let ours: Vec<String> = PERMISSIONS.iter().map(|(n, h, w)| format!("| `{n}` | {h} | {w} |")).collect();
        assert_eq!(rows, ours, "docs/control-protocol.md's install prompt table");
        let mut names: Vec<&str> = PERMISSIONS.iter().map(|p| p.0).collect();
        names.sort_unstable();
        for (path, marker) in [("core/control/src/json_rpc.cpp", "permissionNames{"), ("core/control/src/performance.cpp", "appPermissions{"), ("core/control/rust/src/rpc.rs", "PERMISSION_NAMES: [&str; 10] = [")] {
            let text = read(path);
            let line = text.lines().find(|l| l.contains(marker)).unwrap_or_else(|| panic!("{path} has its list"));
            let list = &line[line.find(marker).unwrap() + marker.len()..];
            let list = &list[..list.find(['}', ']']).unwrap()];
            let mut theirs: Vec<&str> = list.split(',').map(|x| x.trim().trim_matches('"')).collect();
            theirs.sort_unstable();
            assert_eq!(theirs, names, "{path}");
        }
    }

    #[test]
    fn every_permission_has_words_and_the_alone_ones_are_permissions() {
        for (name, heading, words) in PERMISSIONS {
            assert!(!heading.is_empty() && !words.is_empty() && words.chars().next().unwrap().is_lowercase(), "{name}");
        }
        assert!(ALONE.iter().all(|a| PERMISSIONS.iter().any(|p| p.0 == *a)));
    }

    /// Each permission's plain words beside the exact methods (and subscription topics) it opens, recorded from
    /// `appGrants()` in core/control/src/json_rpc.cpp and `GRANTS` in core/control/rust/src/rpc.rs (#720). Moving or
    /// adding a method under a permission fails the test below until these words are reviewed with it.
    const OPENED: [(&str, &str, &[&str]); 4] = [
        ("play", "play notes, start and stop the transport, change scenes and move the Performance's controls", &[
            "assignments.controls", "assignments.get", "controllers", "controllers.get",
            "controls.changed", "controls.set", "effects.resources", "graph.changed",
            "graph.get", "harmony.get", "input.get", "notes.controller",
            "notes.panic", "notes.send", "pads.get", "pads.play",
            "pads.pressure", "params.changed", "params.get", "params.list",
            "params.text", "parts.meters", "presets.list", "properties.get",
            "properties.list", "scenes.select", "sounds.get", "state.info",
            "transport", "transport.get", "transport.set", "widgets.data", "window.info",
            "wires.meters",
        ]),
        ("edit", "change the open Performance: its parts, sounds, routing and parameters", &[
            "assets.choose", "assignments.controls", "assignments.get", "assignments.latch", "assignments.link",
            "assignments.reset", "assignments.set", "assignments.takeUp", "controllers",
            "controllers.get", "controls.add", "controls.changed", "controls.name",
            "controls.remove", "controls.source", "controls.targets", "edit.history",
            "edit.redo", "edit.undo", "effects.create", "effects.resources",
            "graph.add", "graph.changed", "graph.commit", "graph.connect",
            "graph.disconnect", "graph.enable", "graph.get", "graph.map",
            "graph.offMode", "graph.remove", "graph.replace", "graph.role",
            "graph.unmap", "harmony.get", "harmony.set", "input.get",
            "input.set", "instruments.share", "master.set", "pads.get",
            "pads.set", "params.changed", "params.gesture", "params.get",
            "params.list", "params.set", "params.text", "parts.add",
            "parts.addLane", "parts.addSplit", "parts.fromSound", "parts.input",
            "parts.insert", "parts.lane", "parts.level", "parts.loadSound",
            "parts.meters", "parts.midiOut", "parts.move", "parts.name",
            "parts.output", "parts.pan", "parts.remove", "parts.removeLane",
            "parts.removeNode", "parts.removeSplit", "parts.saveSound", "parts.send",
            "parts.solo", "parts.useVersion", "presets.list", "properties.get",
            "properties.list", "properties.request", "properties.set", "scenes.add",
            "scenes.name", "scenes.remove", "scenes.scope", "scenes.store",
            "scenes.tempo", "scenes.transition", "scenes.untouched", "settings.keepTempo",
            "sounds.discard", "sounds.get", "sounds.prepare", "sounds.select",
            "state.info", "state.save", "transport", "transport.get", "widgets.data",
            "window.info", "window.show", "wires.connect", "wires.disconnect",
            "wires.enable", "wires.meters", "wires.mix", "wires.zones",
        ]),
        ("library", "read and change your library: Sounds, Performances, setlists and samples", &[
            "assets.chosen", "assets.collect", "assets.import", "assets.items", "assets.libraries", "assets.register",
            "assets.uninstall", "audition.get", "audition.start", "audition.stop",
            "audition.switch", "budget.estimate", "library.addFolder", "library.contents",
            "library.copy", "library.delete", "library.edit", "library.export",
            "library.exportLibrary", "library.favorite", "library.folders", "library.install",
            "library.libraries", "library.load", "library.query", "library.removeFolder",
            "library.rescan", "library.save", "library.tag", "library.types",
            "library.uninstall", "performance.contents", "performance.export", "performance.import",
            "performance.info", "performance.load", "performance.prepare", "performance.reload",
            "performance.save", "performance.setInfo", "performance.warmth", "record",
            "record.delete", "record.export", "record.exportCancel", "record.exportJob",
            "record.get", "record.play", "record.rename", "record.retro",
            "record.start", "record.stop", "record.storage", "record.takes",
            "setlists.get", "setlists.save", "versions.forget", "versions.job",
            "versions.move", "versions.moves", "versions.plan", "versions.undo",
        ]),
        ("system", "change the device itself: install and remove software, trust keys, and set up audio and controllers", &[
            "apps.failed", "apps.front", "apps.removeData", "apps.started",
            "audio.set", "budget.forget", "budget.set", "controllers",
            "controllers.choose", "controllers.get", "controllers.ignore", "controllers.inputs",
            "controllers.sceneSelect", "controllers.set", "controllers.view", "engine.attach", "engine.release",
            "engine.timing", "keys.list", "keys.make", "memory.alwaysAvailable",
            "memory.closed", "memory.launch", "memory.letGo", "memory.lock",
            "memory.release", "memory.shell", "memory.state", "memory.unlock",
            "midi.ignore", "packages.addPart", "packages.addRepository", "packages.cancel", "packages.enableRepository",
            "packages.findItem", "packages.install", "packages.installed", "packages.job", "packages.list",
            "packages.preinstalled", "packages.removal", "packages.removePart", "packages.removeRepository",
            "packages.repositories", "packages.setDeviceRepositories", "packages.uninstall", "panel.lamps",
            "performance.reopen", "plugins.addBuild", "plugins.keep", "plugins.list",
            "plugins.remove", "plugins.removeUnused", "system.rolandNextBoot", "trust.list",
            "trust.remove", "trust.set",
        ]),
    ];

    fn grant_mask(expr: &str, rust: bool) -> u32 {
        expr.split('|').map(str::trim).filter(|t| !t.is_empty()).fold(0, |mask, token| {
            mask | match (rust, token) {
                (false, "Any") | (true, "0") => 0,
                (_, "Play") | (_, "PLAY") => 1,
                (_, "Edit") | (_, "EDIT") => 2,
                (_, "Library") | (_, "LIBRARY") => 4,
                (_, "System") | (_, "SYSTEM") => 8,
                _ => panic!("unknown grant token {token:?} in {expr:?}"),
            }
        })
    }

    fn cpp_grants() -> BTreeMap<String, u32> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/control/src/json_rpc.cpp");
        let text = std::fs::read_to_string(path).unwrap();
        let marker = "const std::map<std::string_view,uint32_t>& appGrants()";
        let start = text.find(marker).expect("json_rpc.cpp has appGrants");
        let open = start + text[start..].find("table{").expect("appGrants has a table") + "table{".len();
        let end = open + text[open..].find("};").expect("appGrants table ends");
        let mut rest = &text[open..end];
        let mut grants = BTreeMap::new();
        while let Some(at) = rest.find("{\"") {
            let after = &rest[at + 2..];
            let name_end = after.find('"').expect("a method name closes");
            let name = &after[..name_end];
            let after = &after[name_end + 1..];
            let comma = after.find(',').expect("a method has a mask");
            let after = &after[comma + 1..];
            let close = after.find('}').expect("a grant entry closes");
            let mask = grant_mask(after[..close].trim(), false);
            assert!(grants.insert(name.to_string(), mask).is_none(), "duplicate method {name} in json_rpc.cpp appGrants");
            rest = &after[close + 1..];
        }
        assert!(!grants.is_empty(), "json_rpc.cpp appGrants has entries");
        grants
    }

    fn rust_grants() -> BTreeMap<String, u32> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/control/rust/src/rpc.rs");
        let text = std::fs::read_to_string(path).unwrap();
        let marker = "const GRANTS: &[(&str, u32)] = &[";
        let open = text.find(marker).expect("rpc.rs has GRANTS") + marker.len();
        let end = open + text[open..].find("];").expect("GRANTS ends");
        let mut rest = &text[open..end];
        let mut grants = BTreeMap::new();
        while let Some(at) = rest.find("(\"") {
            let after = &rest[at + 2..];
            let name_end = after.find('"').expect("a method name closes");
            let name = &after[..name_end];
            let after = &after[name_end + 1..];
            let comma = after.find(',').expect("a method has a mask");
            let after = &after[comma + 1..];
            let close = after.find(')').expect("a grant entry closes");
            let mask = grant_mask(after[..close].trim(), true);
            assert!(grants.insert(name.to_string(), mask).is_none(), "duplicate method {name} in rpc.rs GRANTS");
            rest = &after[close + 1..];
        }
        assert!(!grants.is_empty(), "rpc.rs GRANTS has entries");
        grants
    }

    #[test]
    fn each_permissions_words_cover_exactly_the_methods_it_opens() {
        let cpp = cpp_grants();
        let rust = rust_grants();
        assert_eq!(rust, cpp, "core/control/rust/src/rpc.rs GRANTS matches core/control/src/json_rpc.cpp appGrants() entry for entry");
        let mut covered = BTreeSet::new();
        for (name, words, recorded) in OPENED {
            let plain = PERMISSIONS.iter().find(|p| p.0 == name).map(|p| p.2).unwrap_or_else(|| panic!("PERMISSIONS names {name}"));
            assert_eq!(plain, words, "the plain words for {name} match the reviewed description; review this list and the docs when they change");
            let bit = match name { "play" => 1, "edit" => 2, "library" => 4, "system" => 8, _ => panic!("unknown permission {name}") };
            let mut opened: Vec<&str> = cpp.iter().filter(|(_, mask)| **mask & bit != 0).map(|(method, _)| method.as_str()).collect();
            opened.sort_unstable();
            let mut listed: Vec<&str> = recorded.to_vec();
            listed.sort_unstable();
            assert_eq!(listed, opened, "the methods {name} opens in json_rpc.cpp appGrants() and rpc.rs GRANTS; review the plain words and docs when this set changes");
            covered.extend(listed);
        }
        let all: BTreeSet<&str> = cpp.iter().filter(|(_, mask)| **mask != 0).map(|(method, _)| method.as_str()).collect();
        assert_eq!(covered, all, "the recorded lists cover every method a permission opens");
    }
}
