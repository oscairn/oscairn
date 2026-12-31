// SPDX-License-Identifier: AGPL-3.0-or-later
//! Waits the player expects: while a Performance opens the top bar shows "Loading NAME" (a chip with a bar that sweeps),
//! the slot being opened is marked, and nothing that reads as a fault is raised: no banner, no error in a screen's line
//! for the busy answers the engine gives meanwhile. The banner is for what nothing explains: no answer, a wait far past
//! its usual, a lost connection. At rest, and once the load has landed, nothing is drawn and nothing is asked.

use super::library::{footer, rows};
use super::library_shell::Shelf;
use super::*;
use crate::{NoticeState, PartState};
use std::time::Duration;

const NAMES: [&str; 12] = ["Harbor Lights", "Dusk Choir", "Paper Moons", "Glass Garden", "Slow Tide", "Northern Strings", "Amber Keys", "Copper Pad", "Quiet Brass", "Velvet Organ", "Salt Marsh", "Low Lantern"];

fn content() -> serde_json::Value {
    let performances: Vec<_> = NAMES.iter().enumerate().map(|(i, n)| json!({"id": format!("p{i}"), "name": n, "color": "", "path": format!("/lib/p{i}")})).collect();
    let slots: Vec<_> = NAMES.iter().enumerate().map(|(i, n)| json!({"id": format!("p{i}"), "name": n, "color": "", "label": ""})).collect();
    json!({
        "setlists": [{"id": "s1", "name": "Friday"}, {"id": "s2", "name": "Saturday"}],
        "performances": performances,
        "setlist": {"format": "oscairn.setlist", "version": 2, "info": {"id": "s1", "name": "Friday"}, "display": {"mode": "grid", "columns": 4, "rows": 3},
            "pages": [{"name": "Set 1", "slots": slots}]},
    })
}

/// The Setlist shown, its setlist read, the connection quiet.
fn on_setlist(name: &str) -> Fixture {
    let mut f = Fixture::new(name);
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(2); // Setlist
    f.serve(13, &content());
    f
}

fn loading(f: &Fixture) -> String {
    f.screen.ui.global::<Bar>().get_loading().to_string()
}

fn banner(f: &Fixture) -> String {
    f.screen.ui.get_engine().to_string()
}

fn opening(f: &Fixture) -> Vec<bool> {
    f.screen.ui.global::<SetlistState>().get_slots().iter().map(|s| s.opening).collect()
}

fn ok() -> serde_json::Value {
    json!({"result": {}})
}

/// Pictures of the screen as it is in the dark theme and in the light one, and of the part of the bar at `crop`, enlarged;
/// the theme the test had is put back.
fn shots(f: &mut Fixture, name: &str, crop: Rect) {
    for id in ["oscairn-dark", "oscairn-light"] {
        theme::apply(&f.screen.ui, &theme::chosen(&theme::Places::default(), id, ""));
        tick(f);
        png(&f.screen, &format!("{name}-{id}"));
        png_crop(&f.screen, &format!("{name}-chip-{id}"), crop, 3);
    }
    theme::apply(&f.screen.ui, &theme::chosen(&theme::Places::default(), "", ""));
    tick(f);
}

/// Frames while something animates; the animation is the window's to ask for, so a frame follows a tick.
fn tick(f: &mut Fixture) -> Option<Rect> {
    std::thread::sleep(Duration::from_millis(3)); // the animation clock is in milliseconds
    slint::platform::update_timers_and_animations();
    f.screen.frame()
}

