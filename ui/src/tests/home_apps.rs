// SPDX-License-Identifier: AGPL-3.0-or-later
//! Home as a launcher (issue #359) on the shell through the fake engine: installed apps' tiles come and go with the
//! engine's package records and without a restart, the person's order and view are made by panel moves alone and kept in
//! home.json, and an app that cannot be opened keeps its tile and says why.

use super::*;
use crate::apps::platform;
use crate::shell::home_glue::{test_folders, Folders};
use crate::{MenuState, NoticeState};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A folder of the test's own: the data folder with the engine's package records and app store, and the configuration's.
struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Place {
        let root = std::env::temp_dir().join(format!("oscairn-ui-home-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        test_folders(Folders { apps: None, data: Some(root.join("data")), config: Some(root.join("config")) });
        Place(root)
    }

    /// An app's version in the store as an install leaves it, with `more` over its app.json.
    fn unpack(&self, id: &str, name: &str, more: serde_json::Value) -> PathBuf {
        let version = self.0.join(format!("data/Apps/{id}@1.0.0"));
        let dir = version.join(platform());
        std::fs::create_dir_all(&dir).unwrap();
        let mut m = json!({"format": "oscairn.app", "version": 1, "id": id, "name": name, "appVersion": "1.0.0", "builds": {platform(): "app"}, "icon": "icon.svg"});
        m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
        std::fs::write(dir.join("app"), "").unwrap();
        std::fs::write(dir.join("icon.svg"), r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"/></svg>"#).unwrap();
        std::fs::write(version.join("installed.json"), json!({"status": "unsigned", "name": name}).to_string()).unwrap();
        dir
    }

    /// The package records naming `apps`, written last as the engine does.
    fn record(&self, apps: &[&str]) {
        let parts: Vec<_> = apps.iter().map(|id| json!({"kind": "app", "id": id, "version": "1.0.0", "platform": platform(), "permissions": []})).collect();
        std::fs::write(self.0.join("data/packages.json"), json!({"packages": [{"id": "p", "parts": parts}]}).to_string()).unwrap();
    }

    fn kept(&self) -> serde_json::Value {
        std::fs::read_to_string(self.0.join("config/home.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        test_folders(Folders::default());
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn names(ui: &Shell) -> Vec<String> {
    ui.global::<HomeState>().get_tiles().iter().map(|t| t.name.to_string()).collect()
}

fn tile_named(ui: &Shell, name: &str) -> crate::TileData {
    ui.global::<HomeState>().get_tiles().row_data(tile_of(ui, name) as usize).unwrap()
}

/// The shell on `profile`, connected and at rest.
fn shell_on(name: &str, profile: Option<&str>) -> Fixture {
    let mut f = Fixture::on(name, profile);
    f.engine.answer(); // session.hello
    f.pump();
    f.reopened();
    f.screen.frame();
    f
}

/// Waits up to 5 s for `done`, the shell's timers running as the event loop runs them.
fn until(what: &str, f: &mut Fixture, mut done: impl FnMut(&Shell) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !done(&f.screen.ui) {
        assert!(std::time::Instant::now() < deadline, "not in 5 s: {what}");
        slint::platform::update_timers_and_animations();
        f.drain();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The panel's dial, press and exit, as the engine's navigation totals reach the shell: nothing here is a touch.
struct Panel(std::collections::BTreeMap<&'static str, i64>);

impl Panel {
    fn new(f: &mut Fixture) -> Panel {
        let p = Panel(["move:0", "move:2", "confirm", "cancel"].into_iter().map(|r| (r, 0)).collect());
        f.navigation(json!(p.0));
        p
    }
    fn go(&mut self, f: &mut Fixture, role: &'static str, by: i64) {
        *self.0.get_mut(role).unwrap() += by;
        f.navigation(json!(self.0));
    }
    /// An action of Home's own menu, by the bar's "More".
    fn more(&mut self, f: &mut Fixture, action: &str) {
        let ui = f.screen.ui.clone_strong();
        self.go(f, "move:2", 1);
        for _ in 0..10 {
            if ui.global::<Bar>().get_more_cursor() {
                break;
            }
            self.go(f, "move:2", 1);
        }
        assert!(ui.global::<Bar>().get_more_cursor(), "the bar's cursor reaches More on Home");
        self.go(f, "confirm", 1);
        assert!(ui.global::<MenuState>().get_open(), "More opens Home's menu");
        f.screen.frame();
        f.screen.frame(); // the menu's height is known, so are its rows
        let on = |ui: &Shell| ui.global::<MenuState>().get_rows().iter().find(|r| r.cursor).map(|r| r.label.to_string());
        for _ in 0..10 {
            if on(&ui).as_deref() == Some(action) {
                break;
            }
            self.go(f, "move:0", 1);
        }
        assert_eq!(on(&ui).as_deref(), Some(action), "the dial reaches it");
        self.go(f, "confirm", 1);
        assert!(!ui.global::<MenuState>().get_open());
    }
}

// An app installed while Home shows gets its tile, with its own name and icon, and one removed loses it, on the keyboard
// and on a computer, with nothing restarted. An app that draws only elsewhere is not shown.
#[test]
fn a_tile_comes_and_goes_with_its_package() {
    for (profile, here, elsewhere) in [(Some("fantom-07"), "panel", "desktop"), (None, "desktop", "panel")] {
        let place = Place::new("install");
        let mut f = shell_on("home-install", profile);
        let ui = f.screen.ui.clone_strong();
        let own = names(&ui);
        assert_eq!(own.len(), 5);
        place.unpack("com.example.gig", "Gig", json!({"surfaces": [here]}));
        place.unpack("com.example.any", "Anywhere", json!({}));
        place.unpack("com.example.not-here", "Not here", json!({"surfaces": [elsewhere]}));
        assert_eq!(names(&ui), own, "no record names them yet");
        place.record(&["com.example.gig", "com.example.any", "com.example.not-here"]);
        until("the tiles", &mut f, |ui| names(ui).len() > 5);
        assert_eq!(names(&ui)[5..], ["Anywhere", "Gig"], "{profile:?}");
        let gig = tile_named(&ui, "Gig");
        let line = if profile.is_some() { "Cannot be shown on this instrument yet" } else { "Version 1.0.0, unsigned" }; // no compositor here
        assert_eq!((gig.icon, gig.image.size().width, gig.fault, gig.line.as_str()), (-1, 24, false, line), "its own icon");
        assert!(f.screen.frame().is_some());
        assert_eq!(f.screen.frame(), None, "at rest again");
        // Behind another screen nothing looks; Home shown again looks at once.
        ui.global::<HomeState>().invoke_tapped(tile_of(&ui, "Setlist"));
        place.record(&["com.example.any"]);
        ui.global::<Bar>().invoke_home();
        assert_eq!(names(&ui)[5..], ["Anywhere"], "removed");
        place.record(&[]);
        until("the last one gone", &mut f, |ui| names(ui) == own);
    }
}

// The order and the view made with the panel alone (dial, press, exit), at the FANTOM's size and a computer's, kept, and
// there again in the next shell with an app installed since at the end.
#[test]
fn arranged_and_shown_as_a_list_without_touch_and_kept() {
    for (profile, scale) in [(Some("fantom-07"), 1.55), (None, 1.0)] {
        let place = Place::new("arrange");
        for (id, name) in [("com.example.gig", "Gig"), ("com.example.tuner", "Tuner")] {
            place.unpack(id, name, json!({}));
        }
        place.record(&["com.example.gig", "com.example.tuner"]);
        let mut f = shell_on("home-arrange", profile);
        f.screen.set_scale(scale);
        f.screen.frame();
        let ui = f.screen.ui.clone_strong();
        let mut panel = Panel::new(&mut f);
        assert_eq!((names(&ui)[5..].to_vec(), ui.global::<Bar>().get_back()), (vec!["Gig".to_string(), "Tuner".into()], false));
        panel.more(&mut f, "Move apps");
        assert_eq!((title(&ui).as_str(), ui.global::<Bar>().get_back()), ("Home › Move apps", true));
        let on = |ui: &Shell| ui.global::<HomeState>().get_tiles().iter().find(|t| t.cursor).map(|t| (t.name.to_string(), t.held));
        assert_eq!(on(&ui), Some(("Performance".into(), false)));
        panel.go(&mut f, "move:0", 6);
        f.screen.frame();
        assert_eq!(on(&ui), Some(("Tuner".into(), false)), "nothing held: the cursor moves alone");
        panel.go(&mut f, "confirm", 1);
        assert_eq!((on(&ui), ui.get_screen()), (Some(("Tuner".into(), true)), 0), "picked up, not opened");
        let before = f.screen.pixels.clone();
        assert!(f.screen.frame().is_some_and(|r| f.screen.pixels.iter().zip(&before).filter(|(a, b)| a != b).count() > (r.2 * r.3) as usize / 2), "it is filled, not only bordered as the cursor is");
        // An app installed or removed meanwhile does not move the tiles under the one held.
        place.record(&["com.example.tuner"]);
        std::thread::sleep(Duration::from_millis(1100));
        slint::platform::update_timers_and_animations();
        assert!(names(&ui).contains(&"Gig".to_string()));
        place.record(&["com.example.gig", "com.example.tuner"]);
        panel.go(&mut f, "move:0", -5);
        assert_eq!(names(&ui)[..3], ["Performance", "Tuner", "Library"], "carried with the cursor");
        f.screen.frame();
        png(&f.screen, &format!("home-moving-{scale}"));
        assert_ne!(place.kept()["order"][1], "com.example.tuner", "kept only when put down");
        panel.go(&mut f, "confirm", 1);
        assert_eq!((on(&ui), place.kept()["order"][1].as_str()), (Some(("Tuner".into(), false)), Some("com.example.tuner")));
        // Picked up again and exit: back where it was; exit again: moving is over.
        panel.go(&mut f, "confirm", 1);
        panel.go(&mut f, "move:0", 3);
        panel.go(&mut f, "cancel", 1);
        assert_eq!((names(&ui)[1].as_str(), title(&ui).as_str()), ("Tuner", "Home › Move apps"));
        panel.go(&mut f, "cancel", 1);
        assert_eq!((title(&ui).as_str(), ui.global::<Bar>().get_back()), ("Home", false));
        // The three views, the last the list: a row each, the cursor's in view when it is longer than the window.
        let large = ui.get_home_columns();
        panel.more(&mut f, "Small tiles");
        f.screen.frame();
        png(&f.screen, &format!("home-small-{scale}"));
        assert!(ui.get_home_columns() > large, "more small tiles across: {} over {large}", ui.get_home_columns());
        panel.more(&mut f, "List");
        f.screen.frame();
        assert_eq!((ui.get_home_columns(), place.kept()["view"].as_str()), (1, Some("list")));
        panel.go(&mut f, "move:0", 9);
        f.screen.frame();
        png(&f.screen, &format!("home-list-{scale}"));
        assert_eq!(on(&ui).map(|o| o.0), Some("Gig".into()), "the last row");
        let state = ui.global::<HomeState>();
        assert!(state.get_offset() + ui.get_home_view() >= state.get_tiles().row_count() as i32 * 1000, "the last row is wholly in view");
        // The next start, with one more app.
        let order = names(&ui);
        place.unpack("com.example.a", "A new one", json!({}));
        place.record(&["com.example.a", "com.example.gig", "com.example.tuner"]);
        drop(f);
        let f = shell_on("home-arrange-again", profile);
        let ui = &f.screen.ui;
        assert_eq!((names(ui), ui.global::<HomeState>().get_mode(), ui.get_home_columns()), ([order, vec!["A new one".into()]].concat(), 2, 1));
    }
}

// A damaged package keeps its tile, marked, and opening it says why; so does an app whose program is gone, and one the
// engine would not connect. Nothing alarms, nothing starts, and a repaired package is an app again.
#[cfg(unix)]
#[test]
fn an_app_that_cannot_open_keeps_its_tile_and_says_why() {
    let place = Place::new("fault");
    let broken = place.unpack("com.example.broken", "Broken", json!({}));
    let missing = place.unpack("com.example.missing", "Missing", json!({}));
    place.unpack("com.example.fine", "Fine", json!({"icon": "../../icon.svg"}));
    std::fs::write(broken.join("app.json"), "{").unwrap();
    std::fs::remove_file(missing.join("app")).unwrap();
    place.record(&["com.example.broken", "com.example.fine", "com.example.missing"]);
    let mut f = shell_on("home-fault", None);
    let ui = f.screen.ui.clone_strong();
    f.screen.frame();
    png(&f.screen, "home-faults");
    let (b, m, fine) = (tile_named(&ui, "Broken"), tile_named(&ui, "Missing"), tile_named(&ui, "Fine"));
    assert_eq!((b.fault, b.line.as_str()), (true, "Its package is damaged."));
    assert_eq!((m.fault, m.line.as_str()), (true, "Its program for this computer is missing."));
    assert_eq!((fine.fault, fine.icon), (false, crate::home::NO_ICON), "an icon outside its folder is not read");
    let mut panel = Panel::new(&mut f);
    let notice = |ui: &Shell| (ui.global::<NoticeState>().get_open(), ui.global::<NoticeState>().get_title().to_string(), ui.global::<NoticeState>().get_message().to_string());
    panel.go(&mut f, "move:0", 1); // shows the cursor on the first
    panel.go(&mut f, "move:0", tile_of(&ui, "Broken") as i64);
    panel.go(&mut f, "confirm", 1);
    assert_eq!(notice(&ui), (true, "Broken cannot be opened".into(), "Its package is damaged.".into()));
    panel.go(&mut f, "cancel", 1);
    assert!(!notice(&ui).0);
    // The engine refuses its connection: the tile is marked with the reason, and the person is told.
    f.drain();
    ui.global::<HomeState>().invoke_tapped(tile_of(&ui, "Fine"));
    let mut host = FakeEngine::new(f._listener.accept().unwrap().0);
    let launch = |host: &mut FakeEngine, r: serde_json::Value, admitted: bool| {
        assert_eq!((r["method"].as_str(), &r["params"]["app"]), (Some("memory.launch"), &json!("com.example.fine")));
        host.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": r["id"], "result": {"admitted": admitted, "offerNext": !admitted, "reason": "needs more"}})));
    };
    // Room only if the next song goes, which the person does not want: no fault, and the app is not said to be in front.
    let request = host.request();
    launch(&mut host, request, false);
    until("the offer", &mut f, |ui| notice(ui).0);
    assert_eq!(notice(&ui).1, "Let the next song go to open Fine?");
    panel.go(&mut f, "cancel", 1);
    let again = (0..100).find_map(|_| {
        f.drain();
        ui.global::<HomeState>().invoke_tapped(tile_of(&ui, "Fine")); // nothing until the host has said it is canceled
        host.try_request(Duration::from_millis(50))
    });
    launch(&mut host, again.expect("asked again"), true);
    let request = host.request();
    assert_eq!((request["method"].as_str(), &request["params"]["app"]), (Some("apps.connect"), &json!("com.example.fine")));
    f.drain();
    assert!(!tile_named(&ui, "Fine").fault);
    host.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": -32005, "message": "no room for it"}})));
    until("the refusal", &mut f, |ui| notice(ui).0);
    assert_eq!(notice(&ui), (true, "Fine did not open".into(), "the engine made no connection for Fine: no room for it".into()));
    assert!(tile_named(&ui, "Fine").fault);
    while f.engine.try_request(Duration::from_millis(200)).is_some() {} // apps.front is set aside as it is read
    assert!(!f.engine.fronts.contains(&"com.example.fine".to_string()), "{:?}", f.engine.fronts);
    panel.go(&mut f, "cancel", 1);
    // Repaired: no mark is left.
    place.unpack("com.example.broken", "Broken", json!({}));
    place.record(&["com.example.broken", "com.example.fine"]);
    until("the repaired app", &mut f, |ui| names(ui).len() == 7);
    assert!(!tile_named(&ui, "Broken").fault && !tile_named(&ui, "Fine").fault);
}

// On a device without its compositor no other program can draw: an installed app's tile says so, and none is started.
#[test]
fn a_device_without_its_compositor_says_an_installed_app_cannot_be_shown() {
    let place = Place::new("device");
    place.unpack("com.example.gig", "Gig", json!({}));
    place.record(&["com.example.gig"]);
    let f = shell_on("home-device", Some("fantom-07"));
    let ui = &f.screen.ui;
    ui.global::<HomeState>().invoke_tapped(tile_of(ui, "Gig"));
    let n = ui.global::<NoticeState>();
    assert!(n.get_open() && n.get_message().contains("opens on a computer"), "{}", n.get_message());
    let gig = tile_named(ui, "Gig");
    assert_eq!((gig.fault, gig.line.as_str()), (false, "Cannot be shown on this instrument yet"), "nothing is wrong with it");
    assert_eq!(tile_named(ui, "Setlist").line, "Songs in order, for the stage", "the shell's own apps are shown");
}

// With the compositor running it is an app like on a computer: no word against it, and its tile starts it.
#[cfg(unix)]
#[test]
fn a_device_with_its_compositor_opens_an_installed_app() {
    let place = Place::new("composed");
    place.unpack("com.example.gig", "Gig", json!({}));
    place.record(&["com.example.gig"]);
    let f = shell_on("home-composed", Some("fantom-07"));
    let ui = &f.screen.ui;
    let (ours, _theirs) = std::os::unix::net::UnixDatagram::pair().unwrap();
    shell::attach_compositor(ours, 30).unwrap();
    assert_eq!(tile_named(ui, "Gig").line, "Version 1.0.0, unsigned");
    ui.global::<HomeState>().invoke_tapped(tile_of(ui, "Gig"));
    assert!(!ui.global::<NoticeState>().get_open(), "{}", ui.global::<NoticeState>().get_message());
    let request = FakeEngine::new(f._listener.accept().unwrap().0).request();
    assert_eq!((request["method"].as_str(), &request["params"]["app"]), (Some("memory.launch"), &json!("com.example.gig")));
}

// An installed app that runs comes forward from its own tile (#859): the compositor is told to show the window of the app's
// process group, the last it opened, and never another program's or one whose process is not known.
#[cfg(unix)]
#[test]
fn a_running_apps_tile_brings_its_window_forward() {
    let place = Place::new("forward");
    place.unpack("com.example.gig", "Gig", json!({}));
    place.record(&["com.example.gig"]);
    let f = shell_on("home-forward", Some("fantom-07"));
    let ui = &f.screen.ui;
    let (ours, theirs) = std::os::unix::net::UnixDatagram::pair().unwrap();
    theirs.set_nonblocking(true).unwrap();
    shell::attach_compositor(ours, 30).unwrap();
    let said = || {
        let mut message = [0; 1024];
        let n = theirs.recv(&mut message).ok()?;
        Some(serde_json::from_slice::<serde_json::Value>(&message[..n]).unwrap())
    };
    while said().is_some() {} // the frame rate and the bar
    let tell = |method: &str, params: serde_json::Value| shell::dispatch(Event::Notification { method: method.into(), params });
    // SAFETY: getpgrp only reads.
    let (me, group) = (std::process::id(), unsafe { libc::getpgrp() });
    // The host's answer to the tile's nth request: the group of the app's process, here this test's.
    let mut token = 1u64 << 63;
    let mut chosen = |group: i32| {
        ui.global::<HomeState>().invoke_tapped(tile_of(ui, "Gig"));
        token += 1;
        tell("oscairn.app.answered", json!({"token": token, "result": group.to_string()}));
    };
    let title = |id: u32, pid: u32| json!({"id": id, "title": "Gig window", "pid": pid});
    tell("oscairn.app.surfaces", json!({"front": 0, "apps": [title(3, me), title(5, me), title(6, 1), title(7, 0), {"id": 8, "title": "Gig window"}]}));
    chosen(group);
    assert_eq!(said(), Some(json!({"front": 5})));
    // No window of its own yet, or none said: nothing is asked of the compositor.
    tell("oscairn.app.surfaces", json!({"front": 0, "apps": [title(6, 1), title(7, 0), {"id": 8, "title": "Gig window"}]}));
    chosen(group);
    chosen(0);
    chosen(-1);
    assert_eq!(said(), None);
}

// The Library's request starts no app that cannot be seen (#859): not on a device without its compositor, nor one that draws
// only elsewhere; it says so. With the compositor the app is started.
#[cfg(unix)]
#[test]
fn the_library_starts_no_app_that_cannot_be_shown() {
    let f = shell_on("library-unseen", Some("fantom-07"));
    shell::goto(shell::Screen::Library);
    // The host starts only a program that is a file in its app's own folder (#857).
    let folder = std::env::temp_dir().join(format!("oscairn-ui-library-unseen-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("app"), "").unwrap();
    let app = |name: &str, surfaces: &[&str]| crate::apps::Manifest {
        id: format!("com.example.{}", name.to_lowercase()),
        name: name.into(),
        folder: folder.clone(),
        executable: Some(folder.join("app")),
        surfaces: surfaces.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    let line = || super::library::footer(&f.screen.ui).0;
    f._listener.set_nonblocking(true).unwrap();
    shell::library_asks(app("Gig", &["panel"]));
    assert_eq!(line(), "Gig: it cannot be shown here");
    let (ours, _theirs) = std::os::unix::net::UnixDatagram::pair().unwrap();
    shell::attach_compositor(ours, 30).unwrap();
    shell::library_asks(app("Desk", &["desktop"]));
    assert_eq!(line(), "Desk: it cannot be shown here");
    std::thread::sleep(Duration::from_millis(200));
    assert!(f._listener.accept().is_err(), "no app's host was started");
    f._listener.set_nonblocking(false).unwrap();
    shell::library_asks(app("Gig", &["panel"]));
    let request = FakeEngine::new(f._listener.accept().unwrap().0).request();
    assert_eq!((request["method"].as_str(), &request["params"]["app"]), (Some("memory.launch"), &json!("com.example.gig")));
    let _ = std::fs::remove_dir_all(&folder);
}

/// Nothing of the person's own folders is read by a test that says no folders.
#[test]
fn a_test_without_folders_has_only_the_shells_own_apps() {
    let f = shell_on("home-none", None);
    assert_eq!(names(&f.screen.ui).len(), 5);
    assert!(!Path::new("home.json").exists());
}
