// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Library on the shell, through a socket to the fake engine of library_fake.rs: the tile, the bar, the
//! keyboard and the questions over the screen, a load that takes seconds while the screen stays alive, and that
//! nothing at rest costs a request or a frame.

use super::library::{footer, labels, library, rows, tabs, value_of};
use super::library_fake::Library as Fake;
use super::*;
use crate::{KeyboardState, NoticeState, PartState};
use std::time::Duration;

pub(super) struct Shelf {
    pub(super) f: Fixture,
    pub(super) e: Fake,
}

impl Shelf {
    pub(super) fn new(name: &str) -> Shelf {
        let mut f = Fixture::new(name);
        f.engine.answer(); // session.hello
        f.pump();
        let mut e = Fake::new(library());
        e.libraries = vec![("friend".into(), "A Friend's".into())];
        let mut s = Shelf { f, e };
        s.serve();
        s
    }

    /// Answers every request the shell makes until it is quiet for a moment, as a real engine would.
    pub(super) fn serve(&mut self) {
        self.serve_until(|_| false);
    }

    /// The same, or until `done`: a job that never ends is asked about for ever.
    fn serve_until(&mut self, done: impl Fn(&Shelf) -> bool) {
        let mut quiet = 0;
        while quiet < 5 && !done(self) {
            slint::platform::update_timers_and_animations(); // a step asked again later is a timer
            let Some(request) = self.f.engine.try_request(Duration::from_millis(120)) else {
                quiet += 1;
                continue;
            };
            let method = request["method"].as_str().unwrap_or_default().to_string();
            quiet = if method == "parts.meters" { quiet + 1 } else { 0 }; // the Parts list asks on and on
            let result = match method.as_str() {
                "graph.get" => json!({"scene": 0, "scenes": [], "parts": [], "nodes": []}),
                "edit.history" => json!({"undo": "", "redo": ""}),
                "subscribe" | "unsubscribe" | "controllers.view" | "memory.shell" => json!({"accepted": true}),
                "performance.reopen" => json!({"notice": ""}),
                _ => match self.e.handle(&method, &request["params"]) {
                    Ok(r) => r,
                    Err(e) => {
                        self.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": e.code, "message": e.message}})));
                        self.f.pump();
                        continue;
                    }
                },
            };
            self.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})));
            self.f.pump();
            for (method, params) in std::mem::take(&mut self.e.notifications) {
                self.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": method, "params": params})));
                self.f.pump();
            }
        }
    }

    pub(super) fn ui(&self) -> Shell {
        self.f.screen.ui.clone_strong()
    }
}

// Home's tile opens the Rust app, with the bar's title, Back and the actions of the screen.
#[test]
fn the_tile_opens_the_rust_app() {
    let mut s = Shelf::new("library-tile");
    let ui = s.ui();
    ui.global::<crate::HomeState>().invoke_tapped(1);
    s.serve();
    assert_eq!(ui.get_screen(), 13);
    assert_eq!(title(&ui), "Library › Performances");
    assert!(ui.global::<Bar>().get_back() && ui.global::<Bar>().get_home_button());
    let actions: Vec<String> = ui.global::<Bar>().get_actions().iter().map(|a| a.label.to_string()).collect();
    assert_eq!(actions, ["Audition", "Options", "Install...", "Libraries...", "Record", "Capture"], "Undo, Redo and Save are the Performance app's");
    assert_eq!(tabs(&ui), ["Performances", "Sounds"]);
    assert_eq!(labels(&ui)[0], "Untitled");
    assert_eq!(ui.global::<crate::LibraryState>().get_side_rows().row_data(0).unwrap().label.as_str(), "Favorites", "the sidebar is at the left");
    // Back goes Home; the screen's state is dropped with it.
    assert!(ui.invoke_key(slint::SharedString::from(slint::platform::Key::Escape)));
    assert_eq!(ui.get_screen(), 0);
}