// A slot chosen: the bar says "Loading NAME" from the moment it is asked until it has opened, the slot is marked, no
// banner. Another client's long request makes the engine refuse the load as busy: the load is asked again, nothing
// is raised, the chip stays. When it lands the chip goes, and the shell is as still as before: no frame, no request.
#[test]
fn a_switch_shows_the_chip_with_the_name_and_no_banner() {
    let mut f = on_setlist("loading-switch");
    assert_eq!((loading(&f), banner(&f)), (String::new(), String::new()));
    f.screen.frame();
    f.screen.frame();
    assert_eq!(f.screen.frame(), None, "before it: at rest");
    assert!(!f.screen.animating());
    f.screen.ui.global::<SetlistState>().invoke_tapped_slot(1);
    let load = f.engine.request();
    assert_eq!((load["method"].as_str(), load["params"]["id"].as_str()), (Some("library.load"), Some("p1")));
    assert_eq!((loading(&f), banner(&f)), ("Loading Dusk Choir".to_string(), String::new()), "asked: the chip names it, nothing is a fault");
    assert_eq!(opening(&f).iter().position(|o| *o), Some(1), "the slot being opened is marked");
    assert!(tick(&mut f).is_some(), "the bar sweeps while the wait lasts: a frame at every tick");
    assert!(f.screen.animating());
    shots(&mut f, "loading-setlist", (700, 0, 580, 56));
    // Busy, naming the long request (another client's load): asked again, quietly.
    f.reply(&load, json!({"error": {"code": -32009, "message": "The engine is busy (library.load); this did not run. Ask again when it is done.", "data": {"busy": "library.load", "ms": 900}}}));
    f.pump(); // the busy answer is heard before its reply: the shell has both now
    std::thread::sleep(crate::client::BUSY_RETRY + Duration::from_millis(50));
    slint::platform::update_timers_and_animations();
    let again = f.engine.request();
    assert_eq!((again["method"].as_str(), again["params"]["id"].as_str()), (Some("library.load"), Some("p1")));
    assert_eq!((loading(&f), banner(&f), f.screen.ui.global::<Bar>().get_notice().to_string()), ("Loading Dusk Choir".to_string(), String::new(), String::new()), "a busy answer raises nothing");
    f.reply(&again, ok());
    assert_eq!((loading(&f), banner(&f)), (String::new(), String::new()), "it opened: the chip is gone");
    assert!(opening(&f).iter().all(|o| !o));
    let prepare = f.engine.request();
    assert_eq!(prepare["method"], "performance.prepare", "the next one prepared");
    f.reply(&prepare, ok()); // it does not fit beside this one, nor does the previous
    let prepare = f.engine.request();
    assert_eq!(prepare["method"], "performance.prepare", "and the previous");
    f.reply(&prepare, ok());
    // Nothing moves any more: no frame, no animation, no request, not even a tick of the watchdog.
    f.screen.frame();
    f.screen.frame();
    assert_eq!(tick(&mut f), None, "no redraw after the wait ends");
    assert!(!f.screen.animating());
    assert_eq!(tick(&mut f), None);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(tick(&mut f), None);
    assert!(f.engine.try_request(Duration::from_millis(300)).is_none(), "nothing is asked at rest");
}

// Another client's load of a second: the Setlist's refused load is asked again at the client's own pace (100 ms), not at
// once, so the engine is asked about ten times, not hundreds; the chip and the slot's bar stay all along, nothing is said
// as a failure, and the load that lands ends it.
#[test]
fn a_load_refused_as_busy_is_asked_again_quietly_not_in_a_tight_loop() {
    let mut f = on_setlist("loading-retry");
    f.screen.ui.global::<SetlistState>().invoke_tapped_slot(1);
    let started = std::time::Instant::now();
    let mut asked = 0;
    let busy = json!({"error": {"code": -32009, "message": "busy", "data": {"busy": "library.load", "ms": 5}}});
    while started.elapsed() < Duration::from_millis(1000) {
        slint::platform::update_timers_and_animations();
        if let Some(r) = f.engine.try_request(Duration::from_millis(20)) {
            assert_eq!(r["method"], "library.load");
            asked += 1;
            f.reply(&r, busy.clone());
            f.pump(); // its busy event and then its reply: two events
        }
        assert_eq!((loading(&f).as_str(), banner(&f).as_str()), ("Loading Dusk Choir", ""));
        assert_eq!(opening(&f).iter().position(|o| *o), Some(1));
    }
    assert!((5..=14).contains(&asked), "{asked} loads asked in a second");
    assert!(!f.screen.ui.global::<Bar>().get_notice().contains("Did not open"));
    std::thread::sleep(Duration::from_millis(150));
    slint::platform::update_timers_and_animations();
    let last = f.engine.request();
    f.reply(&last, ok());
    assert_eq!(loading(&f), "");
}

// A wait far past what a load ever takes is the one case with a banner, in plain words, and the chip stays; when it
// ends both go.
#[test]
fn a_load_far_past_its_usual_says_so_in_plain_words() {
    let mut f = on_setlist("loading-long");
    shell::wait_limits(Duration::from_millis(300), Duration::from_millis(300));
    f.screen.ui.global::<SetlistState>().invoke_tapped_slot(1);
    let load = f.engine.request();
    std::thread::sleep(Duration::from_millis(100));
    slint::platform::update_timers_and_animations();
    assert_eq!(banner(&f), "", "not yet");
    std::thread::sleep(Duration::from_millis(500));
    slint::platform::update_timers_and_animations();
    let said = banner(&f);
    assert_eq!(said, "Opening Dusk Choir is taking much longer than usual. Wait for it, or restart the instrument if it never ends.");
    assert!(!said.contains("busy") && !said.to_lowercase().contains("waiting on engine"));
    assert_eq!(loading(&f), "", "one message at a time: the banner says it, the chip steps aside");
    assert!(tick(&mut f).is_some());
    shots(&mut f, "loading-long-wait", (0, 0, 1280, 160));
    f.reply(&load, ok());
    assert_eq!((loading(&f), banner(&f)), (String::new(), String::new()));
}

