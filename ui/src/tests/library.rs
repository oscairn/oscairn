// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Library app's first cut (library/, ui/LIBRARY-APP.md rows A, B and C) against a fake engine that answers
//! as the real handlers do (library_fake.rs): the list, the kinds, the filters, opening a Performance and trying
//! one, the item menu and what it does, each by the cursor and by touch.

use super::library_fake::{stored, Library as Fake, Stored};
use super::*;
use crate::library::{Outcome, Screen as Library};
use crate::{LibraryState, PartState, SettingData};
use std::time::Duration;

pub fn rows(ui: &Shell) -> Vec<SettingData> {
    ui.global::<PartState>().get_rows().iter().collect()
}

pub fn labels(ui: &Shell) -> Vec<String> {
    rows(ui).into_iter().map(|r| r.label.to_string()).collect()
}

pub fn value_of(ui: &Shell, label: &str) -> String {
    rows(ui).into_iter().find(|r| r.label == label).unwrap_or_else(|| panic!("{label} in {:?}", labels(ui))).value.to_string()
}

/// The choices before an archive installs (#990) as the modal shows them: its stops' words in the dial's order (the
/// destination toggle, the rows, Cancel and Install).
pub fn stops(ui: &Shell) -> Vec<String> {
    let s = ui.global::<crate::PreinstallState>();
    assert!(s.get_open(), "the choices are open");
    let mut out: Vec<String> = if s.get_destination() { vec!["Import to My Library (editable)".into(), "Install as Locked Pack".into()] } else { vec![] };
    out.extend(s.get_rows().iter().map(|r| r.label.to_string()));
    out.extend(["Cancel".to_string(), s.get_install_label().to_string()]);
    out
}

/// The stop under the modal's cursor, by its place in `stops`.
pub fn stop_at(ui: &Shell) -> usize {
    let s = ui.global::<crate::PreinstallState>();
    let lead = if s.get_destination() { 2 } else { 0 };
    let rows = s.get_rows().iter().count();
    match s.get_cursor() {
        0 => 0,
        1 => 1,
        3 => lead + rows,
        4 => lead + rows + 1,
        _ => lead + s.get_rows().iter().position(|r| r.cursor).expect("a row has the cursor"),
    }
}

/// All the modal says, as one text: title, signer, warnings, the packages it needs with their pills, details, its note.
pub fn preinstall_text(ui: &Shell) -> String {
    let s = ui.global::<crate::PreinstallState>();
    let mut out = vec![s.get_title().to_string(), s.get_subtitle().to_string()];
    out.extend(s.get_warnings().iter().map(|l| l.text.to_string()));
    out.extend(s.get_needs().iter().map(|n| format!("{} {} {}", n.name, n.detail, n.badge)));
    out.extend(s.get_details().iter().map(|l| l.text.to_string()));
    out.push(s.get_note().to_string());
    out.join(" ")
}

pub fn info(ui: &Shell) -> Vec<String> {
    ui.global::<PartState>().get_info().iter().map(|l| l.text.to_string()).collect()
}

pub fn footer(ui: &Shell) -> (String, String) {
    let state = ui.global::<PartState>();
    (state.get_message().to_string(), state.get_view().to_string())
}

pub fn tabs(ui: &Shell) -> Vec<String> {
    ui.global::<LibraryState>().get_pages().iter().map(|p| p.to_string()).collect()
}

/// The fixture: a few Performances, Sounds and a setlist, under invented names.
pub fn library() -> Vec<Stored> {
    vec![
        stored("performance", "p1", "Evening Strings").tags(&["strings", "warm"]).described("Slow and wide").starred(),
        stored("performance", "p2", "").tags(&[]).locked("friend"),
        stored("performance", "p3", "Glass Choir").tags(&["choir", "pad"]).unfit("needs 3 GB of memory").colored("#3e63dd"),
        stored("performance", "p4", "Brass Corner").tags(&["brass", "warm"]),
        stored("sound", "s1", "Soft Felt").tags(&["keys", "warm"]).described("Muted piano"),
        stored("sound", "s2", "Hollow Reed").tags(&["woodwind"]).locked("friend"),
        stored("setlist", "l1", "Friday Set"),
    ]
}