// A press opens a Performance while the engine takes its time: every other request is refused as busy and asked
// again, the bar says the engine is busy and the line under the list what is opening, and the screen answers a
// cursor move meanwhile; when it is open the line says so.
#[test]
fn a_load_that_takes_seconds_leaves_the_screen_alive() {
    let mut s = Shelf::new("library-load");
    let ui = s.ui();
    shell::goto(shell::Screen::Library);
    s.serve();
    s.e.calls.clear();
    s.e.busy = 3;
    // The press by touch: row 1, Brass Corner.
    ui.global::<PartState>().invoke_tapped(1);
    // The shell sent the first step; the engine answered busy; the screen is not blocked.
    let step = s.f.engine.request();
    assert_eq!(step["method"], "performance.info");
    s.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": step["id"], "error": {"code": -32009, "message": "busy", "data": {"busy": "library.load", "ms": 800}}})));
    s.f.pump();
    s.f.pump(); // the busy answer is heard (Event::Busy), then its reply
    assert_eq!(footer(&ui).0, "Opening Brass Corner...");
    assert_eq!(value_of(&ui, "Brass Corner"), "brass  ·  warm", "the row's bar says it opens, not its text");
    assert_eq!(rows(&ui).iter().filter(|r| r.busy).map(|r| r.label.to_string()).collect::<Vec<_>>(), ["Brass Corner"]);
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(rows(&ui).iter().any(|r| r.cursor), "a cursor move is answered while it loads");
    // The engine is free again: the step is asked again by the shell's own timer, and the chain runs.
    s.e.calls.clear();
    std::thread::sleep(Duration::from_millis(150));
    slint::platform::update_timers_and_animations();
    s.serve();
    assert!(s.e.methods().contains(&"library.load".to_string()), "{:?}", s.e.methods());
    assert_eq!(footer(&ui).0, "Performance opened. Press Play or play a note.");
    assert_eq!(ui.global::<Bar>().get_performance().as_str(), "Brass Corner", "the bar follows: the Performance was read again after the load");
}

// The question about unsaved changes is over the screen: a press by the dial chooses, Cancel is no choice.
#[test]
fn the_question_over_the_screen_is_answered_by_the_dial() {
    let mut s = Shelf::new("library-question");
    let ui = s.ui();
    shell::goto(shell::Screen::Library);
    s.serve();
    s.e.open = ("p1".into(), "Evening Strings".into(), true);
    ui.global::<PartState>().invoke_tapped(1);
    s.serve();
    assert!(ui.global::<NoticeState>().get_open());
    assert_eq!(ui.global::<NoticeState>().get_title().as_str(), "Save changes to Evening Strings before opening Brass Corner?");
    assert_eq!(ui.global::<NoticeState>().get_choices().iter().map(|c| c.to_string()).collect::<Vec<_>>(), ["Save", "Don't Save", "Cancel"]);
    assert_eq!(ui.global::<NoticeState>().get_cursor(), -1, "no cursor until the first move");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Move { pane: None, by: 1 });
    assert_eq!(ui.global::<NoticeState>().get_cursor(), 1);
    s.e.calls.clear();
    shell::act(Action::Confirm(None));
    s.serve();
    assert!(!ui.global::<NoticeState>().get_open());
    assert!(!s.e.methods().contains(&"library.save".to_string()), "Don't Save");
    assert_eq!(s.e.called("library.load"), [json!({"id": "p4"})]);
    // Cancel closes it with nothing chosen: nothing opens.
    s.e.open = ("p1".into(), "Evening Strings".into(), true);
    s.e.calls.clear();
    ui.global::<PartState>().invoke_tapped(2);
    s.serve();
    assert!(ui.global::<NoticeState>().get_open());
    shell::act(Action::Cancel(None));
    s.serve();
    assert!(!ui.global::<NoticeState>().get_open());
    assert_eq!(ui.get_screen(), 13, "Cancel closed the question, not the screen");
    assert!(s.e.called("library.load").is_empty());
}

// Search is the box under the top bar: the keyboard opens for it and what is typed narrows the list.
#[test]
fn search_is_typed_on_the_keyboard() {
    let mut s = Shelf::new("library-search");
    let ui = s.ui();
    shell::set_text_on_screen(false);
    shell::goto(shell::Screen::Library);
    s.serve();
    ui.global::<crate::LibraryState>().invoke_search_tapped();
    assert!(ui.global::<KeyboardState>().get_open());
    assert_eq!(ui.global::<KeyboardState>().get_title().as_str(), "Search the Performances");
    for ch in "warm".chars() {
        assert!(shell::key(&ch.to_string()));
    }
    assert!(shell::key(&slint::SharedString::from(slint::platform::Key::Return)));
    s.serve();
    assert_eq!(s.e.called("library.query").last().unwrap()["text"], "warm");
    assert_eq!(labels(&ui), ["Brass Corner", "Evening Strings"]);
    assert_eq!(ui.global::<crate::LibraryState>().get_search().as_str(), "warm", "the box shows the text");
}

// A performance instrument: with the Library open and nothing happening, it asks nothing and draws nothing.
#[test]
fn at_rest_it_costs_no_request_and_no_frame() {
    let mut s = Shelf::new("library-idle");
    shell::goto(shell::Screen::Library);
    s.serve();
    s.f.screen.frame();
    s.f.screen.frame();
    assert_eq!(s.f.screen.frame(), None, "nothing is drawn at rest");
    std::thread::sleep(Duration::from_millis(1200));
    slint::platform::update_timers_and_animations();
    assert!(s.f.engine.try_request(Duration::from_millis(500)).is_none(), "nothing is asked at rest");
}

