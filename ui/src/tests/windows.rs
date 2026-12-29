// SPDX-License-Identifier: AGPL-3.0-or-later
//! The desktop's windows (#25, windows.rs): in multi-window mode Home is a window and each app opens in one of its own, once,
//! closed on its own; another app's screen shows in that app's window; menus and questions land over the window that asked.
//! Single-window mode and a device keep every app a screen in the one shell. Each app window talks to a fake engine of its
//! own here, as it has a connection of its own in the program.

use super::settings_fake::Settings as Fake;
use super::settings_shell::Shelf;
use super::*;
use crate::shell::Screen;
use crate::windows;
use crate::{MenuState, NoticeState, PartState};
use serde_json::Value;
use std::time::Duration;

struct Desk {
    s: Shelf,
    listener: UnixListener,
    engines: Vec<FakeEngine>,
    events: mpsc::Receiver<(usize, Event<Request>)>,
    /// What the app windows asked their engines, in order: method and params.
    asked: Vec<(String, Value)>,
    /// What the app windows' engines answer `edit.history`, `edit.undo` and `edit.redo`.
    history: Value,
}

impl Desk {
    /// Home's window on a computer's profile, in multi-window mode.
    fn new(name: &str) -> Desk {
        let s = Shelf::on(name, None, Fake::new());
        let path = std::env::temp_dir().join(format!("oscairn-ui-windows-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let (tx, events) = mpsc::channel();
        windows::post_to(tx);
        windows::set_up(path, &crate::profile::Profile::load(None).unwrap(), &s.ui());
        Desk { s, listener, engines: vec![], events, asked: vec![], history: json!({"undo": "", "redo": ""}) }
    }

    fn home(&self) -> Shell {
        self.s.ui()
    }

    /// Home's tile of an app tapped, and every window's engine answered.
    fn tap(&mut self, name: &str) {
        let home = self.home();
        home.global::<HomeState>().invoke_tapped(tile_of(&home, name));
        self.serve();
    }

    /// Answers what every window asks until all are quiet.
    fn serve(&mut self) {
        let mut quiet = 0;
        while quiet < 3 {
            self.s.serve();
            let mut busy = false;
            while let Ok((stream, _)) = self.listener.accept() {
                stream.set_nonblocking(false).unwrap();
                self.engines.push(FakeEngine::new(stream));
                busy = true;
            }
            for e in &mut self.engines {
                while let Some(r) = e.try_request(Duration::from_millis(20)) {
                    busy = true;
                    self.asked.push((r["method"].as_str().unwrap_or_default().to_string(), r["params"].clone()));
                    let result = match r["method"].as_str().unwrap_or_default() {
                        "edit.history" | "edit.undo" | "edit.redo" => self.history.clone(),
                        method => answer(method),
                    };
                    e.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": r["id"], "result": result})));
                }
            }
            while let Ok((id, event)) = self.events.recv_timeout(Duration::from_millis(20)) {
                shell::dispatch_in(id, event);
                busy = true;
            }
            slint::platform::update_timers_and_animations();
            quiet = if busy { 0 } else { quiet + 1 };
        }
    }
}

/// What a quiet engine answers an app window.
fn answer(method: &str) -> Value {
    match method {
        "graph.get" => play_graph(),
        "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
        "performance.reopen" => json!({"notice": ""}),
        "memory.state" => json!({"recent": [{"app": "oscairn.library", "letGo": false}, {"app": "oscairn.performance", "letGo": false}]}),
        "library.query" => json!({"items": [], "total": 0}),
        "packages.installed" => json!({"packages": []}),
        "transport.get" => json!({"playing": false, "tempo": 120.0, "beat": 0, "clockSource": "internal", "clockOutputs": []}),
        _ => json!({}),
    }
}

fn same(a: &Shell, b: &Shell) -> bool {
    std::ptr::eq(a.window(), b.window())
}

fn shown(id: usize) -> Option<i32> {
    windows::window(id).filter(|w| w.window().is_visible()).map(|w| w.get_screen())
}

// The Performance tile opens the Performance app in a window of its own while Home stays Home; a second tap brings the same
// window forward with the screen it was on; the close box hides it without ending the program, and it opens again on Play.
#[test]
fn an_app_opens_in_a_window_of_its_own_once() {
    let mut d = Desk::new("win-once");
    d.tap("Performance");
    let window = windows::window(1).expect("the Performance window was made");
    assert_eq!((d.home().get_screen(), shown(1)), (0, Some(3)), "Home stays Home, the window shows Play");
    assert_eq!(title(&window), "Grand  ·  Chorus", "the window's own engine connection read the Performance");
    shell::go_in(1, Screen::Parts);
    d.serve();
    d.tap("Performance");
    assert!(same(&windows::window(1).unwrap(), &window), "not made again");
    assert_eq!(shown(1), Some(9), "brought forward on the screen it was on");
    window.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
    d.serve();
    assert!(!window.window().is_visible() && !shell::quit_done());
    assert!(d.home().window().is_visible() && d.home().get_screen() == 0);
    d.tap("Performance");
    assert!(same(&windows::window(1).unwrap(), &window));
    assert_eq!(shown(1), Some(3), "opened again on its first screen");
    // Back from its first screen closes it the same way.
    assert!(window.invoke_key(slint::SharedString::from(slint::platform::Key::Escape)));
    assert!(!window.window().is_visible() && !shell::quit_done());
}

// Every app has its own window, all open at once beside Home, each closed on its own.
#[test]
fn every_app_has_a_window_of_its_own() {
    let mut d = Desk::new("win-every");
    for name in ["Performance", "Library", "Setlist", "Settings", "Recordings"] {
        d.tap(name);
    }
    assert_eq!(d.home().get_screen(), 0);
    assert_eq!((1..windows::COUNT).map(shown).collect::<Vec<_>>(), [Some(3), Some(13), Some(1), Some(14), Some(16)]);
    windows::window(2).unwrap().window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
    d.serve();
    assert_eq!((1..windows::COUNT).map(shown).collect::<Vec<_>>(), [Some(3), None, Some(1), Some(14), Some(16)]);
    assert!(d.home().window().is_visible() && !shell::quit_done());
}

// The Setlist's Play shows the Performance in the Performance app's window; the Setlist window stays the Setlist.
#[test]
fn another_apps_screen_shows_in_that_apps_window() {
    let mut d = Desk::new("win-elsewhere");
    d.tap("Setlist");
    assert_eq!((shown(1), shown(3)), (None, Some(1)));
    shell::go_in(3, Screen::Play);
    d.serve();
    assert_eq!((shown(1), shown(3), d.home().get_screen()), (Some(3), Some(1), 0));
}

// A menu opens over the window whose screen asked for it, and the quit question over Home's window, not over an app's.
#[test]
fn sheets_land_over_the_window_that_asked() {
    let mut d = Desk::new("win-sheets");
    d.tap("Settings");
    let settings = windows::window(4).unwrap();
    settings.global::<crate::SettingsState>().invoke_show_page(1);
    d.serve();
    settings.global::<MenuState>().set_rows_per_view(20);
    settings.global::<PartState>().invoke_tapped(0);
    d.serve();
    assert!(settings.global::<MenuState>().get_open(), "the menu is over the Settings window");
    assert!(!d.home().global::<MenuState>().get_open(), "and not over Home's");
    d.tap("Performance");
    shell::quit_requested();
    let r = loop {
        let r = d.s.f.engine.request();
        if r["method"] == "performance.info" {
            break r;
        }
        d.s.f.reply(&r, json!({"result": {}}));
    };
    d.s.f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}}));
    assert_eq!(d.home().global::<NoticeState>().get_title().as_str(), "Save changes to Grand before quitting?");
    assert!(d.home().global::<NoticeState>().get_open());
    assert!(!windows::window(1).unwrap().global::<NoticeState>().get_open(), "not over the Performance window");
}