pub struct Rig {
    pub s: super::Screen,
    pub c: Library,
    pub e: Fake,
    /// What was asked later than at once, with the delay.
    pub delayed: Vec<(String, Duration)>,
    pub waiting: Vec<crate::library::Send>,
    /// Whether any answer said the Performance changed under the screen.
    pub again: bool,
}

impl Rig {
    pub fn new(items: Vec<Stored>) -> Rig {
        let mut r = Rig::asked(items);
        r.settle();
        r
    }

    /// The screen opened, with nothing it asked answered yet.
    pub fn asked(items: Vec<Stored>) -> Rig {
        let s = super::Screen::new();
        tall(&s.ui);
        let mut c = Library::new(&s.ui);
        c.part = 10;
        c.open();
        c.shown();
        let mut e = Fake::new(items);
        e.libraries = vec![("friend".into(), "A Friend's".into())];
        Rig { s, c, e, delayed: vec![], waiting: vec![], again: false }
    }

    /// Answers what the screen asked, and what that made it ask, until it asks no more (a request to be asked later
    /// is noted, not asked).
    pub fn settle(&mut self) {
        for _ in 0..50 {
            let outs = std::mem::take(&mut self.c.out);
            if outs.is_empty() {
                return;
            }
            for send in outs {
                if let Some(after) = send.after {
                    self.delayed.push((send.method.to_string(), after));
                    self.waiting.push(send);
                    continue;
                }
                let result = self.e.handle(send.method, &send.params);
                self.again |= self.c.reply(send.request, result);
            }
        }
        panic!("the screen never stopped asking");
    }

    /// Answers one request that was asked later.
    pub fn later(&mut self) {
        let outs = std::mem::take(&mut self.waiting);
        for send in outs {
            let result = self.e.handle(send.method, &send.params);
            self.again |= self.c.reply(send.request, result);
        }
    }

    /// Answers what was asked later, and what that makes it ask, until nothing is waiting.
    pub fn later_all(&mut self) {
        for _ in 0..50 {
            if self.waiting.is_empty() {
                return;
            }
            self.later();
            self.settle();
        }
        panic!("the screen kept asking later");
    }

    pub fn ui(&self) -> &Shell {
        &self.s.ui
    }

    pub fn act(&mut self, action: Action) -> Outcome {
        let o = self.c.act(action);
        self.settle();
        o
    }

    /// The cursor onto row `label` (the first move shows it on the first row), and a press.
    pub fn press_row(&mut self, label: &str) -> Outcome {
        let target = labels(self.ui()).iter().position(|l| l == label).unwrap_or_else(|| panic!("{label} in {:?}", labels(self.ui())));
        let now = match rows(self.ui()).iter().position(|x| x.cursor) {
            Some(at) => at as i32,
            None => {
                self.act(Action::Move { pane: None, by: 1 });
                0
            }
        };
        if target as i32 != now {
            self.act(Action::Move { pane: None, by: target as i32 - now });
        }
        self.act(Action::Confirm(None))
    }

    /// The modal's cursor onto stop `label` by the dial, and a press (#990).
    pub fn press_choice(&mut self, label: &str) -> Outcome {
        let target = stops(self.ui()).iter().position(|l| l == label).unwrap_or_else(|| panic!("{label} in {:?}", stops(self.ui())));
        let by = target as i32 - stop_at(self.ui()) as i32;
        if by != 0 {
            self.act(Action::Move { pane: None, by });
        }
        assert_eq!(stops(self.ui())[stop_at(self.ui())], label, "the cursor is on it");
        self.act(Action::Confirm(None))
    }

    /// The sidebar's lines as the window has them.
    pub fn side(&self) -> Vec<SettingData> {
        self.ui().global::<LibraryState>().get_side_rows().iter().collect()
    }

    pub fn side_labels(&self) -> Vec<String> {
        self.side().into_iter().map(|r| r.label.to_string()).collect()
    }

    /// A touch on the sidebar's line `label`.
    pub fn pick(&mut self, label: &str) {
        self.s.frame(); // the sidebar's width is known once it is drawn
        self.c.show();
        let (x, y) = super::scroll::side_place(self.ui(), label).unwrap_or_else(|| panic!("{label} in {:?}", self.side_labels()));
        self.c.side_tap(x, y);
        self.settle();
    }