// The Package Manager on the shell: Install... then Package Manager, the repository read by a job the shell asks about on
// its own timer, the plugin scan answered at once where no scanner is beside the program, and the packages listed (#991).
#[test]
fn the_catalog_is_read_on_the_shell() {
    let mut s = Shelf::new("library-catalog");
    shell::goto(shell::Screen::Library);
    s.serve();
    s.e.repos = vec![("https://repo.example".into(), "Example".into(), true)];
    s.e.repo_packages = vec![(
        "https://repo.example".into(),
        Ok(vec![json!({"id": "org.example.pads", "name": "Dawn Pads", "summary": "Invented", "license": "CC0", "publisher": "Quill", "publisherKey": "0123456789abcdef", "tags": [],
            "versions": [{"version": "1.0.0", "channel": "stable", "yanked": "", "incompatible": "", "sha256": "aa", "size": 1000, "installed": 2000, "types": {"oscairn.performance": 2}, "dependencies": [], "withdrawn": null, "exports": []}]})]),
    )];
    let ui = s.ui();
    super::library_shots::bar_do(&mut s, "Install");
    ui.global::<crate::MenuState>().invoke_tapped(0); // Package Manager
    s.serve();
    assert_eq!(title(&ui), "Library › Packages");
    assert_eq!(super::library::labels(&ui), ["Dawn Pads"], "{:?} {:?}", s.e.methods(), super::library::info(&ui));
    assert_eq!(tabs(&ui), ["Available", "Installed", "Updates"]);
    assert!(ui.global::<crate::LibraryState>().get_side_on(), "the repositories and tags beside the list");
    assert!(s.e.methods().contains(&"packages.job".to_string()));
}

// Home's tile says what is installed as the JUCE launcher does: the plugin packages first, only when there are any, the
// Sounds last, only when there are some.
#[test]
fn home_says_what_is_installed() {
    let line = |s: &Shelf| s.f.screen.ui.global::<crate::HomeState>().get_tiles().iter().nth(1).unwrap().line.to_string();
    let mut f = Fixture::new("library-home");
    f.engine.answer(); // session.hello
    f.pump();
    let mut e = Fake::new(library());
    e.plugin_packages = 5;
    let mut s = Shelf { f, e };
    s.serve();
    assert_eq!(line(&s), "5 instruments and effects · 4 Performances · 2 Sounds");
    let mut f = Fixture::new("library-home2");
    f.engine.answer();
    f.pump();
    let mut s = Shelf { f, e: Fake::new(vec![]) };
    s.serve();
    assert_eq!(line(&s), "0 Performances");
}

// The install prompt on the shell (M1 of the #714 review): an app of an unknown publisher from the Package Manager opens the
// prompt over the screen with the unknown-publisher mark set on the notice itself, which is what the window draws.
#[test]
fn the_install_prompt_marks_an_unknown_publisher_on_the_shell() {
    let mut s = Shelf::new("library-app-prompt");
    shell::goto(shell::Screen::Library);
    s.serve();
    s.e.repos = vec![("https://repo.example".into(), "Example".into(), true)];
    let mut gig = json!({"id": "com.example.gig-package", "name": "Gig", "summary": "Invented", "license": "MIT", "publisher": "Quill", "publisherKey": "0123456789abcdef", "tags": [],
        "versions": [{"version": "1.0.0", "channel": "stable", "yanked": "", "incompatible": "", "sha256": "aa", "size": 1000, "installed": 2000, "types": {"oscairn.performance": 1}, "dependencies": [], "withdrawn": null, "exports": []}]});
    gig["_code"] = json!([{"kind": "app", "id": "com.example.gig", "name": "Gig", "version": "1.0.0", "platform": "macos-arm64", "status": "unsigned", "key": "", "keyName": "", "publicKey": "", "permissions": ["play"], "granted": null}]);
    s.e.repo_packages = vec![("https://repo.example".into(), Ok(vec![gig]))];
    let ui = s.ui();
    super::library_shots::bar_do(&mut s, "Install");
    ui.global::<crate::MenuState>().invoke_tapped(0); // Package Manager
    s.serve();
    let at = labels(&ui).iter().position(|l| l == "Gig").unwrap_or_else(|| panic!("Gig in {:?}", labels(&ui)));
    ui.global::<PartState>().invoke_tapped(at as i32); // shown in the panel
    s.serve();
    assert_eq!(ui.global::<PartState>().get_action().as_str(), "Install");
    ui.global::<PartState>().invoke_action_pressed(); // the panel's pinned button: asked first
    s.serve();
    let ns = ui.global::<NoticeState>();
    assert_eq!(ns.get_title().as_str(), "Install Gig 1.0.0?");
    ns.invoke_tapped(0); // Install
    s.serve();
    assert!(ns.get_open(), "the prompt is over the screen: {:?}", footer(&ui));
    assert_eq!(ns.get_title().as_str(), "Install Gig?");
    assert!(ns.get_warning().starts_with("Unknown publisher: this app is not signed"), "the mark is on the notice: {:?}", ns.get_warning());
    // Its answer by the dial and a press: nothing installed without the yes, and the mark cleared for the next notice.
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None)); // Cancel
    s.serve();
    assert!(!ns.get_open());
    assert_eq!(s.e.called("packages.install").len(), 1, "declined: not sent again");
}