// The top bar's Home in an app window brings Home's window forward and leaves the app window open where it was.
#[test]
fn home_in_an_app_window_brings_home_forward() {
    let mut d = Desk::new("win-home");
    d.tap("Library");
    windows::window(2).unwrap().global::<Bar>().invoke_home();
    d.serve();
    assert_eq!((shown(2), d.home().get_screen()), (Some(13), 0));
    assert!(d.home().window().is_visible());
}

// Single-window mode (`--single-window`: nothing set up) on a computer: every app is a screen in the one window, Settings too,
// and no window is made.
#[test]
fn single_window_mode_keeps_every_app_a_screen() {
    let mut s = Shelf::on("win-single", None, Fake::new());
    let ui = s.ui();
    for (name, screen) in [("Performance", 3), ("Library", 13), ("Setlist", 1), ("Settings", 14), ("Recordings", 16)] {
        // (Not served: Play's meters keep a quiet engine busy; the screen is shown at once.)
        ui.global::<HomeState>().invoke_tapped(tile_of(&ui, name));
        assert_eq!(ui.get_screen(), screen, "{name}");
        shell::goto(Screen::Home);
    }
    s.serve();
    assert!(!windows::multi() && (1..windows::COUNT).all(|id| windows::window(id).is_none()));
}

// Pictures of the windows, for a look by eye: Home's, and the Performance and Library apps' own.
#[test]
fn pictures_of_the_windows() {
    let mut d = Desk::new("win-shots");
    d.tap("Performance");
    let mut performance = super::Screen::adopt(windows::window(1).unwrap(), W, H);
    d.tap("Library");
    let mut library = super::Screen::adopt(windows::window(2).unwrap(), W, H);
    d.serve();
    d.s.f.screen.frame();
    png(&d.s.f.screen, "windows-home");
    for (s, name) in [(&mut performance, "performance"), (&mut library, "library")] {
        s.frame();
        png(s, &format!("windows-{name}"));
    }
}

