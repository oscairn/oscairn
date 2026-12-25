// SPDX-License-Identifier: AGPL-3.0-or-later
//! Home and its launcher (#68): the cards an app described, drawn and pressed without touch; the shell's own plain list
//! while the launcher does not answer; and the launcher itself (src/bin/oscairn-launcher.rs) against the real engine
//! (OSCAIRN_ENGINE; skipped without one), killed while a key is held.

use super::*;
use crate::apps::{platform, HOME, LAUNCHER};
use crate::shell::home_glue::{test_folders, Folders};
use crate::shell::Screen as S;
use crate::{CardData, KeyboardState, NoticeState, SwitcherState, Theme};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[path = "../bin/oscairn-launcher.rs"]
mod program;

/// The launcher's program for the test below: this test binary again, as an app's program (its connection is what says so).
#[test]
fn the_launchers_program() {
    if std::env::var_os("OSCAIRN_CONTROL_FD").is_some() {
        program::main().unwrap();
    }
}

/// A folder with the launcher as an install leaves it, its program the script `program`, and `more` apps' manifests.
struct Place(PathBuf);

impl Place {
    fn new(name: &str, program: &str, more: &[(&str, Value)]) -> Place {
        let root = std::env::temp_dir().join(format!("oscairn-ui-launcher-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut own: Value = serde_json::from_str(include_str!("../../launcher/app.json")).unwrap();
        assert_eq!((&own["id"], &own["offers"][0]["action"]), (&json!(LAUNCHER), &json!(HOME)));
        own["builds"] = json!({ platform(): "program" });
        for (folder, manifest) in more.iter().cloned().chain([("launcher", own)]) {
            use std::os::unix::fs::PermissionsExt;
            let dir = root.join("apps").join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("app.json"), manifest.to_string()).unwrap();
            std::fs::write(dir.join("program"), program).unwrap();
            std::fs::set_permissions(dir.join("program"), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir_all(root.join("data")).unwrap();
        test_folders(Folders { apps: Some(root.join("apps")), data: Some(root.join("data")), config: Some(root.join("config")) });
        Place(root)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        shell::drop_apps_host();
        test_folders(Folders::default());
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn home(ui: &Shell) -> HomeState<'_> {
    ui.global::<HomeState>()
}

fn cards(ui: &Shell) -> Vec<CardData> {
    home(ui).get_cards().iter().collect()
}

/// The card action the cursor is on.
fn on(ui: &Shell) -> Option<String> {
    cards(ui).iter().flat_map(|c| c.actions.iter().collect::<Vec<_>>()).find(|a| a.cursor).map(|a| a.label.to_string())
}

fn turn(by: i32) {
    shell::act(Action::Move { pane: None, by });
}

/// The shell on `profile`, connected, on Home, with every request the engine was sent answered. Its apps' host waits on an
/// engine that never answers, so the launcher's answers are the test's (`launcher`).
fn shell_on(name: &str, profile: Option<&str>) -> Fixture {
    let mut f = Fixture::on(name, profile);
    f.engine.answer(); // session.hello
    f.pump();
    settle(&mut f);
    f.screen.frame();
    f
}

fn settle(f: &mut Fixture) -> Vec<Value> {
    let mut asked = vec![];
    f.drain();
    while let Some(r) = f.engine.try_request(Duration::from_millis(60)) {
        f.reply(&r, json!({"result": {}}));
        asked.push(r);
        f.drain();
    }
    asked
}

/// The apps' host hands the shell the answer to Home's request `n`, counted from 1.
fn answered(n: u64, answer: Result<Value, &str>) {
    let token = (1u64 << 63) + n;
    let params = match answer {
        Ok(v) => json!({"token": token, "result": v.as_str().map_or_else(|| v.to_string(), String::from)}),
        Err(e) => json!({"token": token, "error": e}),
    };
    shell::dispatch(Event::Notification { method: "oscairn.app.answered".into(), params });
}

fn looper() -> (&'static str, Value) {
    ("looper", json!({"format": "oscairn.app", "version": 1, "id": "com.example.looper", "name": "Looper", "builds": {platform(): "program"}, "offers": [{"action": "com.example.loop"}],
        "cards": [{"title": "Loop", "lines": ["4 bars"], "actions": [{"label": "Record loop", "action": "com.example.loop"}]}]}))
}

fn performance_card() -> Value {
    json!({"title": "Dusk Choir", "lines": ["Verse"], "actions": [{"label": "Play", "action": "oscairn.open", "argument": "oscairn.performance"}, {"label": "Previous scene", "action": "x", "enabled": false}]})
}

const SLEEPS: &str = "#!/bin/sh\nexec sleep 60\n";

// Home shows the cards the launcher describes over the tiles, and each action is reached and done with the dial alone; the
// launcher itself has no tile. Its action to open an app opens it.
#[test]
fn the_launchers_cards_are_reached_and_pressed_with_the_dial() {
    let _place = Place::new("cards", SLEEPS, &[looper()]);
    let mut f = shell_on("launcher-cards", None);
    let ui = f.screen.ui.clone_strong();
    let tiles: Vec<String> = home(&ui).get_tiles().iter().map(|t| t.name.to_string()).collect();
    assert_eq!(tiles, ["Performance", "Library", "Setlist", "Recordings", "Settings", "Looper"], "the launcher is no tile");
    assert_eq!((home(&ui).get_mode(), cards(&ui).len()), (0, 0), "not answered yet: the tiles, no list");
    answered(1, Ok(json!({"revision": 1, "cards": [performance_card(), {"app": "com.example.looper", "title": "Loop", "actions": [{"label": "Record loop", "action": "com.example.loop"}]}]})));
    let shown = cards(&ui);
    assert_eq!(shown.iter().map(|c| (c.title.to_string(), c.state.to_string(), c.first)).collect::<Vec<_>>(), [("Dusk Choir".into(), "Verse".into(), 0), ("Loop".to_string(), String::new(), 2)]);
    let per_view = ui.get_home_per_view();
    f.screen.frame();
    f.screen.save("launcher-cards");
    turn(1);
    assert_eq!(on(&ui).as_deref(), Some("Play"));
    turn(3);
    assert!(on(&ui).is_none() && home(&ui).get_tiles().row_data(0).unwrap().cursor, "past the last action is the first tile");
    turn(-3);
    assert_eq!(on(&ui).as_deref(), Some("Play"));
    turn(-1);
    assert!(on(&ui).is_some() && !ui.global::<Bar>().get_back_cursor() && ui.global::<Theme>().get_bar_cursor(), "up from the first action is the top bar");
    shell::act(Action::Move { pane: Some(2), by: 9 }); // past its end: Home's again
    shell::act(Action::Confirm(None));
    assert_eq!(ui.get_screen(), S::Play as i32, "Play opened the Performance app");
    shell::goto(S::Home);
    assert_eq!((cards(&ui).len(), on(&ui)), (2, None), "Home is as it was, the cursor gone with its screen");
    // Its own list when there is not the room: never less than a row of tiles.
    assert!(per_view >= 1);
}

// The launcher gone (killed, hung, refused its memory) is Home as a plain list of the apps, with no question and no
// alarm; it is asked again a while later, and its cards come back with the person's own view.
#[test]
fn without_the_launcher_home_is_the_shells_own_list_until_it_is_back() {
    let _place = Place::new("gone", SLEEPS, &[]);
    let mut f = shell_on("launcher-gone", None);
    let ui = f.screen.ui.clone_strong();
    answered(1, Ok(json!({"revision": 1, "cards": [performance_card()]})));
    turn(1);
    assert_eq!((home(&ui).get_mode(), cards(&ui).len(), on(&ui).as_deref()), (0, 1, Some("Play")));
    let mut token = 1;
    for bad in [Err("Launcher stopped (signal 9)"), Ok(json!("")), Ok(json!("not json")), Ok(json!({"revision": 0, "cards": []})), Ok(json!({"revision": 2, "cards": "none"})), Ok(json!([1]))] {
        token += 1;
        answered(token, bad.clone());
        assert_eq!((home(&ui).get_mode(), cards(&ui).len()), (2, 0), "a list, no cards: {bad:?}");
        assert!(!ui.global::<NoticeState>().get_open() && ui.get_engine().is_empty(), "nothing over the screen: {bad:?}");
        assert!(home(&ui).get_tiles().row_data(0).unwrap().cursor, "the cursor is on the first app");
        // Back: asked again once its time has passed.
        std::thread::sleep(Duration::from_millis(1100));
        slint::platform::update_timers_and_animations();
        token += 1;
        answered(token, Ok(json!({"revision": 1, "cards": [performance_card()]})));
        assert_eq!((home(&ui).get_mode(), cards(&ui).len()), (0, 1), "the tiles and the card again after {bad:?}");
    }
    // An old request's answer changes nothing.
    answered(1, Err("late"));
    assert_eq!((home(&ui).get_mode(), cards(&ui).len()), (0, 1));
    // Memory for it only if the next song is let go: never a question, the song stays.
    shell::dispatch(Event::Notification { method: "oscairn.app.offer".into(), params: json!({"app": LAUNCHER, "name": "Launcher", "reason": "needs memory"}) });
    assert!(!ui.global::<NoticeState>().get_open());
    // The engine gone: the tiles alone.
    f.engine.writer.shutdown(std::net::Shutdown::Both).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while ui.get_engine().is_empty() && Instant::now() < until {
        f.drain();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!((home(&ui).get_mode(), cards(&ui).len()), (0, 0));
}

// Another launcher chosen in Settings (apps.json) is Home's as soon as Home shows again, with no package changed.
#[test]
fn another_launcher_chosen_is_asked_once_home_shows_again() {
    let other = json!({"format": "oscairn.app", "version": 1, "id": "com.example.home", "name": "Other", "builds": {platform(): "program"}, "offers": [{"action": HOME}]});
    let place = Place::new("chosen", SLEEPS, &[("other", other)]);
    let f = shell_on("launcher-chosen", None);
    let ui = f.screen.ui.clone_strong();
    answered(1, Ok(json!({"revision": 1, "cards": [performance_card()]})));
    shell::goto(S::Settings);
    shell::goto(S::Home);
    assert_eq!(cards(&ui).len(), 1, "nothing chosen: Oscairn's own, its cards kept");
    shell::goto(S::Settings);
    std::fs::create_dir_all(place.0.join("config")).unwrap();
    std::fs::write(place.0.join("config/apps.json"), json!({"defaults": {HOME: "com.example.home"}}).to_string()).unwrap();
    shell::goto(S::Home);
    assert_eq!((cards(&ui).len(), home(&ui).get_mode()), (0, 0), "the other's, which has not answered yet");
}

// A card is another process's word: its action goes to the app it names only for what that app's manifest offers.
#[test]
fn a_cards_action_reaches_only_what_an_app_offers() {
    let _place = Place::new("offers", SLEEPS, &[looper()]);
    let f = shell_on("launcher-offers", None);
    let ui = f.screen.ui.clone_strong();
    let act = |label: &str, action: &str, argument: &str| json!({"label": label, "action": action, "argument": argument});
    answered(1, Ok(json!({"revision": 1, "cards": [
        {"app": "com.example.looper", "title": "Loop", "actions": [act("Erase", "app.close", ""), act("Record", "com.example.loop", "")]},
        {"title": "Own", "actions": [act("Gone", "oscairn.open", "com.nobody")]},
    ]})));
    let notice = || {
        let said = ui.global::<Bar>().get_notice().to_string();
        ui.global::<Bar>().set_notice("".into());
        said
    };
    home(&ui).invoke_card_tapped(0);
    assert_eq!(notice(), "The app does not offer that");
    home(&ui).invoke_card_tapped(2);
    assert_eq!(notice(), "That app is not installed");
    home(&ui).invoke_card_tapped(1);
    assert_eq!(notice(), "", "offered: sent");
    answered(3, Err("Looper stopped (exit 1)")); // the second was the next request for the cards
    assert_eq!(notice(), "Looper stopped (exit 1)");
    home(&ui).invoke_card_tapped(99);
    home(&ui).invoke_card_tapped(-4);
}

// The cards are over the tiles at every size: the tiles keep a row, nothing of either is outside the window.
#[test]
fn the_cards_leave_room_for_the_tiles() {
    let _place = Place::new("sizes", SLEEPS, &[]);
    for (w, h, scale) in [(1280, 720, 1.55f32), (1280, 720, 1.), (800, 480, 1.), (720, 1280, 1.)] {
        let mut f = shell_on("launcher-sizes", None);
        let ui = f.screen.ui.clone_strong();
        f.screen.resize(w, h);
        f.screen.set_scale(scale);
        f.screen.frame();
        answered(1, Ok(json!({"revision": 1, "cards": vec![performance_card(); 4]})));
        f.screen.frame();
        assert_eq!(cards(&ui).len(), 4.min(ui.get_home_card_room() as usize), "{w}x{h} at {scale}");
        assert!(ui.get_home_view() >= 1000, "{w}x{h} at {scale}: a row of tiles is whole, {}", ui.get_home_view());
        turn(1);
        shell::act(Action::End(1));
        f.screen.frame();
        assert!(home(&ui).get_tiles().row_data(4).unwrap().cursor);
        f.screen.save(&format!("launcher-{w}x{h}-{scale}"));
        shell::drop_apps_host();
    }
}

/// The shell on the real engine.
struct Real {
    screen: Screen,
    events: mpsc::Receiver<Event<Request>>,
}

impl Real {
    fn until(&mut self, what: &str, done: impl Fn(&Shell) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(&self.screen.ui) {
            assert!(Instant::now() < deadline, "not in 30 s: {what}; {:?}", cards(&self.screen.ui));
            slint::platform::update_timers_and_animations();
            while let Ok(e) = self.events.try_recv() {
                shell::dispatch(e);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn pid(root: &Path) -> libc::pid_t {
    std::fs::read_to_string(root.join("pid")).unwrap().trim().parse().unwrap()
}

// The launcher itself, end to end: Home's card is the open Performance's and follows it, its scene is stepped with the
// dial; killed, Home is the shell's list, the engine plays on, and the launcher comes back.
#[test]
fn the_launcher_killed_leaves_the_list_and_the_sound_and_comes_back() {
    let Some(engine) = RealEngine::start("launcher", &[]) else {
        eprintln!("the_launcher_killed_leaves_the_list_and_the_sound_and_comes_back: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    engine.call("session.hello", json!({})); // the engine listens
    let me = std::env::current_exe().unwrap();
    let pid_file = std::env::temp_dir().join(format!("oscairn-ui-launcher-real-{}/pid", std::process::id()));
    let script = format!("#!/bin/sh\necho $$ > '{}'\nexec '{}' --exact tests::launcher::the_launchers_program --nocapture\n", pid_file.display(), me.display());
    let place = Place::new("real", &script, &[]);
    let screen = Screen::new();
    let (tx, events) = mpsc::channel();
    shell::start(0, &screen.ui, engine.socket.clone(), &crate::profile::Profile::load(Some("fantom-07")).unwrap(), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    let mut r = Real { screen, events };
    r.until("the Performance's card", |ui| cards(ui).len() == 1);
    assert_eq!(cards(&r.screen.ui)[0].title, "Untitled");
    engine.call("scenes.add", json!({"name": "Verse"}));
    engine.call("scenes.add", json!({"name": "Chorus"}));
    engine.call("graph.commit", json!({}));
    r.until("the scenes", |ui| cards(ui).first().is_some_and(|c| c.state.starts_with("Chorus") && c.actions.row_count() == 3));
    turn(1);
    turn(1);
    if on(&r.screen.ui).as_deref() == Some("Play") {
        turn(1);
    }
    assert_eq!(on(&r.screen.ui).as_deref(), Some("Previous scene"));
    shell::act(Action::Confirm(None));
    r.until("the scene before", |ui| cards(ui).first().is_some_and(|c| c.state.starts_with("Verse")));
    // Killed while a key is held.
    let held = || {
        let status = engine.call("session.status", json!({}));
        let mut keys: Vec<i64> = status["heldNotes"].as_array().into_iter().flatten().flat_map(|h| h["keys"].as_array().unwrap().clone()).filter_map(|k| k.as_i64()).collect();
        keys.sort();
        keys
    };
    let holds = |want: &[i64]| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while held() != want {
            assert!(Instant::now() < deadline, "the engine holds {:?}, not {want:?}", held());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    // One connection for both keys, open to the end: the engine lets go of what a client that leaves holds (#328).
    let keys = UnixStream::connect(&engine.socket).unwrap();
    let press = |key: i64| {
        use std::io::Write;
        writeln!(&keys, "{}", json!({"jsonrpc": "2.0", "id": key, "method": "notes.send", "params": {"on": true, "key": key}})).unwrap()
    };
    press(60);
    holds(&[60]);
    let first = pid(&place.0);
    // SAFETY: the launcher this test started, by the process ID it wrote.
    assert_eq!(unsafe { libc::kill(first, libc::SIGKILL) }, 0);
    r.until("the shell's list", |ui| home(ui).get_mode() == 2 && cards(ui).is_empty());
    assert_eq!(home(&r.screen.ui).get_tiles().row_count(), 5, "every app is on it");
    press(64);
    holds(&[60, 64]); // the blocks go on being rendered, the first key's note among them
    r.until("the launcher back", |ui| home(ui).get_mode() == 0 && cards(ui).first().is_some_and(|c| c.state.starts_with("Verse")));
    assert_ne!(pid(&place.0), first, "a new one");
    assert!(!r.screen.ui.global::<SwitcherState>().get_open() && !r.screen.ui.global::<KeyboardState>().get_open());
}