// A package from the Package Manager to Cancel without touch: its optional parts' ticks are turned by the dial, the install
// says the bytes as they arrive, and Cancel is reached on the top bar and stops it (RFC 0050).
#[test]
fn a_package_is_chosen_installed_and_canceled_by_the_dial() {
    let mut s = Shelf::new("library-cancel");
    let ui = s.ui();
    s.e.repos = vec![("https://repo.example".into(), "Example".into(), true)];
    s.e.repo_packages = vec![("https://repo.example".into(), Ok(vec![super::library_catalog::organ()]))];
    shell::goto(shell::Screen::Library);
    s.serve();
    let step = |by: i32| shell::act(Action::Move { pane: None, by });
    let press = || shell::act(Action::Confirm(None));
    let bar = || ui.global::<Bar>().get_actions().iter().map(|a| (a.label.to_string(), a.cursor)).collect::<Vec<_>>();
    // Up from the list to the bar, then along it.
    let bar_press = |label: &str| {
        for by in [-1, 1] {
            for _ in 0..30 {
                if bar().iter().any(|a| a.0 == label && a.1) {
                    return press();
                }
                step(by);
            }
        }
        panic!("{label} not reached: {:?}", bar());
    };
    let row_press = |label: &str| {
        for by in [-1, 1] {
            for _ in 0..30 {
                if rows(&ui).iter().any(|r| r.label == label && r.cursor) {
                    return press();
                }
                step(by);
            }
        }
        panic!("{label} not reached: {:?}", labels(&ui));
    };
    let menu = ui.global::<crate::MenuState>();
    let menu_press = |label: &str| {
        for by in [1, -1] {
            for _ in 0..30 {
                if menu.get_rows().iter().any(|r| r.label == label && r.cursor) {
                    return press();
                }
                step(by);
            }
        }
        panic!("{label} not reached in the menu");
    };
    // The install question, answered Install: the dial's first step is its first choice.
    let install = || {
        assert!(ui.global::<NoticeState>().get_open(), "asked first");
        step(1);
        press();
    };
    bar_press("Install...");
    // The Package Manager is first, and opened by the dial the menu has its cursor there.
    press();
    s.serve();
    assert_eq!(title(&ui), "Library › Packages");
    // The cursor onto the row: its package in the panel.
    'found: for by in [1, -1] {
        for _ in 0..30 {
            if rows(&ui).iter().any(|r| r.label == "Pipe Organ" && r.cursor) {
                break 'found;
            }
            step(by);
        }
    }
    assert_eq!(ui.global::<PartState>().get_action().as_str(), "Install");
    bar_press("Parts...");
    assert!(menu.get_open());
    assert!(menu.get_rows().iter().any(|r| r.label == "examples" && r.tick == 1));
    menu_press("examples");
    s.serve();
    bar_press("Parts...");
    assert!(menu.get_rows().iter().any(|r| r.label == "examples" && r.tick == 0), "the checkbox is turned off");
    shell::act(Action::Cancel(None)); // Exit closes the menu
    assert!(!menu.get_open());
    (s.e.progress, s.e.job_polls) = (Some((12 << 20, 340 << 20)), 60);
    row_press("Pipe Organ");
    install();
    s.serve_until(|_| footer(&ui).0.contains("MB"));
    assert_eq!(footer(&ui).0, "Installing org.example.organ 1.0.0... 12.0 MB of 340.0 MB");
    assert_eq!(s.e.called("packages.install")[0]["optional"], json!(["org.example.organ.more"]));
    bar_press("Cancel install");
    s.serve();
    assert_eq!(s.e.called("packages.cancel").len(), 1);
    assert_eq!(footer(&ui).0, "Canceled. Nothing was installed.");
    assert!(bar().iter().all(|a| a.0 != "Cancel install"), "gone with the install: {:?}", bar());

    // #986: an engine that says the install's steps has them shown over everything, the dial scrolling them and its
    // press the modal's Cancel; nothing under it is reached meanwhile, and the modal goes with the install.
    let modal = || ui.global::<crate::InstallState>();
    let mb = 1u64 << 20;
    let package = |label: &str, state: &str, done: u64| json!({"kind": "package", "id": label, "label": label, "version": "1.0.0", "detail": "", "totalBytes": 40 * mb, "doneBytes": done, "state": state});
    s.e.steps = Some(json!({"title": "Pipe Organ", "percent": 41, "currentStep": 3, "totalSteps": 5, "audioPaused": true, "steps": [
        {"kind": "plan", "id": "", "label": "Dependency plan", "version": "", "detail": "3 packages", "totalBytes": 0, "doneBytes": 0, "state": "done"},
        package("Tonewheels", "done", 40 * mb), package("Pipe Organ", "active", 10 * mb), package("Leslie", "pending", 0),
        {"kind": "import", "id": "", "label": "Library contents", "version": "", "detail": "", "totalBytes": mb, "doneBytes": 0, "state": "pending"},
    ]}));
    // The Package Manager stayed open after the cancel: the same row, installed again.
    s.e.job_polls = 1000; // the install's, not the listing's
    row_press("Pipe Organ");
    install();
    s.serve_until(|_| modal().get_open());
    assert_eq!((modal().get_title().to_string(), modal().get_percent()), ("Installing Pipe Organ".to_string(), 41));
    assert_eq!((modal().get_step_line().to_string(), modal().get_bytes().to_string()), ("Step 3 of 5 · Pipe Organ".to_string(), "10.0 MB / 40.0 MB".to_string()));
    assert_eq!((modal().get_step_kind().to_string(), modal().get_steps().row_count(), modal().get_segments().row_count()), ("package".to_string(), 5, 5));
    assert_eq!(modal().get_first(), 1, "the active step in view, one before it");
    let (under, under_rows) = (title(&ui), labels(&ui));
    step(1);
    assert_eq!(modal().get_first(), 2, "the dial scrolls the steps");
    step(-9);
    assert_eq!(modal().get_first(), 0);
    assert!(s.e.called("packages.cancel").len() == 1 && title(&ui) == under && labels(&ui) == under_rows, "a move reaches nothing under it");
    press();
    s.serve_until(|_| !modal().get_open());
    assert_eq!(s.e.called("packages.cancel").len(), 2, "the press is the modal's Cancel");
    assert_eq!(footer(&ui).0, "Canceled. Nothing was installed.");
}