// Each app's window is titled with the app's name and resizes down to the least size, where every screen is drawn for a look
// by eye (target/screens/least-*.png).
#[test]
fn each_window_is_titled_and_has_a_least_size() {
    let (w, h) = (windows::LEAST.0 as usize, windows::LEAST.1 as usize);
    let mut d = Desk::new("win-least");
    let mut shots = vec![];
    for (id, name) in [(1, "Performance"), (2, "Library"), (3, "Setlist"), (4, "Settings"), (5, "Recordings")] {
        d.tap(name);
        let ui = windows::window(id).unwrap();
        assert_eq!(ui.get_window_title().as_str(), name);
        assert_eq!((ui.get_least_width(), ui.get_least_height()), windows::LEAST, "{name}");
        shots.push((super::Screen::adopt(ui, w, h), name.to_lowercase()));
    }
    d.serve();
    for (s, name) in &mut shots {
        s.frame();
        png(s, &format!("least-{name}"));
    }
    // The Performance app's other screens in its window at the same size.
    for (screen, name) in [(Screen::Parts, "parts"), (Screen::Mixer, "mixer"), (Screen::Routing, "routing")] {
        shell::go_in(1, screen);
        d.serve();
        let s = &mut shots[0].0;
        s.frame();
        png(s, &format!("least-performance-{name}"));
    }
}

// Opening an app's window tells the engine that app is in front (apps.front, so it lets go the one used longest ago first);
// bringing it forward again (Home's tile, a click on it: `fronted`) says so again, as another app may have come in between.
#[test]
fn an_app_window_in_front_tells_the_engine() {
    let mut d = Desk::new("win-front");
    // (The fake engines keep apps.front aside; a window just made may say it twice, as it opens and as it connects.)
    let fronts = |d: &mut Desk| {
        let mut asked: Vec<String> = d.engines.iter_mut().flat_map(|e| e.fronts.drain(..)).collect();
        asked.dedup();
        asked
    };
    d.tap("Performance");
    assert_eq!(fronts(&mut d), ["oscairn.performance"], "opened");
    d.tap("Library");
    assert_eq!(fronts(&mut d), ["oscairn.library"]);
    d.tap("Performance");
    assert_eq!(fronts(&mut d), ["oscairn.performance"], "brought forward");
    shell::fronted(2);
    d.serve();
    assert_eq!(fronts(&mut d), ["oscairn.library"], "clicked");
}

// The engine started again or given up (`engine_changed`): every open window works out its chip and banner again, not
// only Home's.
#[test]
fn every_window_follows_the_engine_changing() {
    let mut d = Desk::new("win-engine");
    for name in ["Performance", "Library", "Setlist", "Settings", "Recordings"] {
        d.tap(name);
    }
    let all: Vec<Shell> = std::iter::once(d.home()).chain((1..windows::COUNT).map(|id| windows::window(id).unwrap())).collect();
    for ui in &all {
        ui.set_engine("stale".into());
    }
    shell::engine_changed();
    assert_eq!(all.iter().map(|ui| ui.get_engine().to_string()).collect::<Vec<_>>(), vec![String::new(); windows::COUNT]);
}