// A request nothing explains (reading the setlist: no load, no install) with no answer is the other banner.
#[test]
fn a_request_nothing_explains_gets_the_slow_to_answer_banner() {
    let mut f = on_setlist("loading-silent");
    shell::wait_limits(Duration::from_secs(30), Duration::from_millis(300));
    f.screen.ui.global::<SetlistState>().invoke_tapped_stop(0); // the setlist chooser
    f.screen.ui.global::<crate::SetlistPanelState>().invoke_tapped(1); // Saturday
    let get = f.engine.request();
    assert_eq!(get["method"], "setlists.get");
    assert_eq!((loading(&f), banner(&f)), (String::new(), String::new()), "a read is no wait the player expects");
    std::thread::sleep(Duration::from_millis(500));
    slint::platform::update_timers_and_animations();
    assert_eq!(banner(&f), "The sound engine is slow to answer. This screen catches up when it does; restart the instrument if it never does.");
    assert_eq!(loading(&f), "");
    let doc = content()["setlist"].clone();
    f.reply(&get, json!({"result": {"setlist": doc}}));
    assert_eq!(banner(&f), "");
}

// #1021: A legitimate Library / Package query in flight on the engine's control thread (e.g. a large collection)
// does not flash the alarming "slow to answer" banner — even if a non-expected waited request like `setlists.get`
// is queued behind it. Instead it shows a calm loading chip, clears once answered, and still escalates on a real
// disconnect or genuine extended stall.
#[test]
fn an_in_flight_library_query_shows_calm_loading_not_slow_banner() {
    let mut f = on_setlist("loading-library-query");
    shell::wait_limits(Duration::from_secs(30), Duration::from_millis(250));
    // Start a `setlists.get` (waited_on && !expected), then open Library so synchronous Library/Package queries are in flight.
    f.screen.ui.global::<SetlistState>().invoke_tapped_stop(0);
    f.screen.ui.global::<crate::SetlistPanelState>().invoke_tapped(1);
    let get = f.engine.request();
    assert_eq!(get["method"], "setlists.get");
    shell::goto(shell::Screen::Library);
    let mut lib_reqs = Vec::new();
    while let Some(r) = f.engine.try_request(Duration::from_millis(50)) {
        lib_reqs.push(r);
    }
    assert!(lib_reqs.iter().any(|r| r["method"] == "library.query"), "Library query in flight: {lib_reqs:?}");

    // Wait past NO_ANSWER (250 ms): must NOT flash the alarming slow-to-answer banner; shows calm loading chip instead.
    std::thread::sleep(Duration::from_millis(450));
    slint::platform::update_timers_and_animations();
    assert_eq!(banner(&f), "", "in-flight Library query must not trigger slow-to-answer fault banner");
    assert_eq!(loading(&f), "Loading library…", "calm loading chip shown while Library query runs");

    // Once the Library queries and setlists.get answer, both chip and banner are clear.
    for r in &lib_reqs {
        let result = match r["method"].as_str().unwrap_or_default() {
            "library.query" => json!({"items": [], "total": 0}),
            "library.libraries" => json!({"libraries": []}),
            "packages.installed" => json!({"packages": []}),
            "packages.preinstalled" => json!({"packages": []}),
            "plugins.compatibilityReport" => json!({"items": []}),
            _ => json!({}),
        };
        f.reply(r, json!({"result": result}));
    }
    let doc = content()["setlist"].clone();
    f.reply(&get, json!({"result": {"setlist": doc}}));
    assert_eq!((loading(&f), banner(&f)), (String::new(), String::new()));

    // A genuine disconnect while on Library still raises the lost-contact banner after LOST_GRACE.
    f.engine.writer.shutdown(std::net::Shutdown::Both).unwrap();
    // Drain any in-flight request failures plus Event::Lost.
    while loading(&f) != "Reconnecting…" && banner(&f).is_empty() {
        f.pump();
    }
    assert_eq!(banner(&f), "", "calm chip during reconnect grace");
    assert_eq!(loading(&f), "Reconnecting…");
    std::thread::sleep(Duration::from_millis(450));
    slint::platform::update_timers_and_animations();
    assert!(banner(&f).starts_with("Lost contact with the sound engine"), "real disconnect still warns: {}", banner(&f));
}

// #1021: When ONLY a Library query is in flight (no concurrent setlists.get), the watchdog still starts:
// after NO_ANSWER it shows the calm "Loading library…" chip with no fault banner, escalates to the long-wait
// banner if it genuinely stalls past LONG_WAIT, and clears once answered.
#[test]
fn library_query_alone_shows_calm_chip_then_escalates_on_long_stall() {
    let mut f = on_setlist("loading-library-alone");
    shell::wait_limits(Duration::from_millis(350), Duration::from_millis(200));
    shell::goto(shell::Screen::Library);
    let mut lib_reqs = Vec::new();
    while let Some(r) = f.engine.try_request(Duration::from_millis(40)) {
        lib_reqs.push(r);
    }
    assert!(lib_reqs.iter().any(|r| r["method"] == "library.query"), "Library query in flight: {lib_reqs:?}");

    // Past NO_ANSWER (200 ms): calm chip, no fault banner.
    std::thread::sleep(Duration::from_millis(300));
    slint::platform::update_timers_and_animations();
    assert_eq!(banner(&f), "", "no fault banner while Library query is within LONG_WAIT");
    assert_eq!(loading(&f), "Loading library…", "watchdog started for standalone Library query");

    // Past LONG_WAIT (350 ms after chip began): genuine stall escalates calmly.
    std::thread::sleep(Duration::from_millis(450));
    slint::platform::update_timers_and_animations();
    assert_eq!(banner(&f), "Loading the library is taking much longer than usual. Wait for it, or restart the instrument if it never ends.");
    assert_eq!(loading(&f), "", "chip steps aside once the long-wait banner takes over");

    // Answering the queries clears everything.
    for r in &lib_reqs {
        f.reply(r, json!({"result": {}}));
    }
    assert_eq!((loading(&f), banner(&f)), (String::new(), String::new()));
}