// The options of a Performance and of a tag that are not the first, with only what the FANTOM's panel can send (#856).
#[test]
fn the_panel_alone_opens_the_options_of_any_row() {
    let mut s = Shelf::new("library-panel");
    let ui = s.ui();
    let mut keys = super::panel_keys::Keys::new(|totals| {
        s.f.navigation(totals);
        s.serve();
    });
    keys.open(&ui, "Library");
    keys.dial(1, || rows(&ui).iter().any(|r| r.cursor && r.label == "Glass Choir"));
    assert_ne!(labels(&ui)[0], "Glass Choir");
    keys.action(&ui, "Options");
    let menu = ui.global::<crate::MenuState>();
    assert!(menu.get_open());
    assert_eq!(menu.get_title(), "Glass Choir");
    keys.press("exit");
    // E1 is the sidebar's.
    let side = ui.global::<crate::LibraryState>();
    keys.turn("screen:1", 1, || side.get_side_rows().iter().any(|r| r.cursor && r.label == "warm"));
    keys.action(&ui, "Options");
    assert_eq!(menu.get_title(), "warm");
}

// The setlist chooser imports through the Library's one flow (RFC 0006), by the dial and buttons alone: the file, then
// what to bring in. Closed with nothing installed, at either page, it is the Setlist app again; after an install the
// Library says what came of it and Back is the Setlist app.
#[test]
fn a_setlist_is_imported_through_the_librarys_flow() {
    let dir = super::library_install::folder("setlist-import");
    std::fs::write(dir.join("gig.olib"), b"x").unwrap();
    let mut s = Shelf::new("setlist-import");
    let ui = s.ui();
    shell::library_files_dir(dir.clone());
    s.e.archives = vec![(dir.join("gig.olib").display().to_string(), json!({"id": "gig", "name": "Gig", "kind": "package",
        "items": [{"kind": "setlist", "id": "l9", "name": "Gig"}, {"kind": "performance", "id": "p9", "name": "Dawn Pad"}], "programs": [],
        "code": [], "signer": {"status": "unsigned"}, "license": "", "source": null}))];
    // A row of the list, or a stop of the install's choices (#990) where they are open over it.
    let press = |s: &mut Shelf, label: &str| {
        let ui = s.ui();
        for _ in 0..20 {
            let modal = ui.global::<crate::PreinstallState>().get_open();
            let toward = if modal { super::library::stops(&ui).iter().position(|l| l == label).map_or(1, |t| t as i32 - super::library::stop_at(&ui) as i32) } else { 1 };
            let there = if modal { toward == 0 } else { rows(&ui).iter().any(|r| r.cursor && r.label.as_str() == label) };
            if there {
                shell::act(Action::Confirm(None));
                return s.serve();
            }
            shell::act(Action::Move { pane: None, by: toward.signum() });
        }
        panic!("{label} not reached in {:?}", labels(&ui));
    };
    let import = |s: &mut Shelf| {
        shell::goto(shell::Screen::Setlist);
        s.serve();
        super::setlist_manage::chooser(&mut s.f, "Import...");
        s.serve();
        assert_eq!(s.ui().get_screen(), shell::Screen::Library as i32);
        assert_eq!(labels(&s.ui()), ["\u{2039} Up", "gig.olib"]);
    };
    import(&mut s);
    assert!(ui.invoke_key(slint::SharedString::from(slint::platform::Key::Escape)));
    assert_eq!(ui.get_screen(), shell::Screen::Setlist as i32, "the chooser closed");
    import(&mut s);
    press(&mut s, "gig.olib");
    s.e.calls.clear();
    press(&mut s, "Cancel");
    assert_eq!(ui.get_screen(), shell::Screen::Setlist as i32, "the choices closed");
    assert!(s.e.called("library.install").is_empty());
    import(&mut s);
    press(&mut s, "gig.olib");
    press(&mut s, "Dawn Pad"); // the setlist brings it anyway
    press(&mut s, "Install");
    assert_eq!(s.e.called("library.install")[0]["items"], json!(["l9"]));
    assert_eq!(ui.get_screen(), shell::Screen::Library as i32);
    assert!(footer(&ui).0.starts_with("Installed 1"), "{}", footer(&ui).0);
    assert!(ui.invoke_key(slint::SharedString::from(slint::platform::Key::Escape)));
    assert_eq!(ui.get_screen(), shell::Screen::Setlist as i32);
    // The Library opened from Home afterwards goes back Home.
    shell::goto(shell::Screen::Library);
    s.serve();
    assert!(ui.invoke_key(slint::SharedString::from(slint::platform::Key::Escape)));
    assert_eq!(ui.get_screen(), 0);
}