// The app switcher (#274) in an app's window: another app chosen comes forward in its own window, as it was; closed, its
// window goes away; and closing the app of the window asked hides that one.
#[test]
fn the_switcher_opens_and_closes_apps_in_their_windows() {
    let mut d = Desk::new("win-switcher");
    d.tap("Performance");
    shell::go_in(1, Screen::Mixer);
    d.tap("Library");
    let library = windows::window(2).unwrap();
    let open = |d: &mut Desk| {
        library.global::<crate::SwitcherState>().set_rows_view(20_000); // no frame is drawn here to say what fits
        library.global::<Bar>().invoke_apps_tapped();
        d.serve();
        assert!(library.global::<crate::SwitcherState>().get_open());
        assert!(!d.home().global::<crate::SwitcherState>().get_open(), "over the window that asked alone");
    };
    open(&mut d);
    library.global::<crate::SwitcherState>().invoke_tapped(1, 0); // Performance
    d.serve();
    assert!(!library.global::<crate::SwitcherState>().get_open());
    assert_eq!((shown(1), shown(2)), (Some(10), Some(13)), "on the screen it was on, the Library's window as it was");
    open(&mut d);
    library.global::<crate::SwitcherState>().invoke_tapped(1, 2);
    d.serve();
    assert_eq!((shown(1), shown(2)), (None, Some(13)), "closed: its window is hidden");
    library.global::<crate::SwitcherState>().invoke_tapped(0, 2);
    d.serve();
    assert_eq!((shown(1), shown(2)), (None, None));
    assert!(d.home().window().is_visible() && !shell::quit_done());
}

// A hidden app window stops following the engine's status (up to four a second) and follows it again when shown.
#[test]
fn a_hidden_window_stops_following_the_status() {
    let mut d = Desk::new("win-status");
    let status = |d: &mut Desk| {
        // (A window just made may say it twice: once as it opens and once as its connection comes.)
        let mut asked: Vec<String> = d.asked.drain(..).filter(|(m, p)| m.ends_with("subscribe") && p["topics"].as_array().is_some_and(|t| t.contains(&json!("status")))).map(|(m, _)| m).collect();
        asked.dedup();
        asked
    };
    d.tap("Library");
    assert_eq!(status(&mut d), ["subscribe"], "shown");
    windows::window(2).unwrap().window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
    d.serve();
    assert_eq!(status(&mut d), ["unsubscribe"], "hidden");
    d.tap("Library");
    assert_eq!(status(&mut d), ["subscribe"], "shown again");
}