    /// The search box asked and answered: the keyboard's title and what it started with.
    pub fn search(&mut self, text: &str) -> Outcome {
        let o = self.c.ask_search();
        self.c.entered(text);
        self.settle();
        o
    }

    pub fn tool(&mut self, label: &str) -> Outcome {
        let at = self.c.bar_tools().iter().position(|t| t.label.starts_with(label)).unwrap_or_else(|| panic!("{label} in {:?}", self.c.bar_tools()));
        let o = self.c.tool(at);
        self.settle();
        o
    }
}

// Opening the screen asks for the Performances (the most the engine gives a time), the libraries installed, the
// plugin packages installed, the packages that come with the release, the compatibility report and whether any item
// is inactive; nothing else, and nothing again at rest.
#[test]
fn opening_asks_for_what_it_shows() {
    let r = Rig::new(library());
    assert_eq!(r.e.methods(), ["library.query", "library.libraries", "packages.installed", "packages.preinstalled", "plugins.compatibilityReport", "library.query"]);
    assert_eq!(r.e.calls[5].1, json!({"limit": 1000}));
    assert_eq!(r.e.calls[0].1, json!({"kind": "performance", "limit": 1000}));
    assert_eq!(r.e.calls[1].1, json!({}));
    assert!(r.delayed.is_empty(), "nothing is asked again at rest: {:?}", r.delayed);
    assert_eq!(tabs(r.ui()), ["Performances", "Sounds"], "setlists are the Setlist app's");
}

// A row says the item's name ("Untitled" when it has none), its tags and description, "Locked" for an installed
// library's, "Does not fit this device", a star for a favorite, and its color goes where the theme puts it; the
// line under the list counts the items (not the Filters row).
#[test]
fn a_row_is_the_library_panes() {
    let r = Rig::new(library());
    let ui = r.ui();
    assert_eq!(labels(ui), ["Untitled", "Brass Corner", "Evening Strings", "Glass Choir"]);
    assert_eq!(value_of(ui, "Evening Strings"), "strings  ·  warm");
    assert!(rows(ui).iter().find(|r| r.label == "Evening Strings").is_some_and(|r| r.star && !r.warn), "a favorite has the star");
    assert_eq!(rows(ui).iter().find(|r| r.label == "Evening Strings").map(|r| (r.detail.to_string(), r.fluid)), Some(("Slow and wide".to_string(), true)), "the description is the row's detail, apart from its tags");
    assert_eq!(value_of(ui, "Untitled"), "Locked");
    assert_eq!(value_of(ui, "Glass Choir"), "choir  ·  pad");
    assert!(rows(ui).iter().find(|r| r.label == "Glass Choir").is_some_and(|r| r.warn && !r.star && r.reason == "needs 3 GB of memory"), "the warning icon, the reason with it");
    assert_eq!(value_of(ui, "Brass Corner"), "brass  ·  warm");
    assert_eq!(rows(ui).iter().map(|r| r.tinted).collect::<Vec<_>>(), [false, false, false, true], "only the one with a color is tinted");
    assert_eq!(footer(ui).1, "Performances 1–4 of 4");
}

// The kinds are the tabs: choosing Sounds asks for Sounds, with the tags chosen for the others cleared; the search
// stays.
#[test]
fn the_kinds_are_tabs_and_clear_the_tags() {
    let mut r = Rig::new(library());
    r.e.calls.clear();
    r.pick("warm");
    assert_eq!(r.e.called("library.query").last().unwrap(), &json!({"kind": "performance", "limit": 1000, "tags": ["warm"]}));
    r.e.calls.clear();
    r.c.show_page(1);
    r.settle();
    assert_eq!(r.e.called("library.query"), [json!({"kind": "sound", "limit": 1000})], "the tags went with the kind");
    assert_eq!(labels(r.ui()), ["Hollow Reed", "Soft Felt"]);
    assert_eq!(r.ui().global::<LibraryState>().get_page(), 1);
    assert_eq!(footer(r.ui()).1, "Sounds 1–2 of 2");
    r.c.show_page(2);
    r.settle();
    assert_eq!(labels(r.ui()), ["Hollow Reed", "Soft Felt"], "there is no third tab: the Sounds stay");
}