// New Performance (#921) is in "More" on Play and on the Library's list of Performances, not on its Sounds, and a Sound's menu
// has its own; each asks about unsaved changes first, and Play itself says how it ended. With the FANTOM's panel alone.
#[test]
fn a_new_performance_is_made_by_the_panel_alone() {
    let mut s = Shelf::new("library-new");
    let ui = s.ui();
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let asked = calls.clone();
    let mut keys = super::panel_keys::Keys::new(|totals| {
        s.e.open = (String::new(), "Evening Strings".into(), true); // always unsaved, never saved
        s.f.navigation(totals);
        s.serve();
        asked.borrow_mut().extend(s.e.calls.drain(..).filter(|c| matches!(c.0.as_str(), "library.save" | "performance.new")));
    });
    let notice = ui.global::<NoticeState>();
    let choose = |keys: &mut super::panel_keys::Keys<_>, choice: i32| {
        keys.dial(1, || notice.get_cursor() == choice);
        keys.press("enter");
    };
    for (screen, shown) in [(shell::Screen::Play, false), (shell::Screen::Library, true)] {
        shell::goto(screen);
        keys.serve();
        let number = ui.get_screen();
        keys.action(&ui, "New Performance");
        assert_eq!(notice.get_title().as_str(), "Save changes to Evening Strings before opening a new Performance?", "{screen:?}");
        choose(&mut keys, 2);
        assert!(!notice.get_open() && calls.borrow().is_empty(), "Cancel opens nothing");
        // Save: one never saved has its name asked for, over the screen shown.
        keys.action(&ui, "New Performance");
        choose(&mut keys, 0);
        assert!(ui.global::<KeyboardState>().get_open(), "{screen:?}: the name is asked for");
        keys.dial(-1, || ui.global::<KeyboardState>().get_keys().iter().any(|k| k.cursor && k.done));
        keys.press("enter");
        assert_eq!(std::mem::take(&mut *calls.borrow_mut()), [("library.save".to_string(), json!({"name": "Evening Strings"})), ("performance.new".to_string(), json!({}))]);
        assert_eq!(ui.get_screen(), number, "the screen stays");
        let said = "New Performance opened. It is empty: add a part.";
        assert_eq!(if shown { footer(&ui).0 } else { ui.global::<Bar>().get_notice().to_string() }, said);
    }
    ui.global::<crate::LibraryState>().invoke_show_page(1);
    keys.serve();
    assert!(!ui.global::<Bar>().get_extra(), "on Sounds only a Sound's menu has it");
    keys.dial(1, || rows(&ui).iter().any(|r| r.cursor && r.label == "Soft Felt"));
    keys.press("enter");
    keys.dial(1, || ui.global::<crate::MenuState>().get_rows().iter().any(|r| r.cursor && r.label == "New Performance"));
    keys.press("enter");
    choose(&mut keys, 1);
    assert_eq!(*calls.borrow(), [("performance.new".to_string(), json!({"sound": "s1"}))], "Don't Save");
}