// Each window opens at the size it was left at, from the places' file; one with no place kept opens as before, and what a
// window is kept at is its own.
#[test]
fn a_window_opens_where_it_was_left() {
    let mut d = Desk::new("win-places");
    windows::places_from(r#"{"oscairn.library": {"x": 40, "y": 60, "width": 1111, "height": 777}, "oscairn.settings": {"width": 1, "height": 1}}"#);
    for name in ["Library", "Settings", "Setlist"] {
        d.tap(name);
    }
    let size = |id| {
        let ui = windows::window(id).unwrap();
        let s = ui.window().size().to_logical(ui.window().scale_factor());
        (s.width, s.height)
    };
    assert_eq!(size(2), (1111., 777.));
    assert_eq!(size(4), windows::LEAST, "no smaller than the least size");
    assert!(size(3) != size(2) && size(3) != size(4), "the Setlist has no place of its own");
}

// The Edit menu's Undo and Redo are the window in front's: offered as its top bar offers them, and sent on its connection.
#[test]
fn the_edit_menu_is_the_window_in_fronts() {
    let mut d = Desk::new("win-edit");
    d.history = json!({"undo": "Volume", "redo": ""});
    d.tap("Performance");
    let performance = windows::window(1).unwrap();
    let undone = |d: &mut Desk| {
        d.serve();
        d.asked.drain(..).map(|(m, _)| m).filter(|m| m == "edit.undo" || m == "edit.redo").collect::<Vec<_>>()
    };
    windows::history(false);
    assert!(!windows::offers_history(false) && undone(&mut d).is_empty(), "no window has the focus");
    windows::focused(1, &performance.as_weak(), true);
    assert_eq!((windows::offers_history(false), windows::offers_history(true)), (true, false));
    windows::history(true);
    assert!(undone(&mut d).is_empty(), "nothing to redo");
    windows::history(false);
    assert_eq!(undone(&mut d), ["edit.undo"]);
    // Home takes the focus, whose bar has neither; the Performance window losing it after that changes nothing.
    windows::focused(0, &d.home().as_weak(), true);
    windows::focused(1, &performance.as_weak(), false);
    assert!(!windows::offers_history(false));
    windows::focused(1, &performance.as_weak(), true);
    assert!(windows::offers_history(false));
    windows::focused(1, &performance.as_weak(), false);
    assert!(!windows::offers_history(false), "none in front");
}

// #992: on a computer with windows the top bar's keys icon opens the playing keyboard in a wide window of its own, five
// octaves (C1–C6), the window it was opened from left uncovered; closing it by its close box lets every note go, the held
// and the sustained, and the icon opens the same window again and closes it.
#[test]
fn the_keys_icon_opens_a_keyboard_window_and_closing_it_lets_every_note_go() {
    use crate::PianoState;
    let mut d = Desk::new("win-keys");
    d.tap("Performance");
    let mut desktop = super::Screen::adopt(windows::window(1).unwrap(), W, H);
    let play = windows::window(1).unwrap();
    assert!(play.global::<Bar>().get_keys_button(), "a computer offers the keyboard");
    play.global::<Bar>().invoke_keys_tapped();
    d.serve();
    let keys = shell::piano_window_in(1).expect("the keyboard's own window");
    let mut pop = super::Screen::adopt(keys.clone_strong(), 1200, 280);
    assert!(keys.get_piano_window() && keys.global::<PianoState>().get_open());
    assert_eq!(keys.get_window_title().as_str(), "On-screen keyboard");
    assert!(!play.global::<PianoState>().get_open(), "no drawer over the Performance's window");
    assert!(play.global::<Bar>().get_keys_open(), "the icon is lit while it is open");
    let state = keys.global::<PianoState>();
    assert_eq!((state.get_keys().row_count(), state.get_range().to_string()), (61, "C1–C6".to_string()));
    // Middle C held, E played and let go under Sustain.
    state.invoke_key_down(36, 0.5);
    state.invoke_control(3);
    state.invoke_key_down(40, 0.5);
    state.invoke_key_up(40);
    d.serve();
    desktop.frame();
    png(&desktop, "992-desktop");
    pop.frame();
    png(&pop, "992-popout");
    let notes = |d: &Desk| d.asked.iter().filter(|a| a.0 == "notes.send").map(|a| (a.1["on"].as_bool().unwrap(), a.1["key"].as_u64().unwrap())).collect::<Vec<_>>();
    assert_eq!(notes(&d), vec![(true, 60), (true, 64)], "the sustained note keeps sounding");
    keys.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
    d.serve();
    assert_eq!(notes(&d)[2..], [(false, 60), (false, 64)], "closing lets the held and the sustained go");
    assert!(!keys.global::<PianoState>().get_open() && !play.global::<Bar>().get_keys_open());
    // The icon again: the same window, and a second tap closes it.
    play.global::<Bar>().invoke_keys_tapped();
    d.serve();
    assert!(keys.global::<PianoState>().get_open() && keys.window().is_visible());
    play.global::<Bar>().invoke_keys_tapped();
    d.serve();
    assert!(!keys.global::<PianoState>().get_open() && !keys.window().is_visible());
}

// #992: closing the app window a pop-out keyboard was opened from closes the keyboard too, its held and sustained notes
// let go.
#[test]
fn closing_its_app_window_closes_the_keyboard_window() {
    use crate::PianoState;
    let mut d = Desk::new("win-keys-owner");
    d.tap("Performance");
    let play = windows::window(1).unwrap();
    play.global::<Bar>().invoke_keys_tapped();
    d.serve();
    let keys = shell::piano_window_in(1).expect("the keyboard's own window");
    let state = keys.global::<PianoState>();
    state.invoke_key_down(36, 0.5);
    state.invoke_control(3);
    state.invoke_key_down(40, 0.5);
    state.invoke_key_up(40);
    d.serve();
    let notes = |d: &Desk| d.asked.iter().filter(|a| a.0 == "notes.send").map(|a| (a.1["on"].as_bool().unwrap(), a.1["key"].as_u64().unwrap())).collect::<Vec<_>>();
    assert_eq!(notes(&d), vec![(true, 60), (true, 64)]);
    play.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
    d.serve();
    assert_eq!(notes(&d)[2..], [(false, 60), (false, 64)], "closing the owner lets the held and the sustained go");
    assert!(!keys.global::<PianoState>().get_open() && !keys.window().is_visible(), "the pop-out hides with it");
}