// A tag belongs to the tab it was counted on: from the moment another tab is chosen until the engine has answered for it,
// none of the old tab's tags is offered (a tap on one asked for a tag no item of the new tab has, and showed an empty
// list, #896), and the section does not say "No tags" before that is known.
#[test]
fn a_tab_never_offers_another_tabs_tags() {
    let mut r = Rig::new(library());
    assert!(r.side_labels().iter().any(|l| l == "brass"), "the Performances' own: {:?}", r.side_labels());
    r.c.show_page(1); // not answered yet
    for tag in ["brass", "choir", "pad", "strings", "warm", "No tags"] {
        assert!(!r.side_labels().iter().any(|l| l == tag), "{tag} before the Sounds are listed: {:?}", r.side_labels());
    }
    r.settle();
    let tags = ["keys", "warm", "woodwind"];
    let shown = r.side_labels();
    let at = shown.iter().position(|l| l == "Tags").unwrap();
    let mut listed = shown[at + 1..].to_vec();
    listed.sort();
    assert_eq!(listed, tags, "the Sounds' own");
    for tag in tags {
        r.pick(tag);
        assert!(!labels(r.ui()).is_empty(), "{tag} lists the Sounds that have it");
        r.pick(tag);
    }
}

// A tab offers the libraries its own items come from (#925), and one chosen that has none of the new tab's is let go when the
// list comes; one that has some stays chosen.
#[test]
fn a_tab_offers_its_own_libraries_and_lets_go_of_anothers() {
    let mut r = Rig::new(library());
    r.e.items.push(stored("performance", "p5", "Verse").locked("stage"));
    r.e.libraries.push(("stage".into(), "Stage Pack".into()));
    r.c.open();
    r.settle();
    let libraries = |r: &Rig| r.side_labels().into_iter().skip_while(|l| l != "All").take_while(|l| l != "Tags").collect::<Vec<_>>();
    assert_eq!(libraries(&r), ["All", "My own", "A Friend's", "Stage Pack"]);
    r.pick("A Friend's");
    r.c.show_page(1);
    assert_eq!(libraries(&r), ["All"], "none of the old tab's before the Sounds are listed");
    r.settle();
    assert_eq!(libraries(&r), ["All", "My own", "A Friend's"], "the pack without a Sound is not offered");
    assert_eq!(labels(r.ui()), ["Hollow Reed"], "a library with Sounds stays chosen");
    r.c.show_page(0);
    r.settle();
    r.pick("Stage Pack");
    assert_eq!(labels(r.ui()), ["Verse"]);
    r.e.calls.clear();
    r.c.show_page(1);
    r.settle();
    assert_eq!(r.e.called("library.query"), [json!({"kind": "sound", "limit": 1000, "source": "stage"}), json!({"kind": "sound", "limit": 1000})]);
    assert_eq!(labels(r.ui()), ["Hollow Reed", "Soft Felt"], "let go: every Sound");
    assert_eq!(r.side().iter().filter(|x| x.on).map(|x| x.label.to_string()).collect::<Vec<_>>(), ["All"]);
    // The last item with a chosen tag loses it: the tag is let go too.
    r.pick("woodwind");
    r.e.items.iter_mut().for_each(|i| i.tags.retain(|t| t != "woodwind"));
    r.c.open();
    r.settle();
    assert_eq!(labels(r.ui()), ["Hollow Reed", "Soft Felt"]);
}