// The question before a new Performance, left by going to another screen, is as canceled: the next one asks again.
#[test]
fn a_new_performance_left_unanswered_does_not_hold_the_next() {
    let mut s = Shelf::new("library-new-left");
    let ui = s.ui();
    s.e.open = ("p1".into(), "Evening Strings".into(), true);
    let notice = ui.global::<NoticeState>();
    for _ in 0..2 {
        shell::goto(shell::Screen::Play);
        s.serve();
        ui.global::<Bar>().invoke_more_tapped();
        s.f.screen.frame(); // the menu knows how many rows fit once drawn
        let row = ui.global::<crate::MenuState>().get_rows().iter().position(|r| r.label == "New Performance").unwrap();
        ui.global::<crate::MenuState>().invoke_tapped(row as i32);
        s.serve();
        assert!(notice.get_open(), "asked");
        ui.global::<Bar>().invoke_home();
        assert!(!notice.get_open());
    }
    assert!(s.e.called("performance.new").is_empty());
}

// #990: the choices before an archive installs are a modal over the Library with rows of the Library's own height, the
// destination a toggle above the list, the packages it needs with their pills, and Cancel and Install pinned at its foot
// however long the list is: inside the window on the desktop, the keyboard and a small screen, reached by the dial and
// by touch. Drawn to target/screens/preinstall-WINDOW.png.
#[test]
fn the_install_choices_fit_with_their_buttons_pinned() {
    fit_to_window();
    let dir = super::library_install::folder("preinstall-shots");
    std::fs::write(dir.join("baroque-organ.olib"), b"x").unwrap();
    let file = dir.join("baroque-organ.olib").display().to_string();
    let items: Vec<serde_json::Value> = (0..120).map(|i| json!({"kind": if i < 40 { "performance" } else { "sound" }, "id": format!("x{i}"), "name": format!("Pipe Organ {i:03}")})).collect();
    let mut s = Shelf::new("preinstall-shots");
    let ui = s.ui();
    shell::library_files_dir(dir.clone());
    s.e.archives = vec![(file.clone(), json!({"id": "baroque", "name": "Baroque Pipe Organ", "kind": "library", "items": items, "code": [],
        "signer": {"kind": "archive", "status": "trusted", "key": "0123456789abcdef", "keyName": "Quill"}, "license": "CC-BY-4.0", "source": null,
        "parts": [{"kind": "build", "role": "required", "id": "", "name": "PipeOrgan DSP", "version": "1.4.0", "here": true}],
        "needs": [{"id": "org.example.reverb", "version": "2.1.0", "state": "installed"}, {"id": "org.example.cathedral-ir", "version": "1.2.0", "state": "download"}]}))];
    shell::goto(shell::Screen::Library);
    s.serve();
    super::library_shots::bar_do(&mut s, "Install");
    ui.global::<crate::MenuState>().invoke_tapped(1); // File
    s.serve();
    let at = labels(&ui).iter().position(|l| l == "baroque-organ.olib").expect("the file is listed");
    ui.global::<PartState>().invoke_tapped(at as i32);
    s.serve();
    let pre = ui.global::<crate::PreinstallState>();
    assert!(pre.get_open(), "the choices are open over the list");
    let needs: Vec<(String, String)> = pre.get_needs().iter().map(|n| (n.name.to_string(), n.badge.to_string())).collect();
    assert_eq!(needs, [("org.example.cathedral-ir", "Will download"), ("org.example.reverb", "Installed"), ("PipeOrgan DSP", "Included")].map(|(a, b)| (a.to_string(), b.to_string())));
    assert_eq!(pre.get_note().as_str(), "1 package it needs is downloaded first.");
    let theme = ui.global::<crate::Theme>();
    for (window, w, h, scale) in [("desktop", 1280, 720, 1.0f32), ("keyboard", 1280, 720, 1.55), ("hw", 800, 480, 1.0)] {
        s.f.screen.resize(w, h);
        s.f.screen.set_scale(scale);
        s.f.screen.frame();
        s.f.screen.frame();
        let tall = h as f32 / scale;
        let (y, panel, foot) = (ui.get_preinstall_panel_y(), ui.get_preinstall_panel_h(), ui.get_preinstall_footer_y());
        assert!(y >= 0.0 && y + panel <= tall + 0.5, "{window}: the panel {y}+{panel} of {tall}");
        assert!(foot > y && foot + theme.get_touch() <= y + panel + 0.5, "{window}: Cancel and Install {foot} inside the panel {y}+{panel}");
        assert_eq!(ui.get_preinstall_row_h(), theme.get_list_row(), "{window}: the Library's own row height");
        assert!(pre.get_per_view() >= 1 && pre.get_most_first() > 0, "{window}: the list scrolls under the pinned foot");
        png(&s.f.screen, &format!("preinstall-{window}"));
    }
    // The dial: from Install up to the last item, which comes into view; the foot stays where it was.
    let foot = ui.get_preinstall_footer_y();
    assert_eq!(pre.get_cursor(), 4, "the cursor starts on Install");
    shell::act(Action::Arrow { dx: -1, dy: 0 });
    assert_eq!(pre.get_cursor(), 3, "left to Cancel");
    shell::act(Action::Arrow { dx: 0, dy: -1 });
    s.f.screen.frame();
    assert_eq!(pre.get_cursor(), 2);
    assert_eq!(pre.get_rows().iter().position(|r| r.cursor), Some(120), "the last row (Install exact versions)");
    assert_eq!(pre.get_first() as usize, 121 - pre.get_per_view() as usize, "in view");
    assert_eq!(ui.get_preinstall_footer_y(), foot, "the foot does not move");
    // Touch: the toggle, then Install.
    pre.invoke_destination_chosen(true);
    assert!(pre.get_own());
    s.e.calls.clear();
    pre.invoke_install();
    s.serve();
    assert!(!pre.get_open());
    assert_eq!(s.e.called("library.install"), [json!({"file": file, "asLibrary": false, "items": [], "acceptUnsignedCode": false})]);
}