// Another client's load, named by the engine's busy answers and ended by `engine.busy`: "Loading a Performance" while
// no `performance.loading` names it (the C++ Session tells none); any other long request is "Working".
#[test]
fn another_clients_load_is_a_wait_too() {
    let mut f = on_setlist("loading-other");
    shell::dispatch(Event::Busy { method: "library.load".into() });
    assert_eq!((loading(&f), banner(&f)), ("Loading a Performance".to_string(), String::new()));
    shell::dispatch(Event::Notification { method: "engine.busy".into(), params: json!({"busy": false, "method": "library.load", "ms": 3000}) });
    assert_eq!(loading(&f), "");
    shell::dispatch(Event::Busy { method: "packages.install".into() });
    assert_eq!(loading(&f), "Working");
    shell::dispatch(Event::Notification { method: "engine.busy".into(), params: json!({"busy": false}) });
    assert_eq!((loading(&f), banner(&f)), (String::new(), String::new()));
    f.screen.frame();
    assert_eq!(tick(&mut f), None, "and the bar rests");
}

/// The engine's `performance.loading`, sent as it sends it, and heard.
fn tell(f: &mut Fixture, name: &str, step: &str, loaded: u32, total: u32) {
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "performance.loading", "params": {"name": name, "step": step, "loaded": loaded, "total": total}})));
    f.pump();
}

fn progress(f: &Fixture) -> f32 {
    f.screen.ui.global::<Bar>().get_loading_progress()
}

// Issue #20: the engine counts the plugins of the load the player asked for, and the chip's bar fills with them: still
// between two, sweeping only until the first is in, full until the chip goes. The next load starts with nothing counted.
#[test]
fn the_engines_progress_fills_the_chip() {
    let mut f = on_setlist("loading-counted");
    f.screen.ui.global::<SetlistState>().invoke_tapped_slot(1);
    let load = f.engine.request();
    tell(&mut f, "Dusk Choir", "preparing", 0, 4);
    tell(&mut f, "Dusk Choir", "plugins", 0, 4);
    assert_eq!((loading(&f).as_str(), progress(&f)), ("Loading Dusk Choir", -1.), "nothing counted yet: it sweeps");
    assert!(tick(&mut f).is_some());
    for (loaded, shown) in [(1, 0.25), (3, 0.75)] {
        tell(&mut f, "Dusk Choir", "plugins", loaded, 4);
        assert_eq!((loading(&f).as_str(), progress(&f), banner(&f).as_str()), ("Loading Dusk Choir", shown, ""));
        assert!(f.screen.frame().is_some(), "it moved");
        f.screen.frame();
        assert!(tick(&mut f).is_none_or(|r| r.1 > 56), "and is still until the next plugin; only the slot's own bar sweeps");
    }
    shots(&mut f, "loading-counted", (700, 0, 580, 56));
    tell(&mut f, "Dusk Choir", "opening", 4, 4);
    tell(&mut f, "Dusk Choir", "done", 4, 4);
    assert_eq!((loading(&f).as_str(), progress(&f)), ("Loading Dusk Choir", 1.), "full until the answer");
    f.reply(&load, ok());
    assert_eq!((loading(&f).as_str(), progress(&f)), ("", -1.));
}