// What marks a starting point is not a musical tag (#896): "init", "template" and the package ID an engine's init Sound is
// tagged with are in a Templates section of their own under the tags, folded at first; there is none without such a tag.
// The dial reaches it, a press opens it, and a tag in it narrows as any other does.
#[test]
fn init_tags_are_folded_into_a_section_of_their_own() {
    let mut r = Rig::new(library());
    assert!(!r.side_labels().iter().any(|l| l == "Templates"), "no such tag, no section");
    r.e.items.push(stored("performance", "p5", "Verse").tags(&["Init", "org.example.organ", "warm"]));
    r.e.items.push(stored("performance", "p6", "Encore").tags(&["org.example.organ"]));
    r.c.open();
    r.settle();
    let shown = r.side_labels();
    assert!(!shown.iter().any(|l| l == "Init" || l == "org.example.organ"), "not among the musical tags: {shown:?}");
    assert_eq!(shown.last().map(String::as_str), Some("Templates"), "last, and folded: {shown:?}");
    // By the dial alone: into the sidebar, down to its last line, a press.
    r.act(Action::Move { pane: None, by: 1 });
    r.act(Action::Arrow { dx: -1, dy: 0 });
    r.act(Action::End(1));
    assert!(r.side().iter().any(|l| l.cursor && l.label == "Templates"), "the dial reaches the heading");
    r.act(Action::Confirm(None));
    r.act(Action::Move { pane: None, by: 1 });
    r.act(Action::Confirm(None));
    assert_eq!(r.e.called("library.query").last().unwrap()["tags"], json!(["org.example.organ"]), "the most used first");
    assert_eq!(labels(r.ui()), ["Encore", "Verse"]);
    assert!(r.side().iter().any(|l| l.on && l.label == "org.example.organ"), "ticked in its section");
}

/// Every name the Library's fixtures use for an item, a library, a package, a publisher or a signer: invented, none a person's
/// or a company's (the repository is public). A new fixture name is added here on purpose.
pub const INVENTED: &[&str] = &[
    "An invented package with a summary long enough that it has to be cut",
    "Baroque Pipe Organ",
    "Big and bright",
    "Brass Corner",
    "Gig",
    "Gig Setlist",
    "PipeOrgan DSP",
    "Brass Hall",
    "Bus A",
    "Chorus",
    "confirm what it may do",
    "Dawn Pad",
    "Dawn Pads",
    "Dusk Lead With A Name Long Enough To Be Cut",
    "Encore",
    "Evening Strings",
    "Fine",
    "Friday Set",
    "Friend Pack",
    "Fuzz",
    "Fuzz Box",
    "Glass Choir",
    "Hiss",
    "Hollow Reed",
    "Invented",
    "Key ffffeeeeddddcccc",
    "Lead",
    "Lv",
    "Old",
    "Old Organ",
    "One",
    "Pad Synth",
    "Page 1",
    "Pebble",
    "Quill",
    "Quill Audio Works",
    "Renamed",
    "S",
    "Set 1",
    "Setlist",
    "Sketch One",
    "Soft Felt",
    "Stage Pack",
    "synth",
    "unknown source",
    "Two",
    "Verse",
    "Warm Bass",
    "x",
    "",
    "Organ Examples",
    "Organ Init",
];

// The names the Library's fixtures put in an item, a publisher, a signer, a package or a summary come from the invented list:
// the sources of every Library test are read for them, so a real person's or company's name cannot come back without that
// list being edited on purpose.
#[test]
fn fixture_names_come_from_the_invented_list() {
    let sources = [
        include_str!("library.rs"),
        include_str!("library_catalog.rs"),
        include_str!("library_fake.rs"),
        include_str!("library_import.rs"),
        include_str!("library_install.rs"),
        include_str!("library_items.rs"),
        include_str!("library_list.rs"),
        include_str!("library_manage.rs"),
        include_str!("library_open.rs"),
        include_str!("library_setlist.rs"),
        include_str!("library_shell.rs"),
        include_str!("library_shots.rs"),
        include_str!("real_engine/library.rs"),
    ];
    let mut seen = 0;
    for source in sources {
        for key in ["\"name\": \"", "\"publisher\": \"", "\"keyName\": \"", "\"summary\": \"", "\"description\": \""] {
            for part in source.split(key).skip(1) {
                let value = part.split('"').next().unwrap_or("");
                seen += 1;
                assert!(INVENTED.contains(&value), "{key}{value}\" is not in the invented list (tests/library.rs INVENTED)");
            }
        }
        for part in source.split("stored(\"").skip(1) {
            // stored("performance", "p1", "Evening Strings"): the third string.
            let fields: Vec<&str> = part.splitn(7, '"').collect();
            if fields.len() >= 6 && fields[1] == ", " && fields[3] == ", " {
                seen += 1;
                assert!(INVENTED.contains(&fields[4]), "stored(.., \"{}\") is not in the invented list", fields[4]);
            }
        }
    }
    assert!(seen > 20, "the fixtures were read: {seen}");
}