/// The install choices of an archive of plugins built `n` times without a signature, open over the Library.
fn choices_open_with_unsigned(name: &str, n: usize) -> Shelf {
    let dir = super::library_install::folder(name);
    std::fs::write(dir.join("synth.olib"), b"x").unwrap();
    let code: Vec<serde_json::Value> = (0..n).map(|i| json!({"kind": "clap", "name": format!("Fuzz {i}"), "version": "1.2", "platform": "linux-arm64", "status": "unsigned", "key": "", "keyName": "", "publicKey": ""})).collect();
    let mut s = Shelf::new(name);
    let ui = s.ui();
    shell::library_files_dir(dir.clone());
    s.e.archives = vec![(dir.join("synth.olib").display().to_string(), json!({"id": "synth", "name": "Friend Pack", "kind": "library",
        "items": [{"kind": "sound", "id": "x1", "name": "Warm Bass"}], "code": code,
        "signer": {"kind": "archive", "status": "trusted", "key": "0123456789abcdef", "keyName": "Quill"}, "license": "CC0", "source": null}))];
    shell::goto(shell::Screen::Library);
    s.serve();
    super::library_shots::bar_do(&mut s, "Install");
    ui.global::<crate::MenuState>().invoke_tapped(1); // File
    s.serve();
    let at = labels(&ui).iter().position(|l| l == "synth.olib").expect("the file is listed");
    ui.global::<PartState>().invoke_tapped(at as i32);
    s.serve();
    assert!(ui.global::<crate::PreinstallState>().get_open(), "the choices are open");
    s
}

// #990: however many plugins are warned about, Cancel and Install stay inside the panel on a small screen; past two the
// warning says how many more and the details name every one.
#[test]
fn many_unsigned_plugins_leave_the_buttons_in_view() {
    fit_to_window();
    let mut s = choices_open_with_unsigned("preinstall-unsigned", 25);
    let ui = s.ui();
    let warnings: Vec<String> = ui.global::<crate::PreinstallState>().get_warnings().iter().map(|l| l.text.to_string()).collect();
    assert_eq!(warnings.last().map(String::as_str), Some("+23 more, listed below"), "{warnings:?}");
    assert!(super::library::preinstall_text(&ui).contains("Fuzz 24 1.2 (linux-arm64)"), "the details name the last one");
    s.f.screen.resize(800, 480);
    s.f.screen.frame();
    s.f.screen.frame();
    let (y, panel, foot) = (ui.get_preinstall_panel_y(), ui.get_preinstall_panel_h(), ui.get_preinstall_footer_y());
    let touch = ui.global::<crate::Theme>().get_touch();
    assert!(y >= 0.0 && y + panel <= 480.5, "the panel {y}+{panel}");
    assert!(foot > y && foot + touch <= y + panel + 0.5, "Cancel and Install {foot} inside the panel {y}+{panel}");
    let (body, row) = (ui.get_preinstall_body_view_h(), ui.get_preinstall_row_h());
    assert!(body >= 3.0 * row, "the warnings leave the list room: {body} for rows of {row}");
}

// #990: the choices go with the screen that held them: left for another screen, or the engine lost, they are not left
// open over what shows next, and the Library opened again starts without them.
#[test]
fn the_install_choices_close_when_the_library_is_left_or_the_engine_lost() {
    let mut s = choices_open_with_unsigned("preinstall-left", 1);
    let ui = s.ui();
    let pre = ui.global::<crate::PreinstallState>();
    shell::goto(shell::Screen::Play);
    s.serve();
    assert!(!pre.get_open(), "left for Play");
    shell::goto(shell::Screen::Library);
    s.serve();
    assert!(!pre.get_open(), "the Library opened again starts without them");
    drop(s);
    let s = choices_open_with_unsigned("preinstall-lost", 1);
    shell::dispatch(Event::Lost("closed".into()));
    assert!(!s.ui().global::<crate::PreinstallState>().get_open(), "the engine lost");
}