// A load the player did not ask for here (another client's, or the last one at the start) has its own name and count.
// The player's own choice waiting behind it keeps its name, and a bar that does not claim the other's count.
#[test]
fn a_load_of_another_client_is_named_and_not_mistaken_for_the_players() {
    let mut f = on_setlist("loading-named");
    tell(&mut f, "Salt Marsh", "plugins", 1, 2);
    assert_eq!((loading(&f).as_str(), progress(&f)), ("Loading Salt Marsh", 0.5));
    f.screen.ui.global::<SetlistState>().invoke_tapped_slot(1);
    let load = f.engine.request();
    assert_eq!((loading(&f).as_str(), progress(&f)), ("Loading Dusk Choir", -1.));
    f.reply(&load, ok());
    assert_eq!((loading(&f).as_str(), progress(&f)), ("Loading Salt Marsh", 0.5));
    // Done, and the busy answer it gave not yet over: the same words until it is.
    shell::dispatch(Event::Busy { method: "library.load".into() });
    tell(&mut f, "Salt Marsh", "done", 2, 2);
    assert_eq!((loading(&f).as_str(), progress(&f)), ("Loading Salt Marsh", 1.));
    shell::dispatch(Event::Notification { method: "engine.busy".into(), params: json!({"busy": false, "method": "library.load", "ms": 3000}) });
    assert_eq!((loading(&f).as_str(), progress(&f)), ("", -1.));
    // Refused before a plugin loaded, with no busy answer given: over with its `done`.
    tell(&mut f, "Salt Marsh", "preparing", 0, 2);
    assert_eq!(loading(&f), "Loading Salt Marsh");
    tell(&mut f, "Salt Marsh", "done", 0, 2);
    assert_eq!(loading(&f), "");
    f.screen.frame();
    f.screen.frame();
    assert_eq!(tick(&mut f), None, "and the bar rests");
    // A lost connection: nothing is known to load any more.
    tell(&mut f, "Salt Marsh", "plugins", 1, 2);
    shell::dispatch(Event::Lost("closed".into()));
    shell::dispatch(Event::Connected);
    assert!(!loading(&f).contains("Salt Marsh"), "{}", loading(&f));
    assert_eq!(progress(&f), -1.);
}

// What does not come from a sound engine is drawn as well as it can be: no name is no Performance's, a count over its
// total is full, and one without a total sweeps.
#[test]
fn an_odd_progress_does_no_harm() {
    let mut f = on_setlist("loading-odd");
    tell(&mut f, "", "plugins", 1, 2);
    assert_eq!((loading(&f).as_str(), progress(&f)), ("", -1.));
    tell(&mut f, "Salt Marsh", "plugins", 9, 2);
    assert_eq!(progress(&f), 1.);
    tell(&mut f, "Salt Marsh", "plugins", 9, 0);
    assert_eq!((loading(&f).as_str(), progress(&f)), ("Loading Salt Marsh", -1.));
    shell::dispatch(Event::Notification { method: "performance.loading".into(), params: json!([]) });
    assert_eq!((loading(&f).as_str(), progress(&f)), ("", -1.));
}

// The Library: a press asks the engine through its chain; the chip names the row from the first answer to the last, the
// line under the list keeps its own words, and the busy answers are asked again. The question about unsaved changes is no
// wait: nothing has been asked of the engine until it is answered.
#[test]
fn the_library_shows_the_chip_while_a_performance_opens() {
    let mut s = Shelf::new("loading-library");
    let ui = s.ui();
    shell::goto(shell::Screen::Library);
    s.serve();
    ui.global::<PartState>().invoke_tapped(1); // Brass Corner
    let step = s.f.engine.request();
    assert_eq!(step["method"], "performance.info");
    s.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": step["id"], "error": {"code": -32009, "message": "busy", "data": {"busy": "library.load", "ms": 800}}})));
    s.f.pump();
    s.f.pump();
    assert_eq!((ui.global::<Bar>().get_loading().as_str(), ui.get_engine().as_str()), ("Loading Brass Corner", ""));
    assert_eq!(footer(&ui).0, "Opening Brass Corner...", "the line under the list is as it was");
    assert_eq!(rows(&ui).iter().filter(|r| r.busy).map(|r| r.label.to_string()).collect::<Vec<_>>(), ["Brass Corner"], "the row being opened has the bar");
    assert!(tick_shelf(&mut s).is_some());
    assert!(s.f.screen.animating());
    shots(&mut s.f, "loading-library", (300, 0, 700, 56));
    std::thread::sleep(Duration::from_millis(150));
    slint::platform::update_timers_and_animations();
    s.serve();
    assert_eq!((ui.global::<Bar>().get_loading().as_str(), ui.get_engine().as_str()), ("", ""), "opened");
    assert!(rows(&ui).iter().all(|r| !r.busy), "and the row's bar is gone");
    s.f.screen.frame();
    s.f.screen.frame();
    assert_eq!(tick_shelf(&mut s), None, "no redraw after it ends");
    assert!(!s.f.screen.animating());
    // Unsaved changes: the question first, and no chip while it is open.
    s.e.open = ("p1".into(), "Evening Strings".into(), true);
    ui.global::<PartState>().invoke_tapped(2);
    s.serve();
    assert!(ui.global::<NoticeState>().get_open());
    assert_eq!(ui.global::<Bar>().get_loading().as_str(), "", "nothing switches until it is confirmed");
    crate::shell::act(Action::Cancel(None));
    s.serve();
    assert_eq!(ui.global::<Bar>().get_loading().as_str(), "");
}

fn tick_shelf(s: &mut Shelf) -> Option<Rect> {
    std::thread::sleep(Duration::from_millis(3));
    slint::platform::update_timers_and_animations();
    s.f.screen.frame()
}

// Play shows the same chip beside the Performance that stays shown; the Performance's name is not given up.
#[test]
fn play_keeps_the_open_performance_and_shows_the_chip() {
    let mut f = Fixture::new("loading-play");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(2); // Setlist, to choose from
    f.serve(13, &content());
    shell::goto(shell::Screen::Play);
    // The connection's requests, answered as an engine does, until it is quiet.
    while let Some(request) = f.engine.try_request(Duration::from_millis(150)) {
        let result = match request["method"].as_str().unwrap() {
            "performance.info" => json!({"id": "p0", "name": "Harbor Lights", "unsaved": false}),
            "graph.get" => play_graph(),
            "edit.history" => json!({"undo": "", "redo": ""}),
            "library.query" => json!({"items": [], "total": 0}),
            _ => json!({}),
        };
        f.reply(&request, json!({"result": result}));
    }
    f.screen.ui.global::<SetlistState>().invoke_tapped_slot(1);
    let load = f.engine.request();
    assert_eq!(load["method"], "library.load");
    assert_eq!((loading(&f), banner(&f)), ("Loading Dusk Choir".to_string(), String::new()));
    assert_eq!(f.screen.ui.global::<Bar>().get_performance().as_str(), "Harbor Lights", "the open Performance stays on the bar");
    assert!(tick(&mut f).is_some());
    shots(&mut f, "loading-play", (100, 0, 600, 56));
    f.reply(&load, ok());
    assert_eq!(loading(&f), "");
}

// The wait component takes a progress where a caller has one (an install, an export): the bar fills to it, and then it
// does not sweep.
#[test]
fn a_progress_fills_the_bar_and_stops_the_sweep() {
    // Quiet and settled first: the shell sets the bar for its own waits.
    let mut f = on_setlist("loading-progress");
    f.screen.frame();
    f.screen.frame();
    let ui = f.screen.ui.clone_strong();
    let bar = ui.global::<Bar>();
    bar.set_loading("Installing Dawn Pads".into());
    bar.set_loading_progress(0.4);
    f.screen.frame();
    f.screen.frame();
    assert_eq!(tick(&mut f), None, "a bar that reports progress is still until it moves");
    assert!(!f.screen.animating());
    bar.set_loading_progress(0.7);
    assert!(f.screen.frame().is_some());
    bar.set_loading_progress(-1.);
    assert!(tick(&mut f).is_some() && f.screen.animating(), "no progress to report: it sweeps");
    bar.set_loading(slint::SharedString::new());
    f.screen.frame();
    assert_eq!(tick(&mut f), None);
    assert!(!f.screen.animating());
}

// The fill grows from the track's left end (#899), not from its middle: a quarter done starts where a full one does.
#[test]
fn a_progress_fills_from_the_left() {
    let mut f = on_setlist("loading-left");
    f.screen.frame();
    f.screen.frame(); // settled, as above
    let ui = f.screen.ui.clone_strong();
    let bar = ui.global::<Bar>();
    let ink = ui.global::<crate::Theme>().get_loading_text();
    bar.set_loading("Installing Dawn Pads".into());
    // Where each row of the top bar has the fill's color: its first pixel and how many.
    let rows = |f: &mut Fixture, progress: f32| -> Vec<(usize, usize)> {
        bar.set_loading_progress(progress);
        f.screen.frame();
        f.screen.frame();
        let inked = |row: &[Rgb8Pixel]| {
            let at: Vec<usize> = (0..row.len()).filter(|&x| (row[x].r, row[x].g, row[x].b) == (ink.red(), ink.green(), ink.blue())).collect();
            (at.first().copied().unwrap_or(0), at.len())
        };
        f.screen.pixels.chunks(f.screen.w).take(56).map(inked).collect()
    };
    let full = rows(&mut f, 1.);
    let y = (0..full.len()).max_by_key(|&y| full[y].1).unwrap(); // the bar's row: no row of the text has as much
    let ((start, track), (first, filled)) = (full[y], rows(&mut f, 0.25)[y]);
    assert!(track > 40, "the full bar is drawn: {track} pixels");
    assert!(filled.abs_diff(track / 4) <= 3, "a quarter is filled: {filled} of {track}");
    assert!(first.abs_diff(start) <= 1, "the fill starts at {first}, its track at {start}");
}

// The wait component is the theme's: no length, color or time of its own in the .slint that draws it.
#[test]
fn the_wait_component_has_no_literals() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("slint");
    let text = std::fs::read_to_string(dir.join("loading.slint")).unwrap();
    for (n, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or_default();
        assert!(!code.contains('#'), "loading.slint:{}: a literal color: {line}", n + 1);
        for word in code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')) {
            let digits: String = word.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            let unit = &word[digits.len()..];
            assert!(digits.is_empty() || digits == "0" || !["px", "ms", "s"].contains(&unit), "loading.slint:{}: a literal size or time {word}: {line}", n + 1);
        }
    }
}

fn luminance(c: slint::Color) -> f64 {
    let lin = |v: u8| {
        let v = f64::from(v) / 255.;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.red()) + 0.7152 * lin(c.green()) + 0.0722 * lin(c.blue())
}

fn contrast(a: slint::Color, b: slint::Color) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

// The chip is the theme's attention color with the text paired with it: in every built-in theme (dark, light, classic,
// block) and the two odd ones the text reads on it (4.5 to 1 at least), and the bar, drawn in the text's color, with it.
#[test]
fn the_chip_reads_in_every_theme() {
    let f = Fixture::new("loading-themes");
    for t in &all_themes() {
        theme::apply(&f.screen.ui, t);
        let g = f.screen.ui.global::<crate::Theme>();
        let ratio = contrast(g.get_loading_background(), g.get_loading_text());
        assert!(ratio >= 4.5, "{}: the chip's text on its fill is {ratio:.1} to 1", t.id);
    }
}

// A 40-character name in the chip: cut with an ellipsis (never wrapped, never more than half of the title's room), and
// nothing else on the bar moves: the title's field, the actions, the tempo and the meters are where they were.
#[test]
fn a_long_name_is_cut_and_moves_nothing() {
    let mut f = Fixture::new("loading-long-name");
    f.engine.answer();
    f.pump();
    f.reopened();
    while let Some(r) = f.engine.try_request(Duration::from_millis(20)) {
        f.reply(&r, ok());
    }
    shell::goto(shell::Screen::Play);
    let ui = f.screen.ui.clone_strong();
    let bar = ui.global::<Bar>();
    bar.set_performance("Harbor Lights".into());
    bar.set_tempo("120.0 BPM".into());
    f.screen.frame();
    f.screen.frame();
    let place = |ui: &crate::Shell| (ui.get_resources_x(), ui.get_tempo_x(), ui.get_pill_x(), ui.get_pill_width(), ui.get_actions_mode(), ui.get_meters_mode(), ui.get_rec_width());
    let before = place(&ui);
    bar.set_loading("Loading The Very Long Name Of A Performance X".into()); // 45 characters
    f.screen.frame();
    f.screen.frame();
    assert_eq!(place(&ui), before, "the bar is as it was");
    let (chip, pill) = (ui.get_loading_width(), ui.get_pill_width());
    assert!(chip > 0. && chip <= pill / 2. + 0.5, "the chip {chip} of the title's {pill}");
    shots(&mut f, "loading-long-name", (100, 0, 600, 56));
    // And with the keyboard's narrowest bar's neighbors: a short name takes only its own width.
    bar.set_loading("Loading A".into()); // short enough beside Panic's icon too (#960)
    f.screen.frame();
    assert!(ui.get_loading_width() < chip);
    assert_eq!(place(&ui), before);
}

/// The chip's text stands centered against the pill: the gap from the text's ink to the pill's inner
/// edge is the same above and below, within a pixel, in the dark theme and the light one. A text with
/// neither descenders nor letters below the cap line stands for the text's box: its ink then reaches
/// equally far from the box's top and bottom. The bar under the text keeps to the pill's foot.
#[test]
fn the_chip_s_text_is_centered_in_the_pill() {
    let mut f = Fixture::new("loading-centering");
    f.engine.answer();
    f.pump();
    f.reopened();
    while let Some(r) = f.engine.try_request(Duration::from_millis(20)) {
        f.reply(&r, ok());
    }
    shell::goto(shell::Screen::Play);
    f.screen.frame(); // the shell settles: the setlist's view changes once as the bar takes its room, and its resized asks the screen to show again
    let ui = f.screen.ui.clone_strong();
    let bar = ui.global::<Bar>();
    bar.set_performance("Harbor Lights".into());
    bar.set_loading("LOADING AREA 123".into());
    f.screen.frame();
    f.screen.frame();
    for id in ["oscairn-dark", "oscairn-light"] {
        theme::apply(&ui, &theme::chosen(&theme::Places::default(), id, ""));
        f.screen.frame();
        let g = ui.global::<crate::Theme>();
        let (fill, ink) = (g.get_loading_background(), g.get_loading_text());
        let rgb = |c: slint::Color| (i32::from(c.red()), i32::from(c.green()), i32::from(c.blue()));
        let (fill, ink) = (rgb(fill), rgb(ink));
        let (w, h) = (f.screen.w, f.screen.h);
        let at = |x: usize, y: usize| {
            let p = f.screen.pixels[y * w + x];
            (i32::from(p.r), i32::from(p.g), i32::from(p.b))
        };
        let near = |p: (i32, i32, i32), c: (i32, i32, i32)| (p.0 - c.0).pow(2) + (p.1 - c.1).pow(2) + (p.2 - c.2).pow(2);
        // The chip: the rows of the top bar that hold its fill.
        let top = h.min(60);
        let fill_rows: Vec<usize> = (0..top).filter(|&y| (0..w).any(|x| near(at(x, y), fill) <= 64)).collect();
        let (chip_top, chip_last) = (*fill_rows.first().unwrap(), *fill_rows.last().unwrap());
        // The text: contiguous rows holding the ink, from the chip's top down; the first band is the
        // text's, the ones after are the bar and its sweep.
        let ink_rows: Vec<usize> = (chip_top..=chip_last).filter(|&y| (0..w).any(|x| near(at(x, y), ink) <= 64)).collect();
        let mut bands: Vec<(usize, usize)> = Vec::new();
        for y in ink_rows {
            match bands.last_mut() {
                Some(b) if y == b.1 + 1 => b.1 = y,
                _ => bands.push((y, y)),
            }
        }
        // The sweep's visible width varies with its phase, so its band may be too faint to count; the
        // text's is always first (the bar keeps to the foot, a gap of theme paddings between).
        assert!(!bands.is_empty(), "{id}: the text shows (bands {bands:?})");
        let (text_top, text_last) = bands[0];
        let (up, down) = (text_top - chip_top, chip_last - text_last);
        assert!((up as i32 - down as i32).abs() <= 1, "{id}: the text's gap is {up} above and {down} below");
        png(&f.screen, &format!("loading-centering-{id}"));
    }
    theme::apply(&ui, &theme::chosen(&theme::Places::default(), "", ""));
}

// The UI connects while the engine still opens the last Performance (issue #920): all but the subscription is refused as
// busy. The chip is all the player sees, no message and no banner; once the engine says the load is over, what was refused is
// asked again, and the Performance, the counts and the CPU and RAM meters are shown.
#[test]
fn connecting_while_the_last_performance_opens_settles_without_a_message() {
    let mut f = Fixture::new("loading-startup");
    shell::goto(shell::Screen::Play); // a screen that asks what undo names too
    f.engine.answer(); // session.hello
    f.pump();
    let mut refused = vec![];
    while let Some(r) = f.engine.try_request(Duration::from_millis(200)) {
        if r["method"] == "subscribe" {
            f.reply(&r, json!({"result": {"accepted": true}}));
            continue;
        }
        refused.push(r["method"].as_str().unwrap().to_string());
        f.reply(&r, json!({"error": {"code": -32009, "message": "busy", "data": {"busy": "performance.reopen", "ms": 800}}}));
        f.pump(); // its busy event and then its reply
    }
    let own = ["memory.shell", "performance.reopen", "performance.info", "graph.get", "edit.history", "library.query", "packages.installed", "audition.get"];
    for method in own {
        assert!(refused.iter().any(|m| m == method), "{method} was asked: {refused:?}");
    }
    let said = |f: &Fixture| {
        let ui = &f.screen.ui;
        [banner(f), ui.global::<Bar>().get_notice().to_string(), footer(ui).0]
    };
    assert_eq!(said(&f), ["", "", ""], "nothing is said of a refusal nobody caused");
    assert_eq!(loading(&f), "Loading a Performance");
    // Answers what is asked until the Library's reads (500 ms) have come too, and says what was asked.
    let serve = |f: &mut Fixture| {
        let mut asked = vec![];
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            while let Some(r) = f.engine.try_request(Duration::from_millis(50)) {
                let method = r["method"].as_str().unwrap().to_string();
                let result = match method.as_str() {
                    "performance.reopen" => json!({"notice": ""}),
                    "performance.info" => json!({"id": "p1", "name": "Grand Piano", "unsaved": false}),
                    "graph.get" => json!({"scene": 1, "scenes": [{"id": 1, "name": "Verse"}]}),
                    "library.query" => json!({"items": [], "total": 24}),
                    "memory.state" => json!({"systemAvailable": 496u64 << 20, "device": 0}),
                    "transport.get" => json!({"tempo": 96.5, "playing": false}),
                    _ => json!({}),
                };
                asked.push(method);
                f.reply(&r, json!({"result": result}));
            }
        }
        asked
    };
    // The load ends: what was refused is asked again, with no status needed for it.
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "engine.busy", "params": {"busy": false, "method": "performance.reopen", "ms": 4000}})));
    f.pump();
    let again = serve(&mut f);
    for method in own {
        assert!(again.iter().any(|m| m == method), "{method} is asked again: {again:?}");
    }
    // And the status, followed all along, moves the meters.
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.42, "audioDevice": "null"}})));
    f.pump();
    serve(&mut f);
    let bar = f.screen.ui.global::<Bar>();
    assert_eq!((bar.get_cpu(), bar.get_cpu_known(), bar.get_ram(), bar.get_ram_known()), (42, true, 50, true), "the meters");
    assert_eq!((bar.get_performance().as_str(), bar.get_scene().as_str()), ("Grand Piano", "Verse"));
    assert!(f.screen.ui.global::<HomeState>().get_tiles().iter().any(|t| t.line.contains("24 Performances")), "Home's count");
    assert_eq!((said(&f), loading(&f)), (Default::default(), String::new()));
}
