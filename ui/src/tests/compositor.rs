// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell as the client of the device's compositor (compositor.rs), the test holding the compositor's end of the
//! socket: a tile on Home for each app open, one opened and left by the panel's buttons alone, and the panel's
//! navigation given to the app in front.

use super::*;
use crate::SwitcherState;
use std::os::unix::net::UnixDatagram;

struct Shown {
    screen: Screen,
    theirs: UnixDatagram,
    events: mpsc::Receiver<Event<Request>>,
}

impl Shown {
    fn new() -> Shown {
        let screen = Screen::new();
        let (tx, events) = mpsc::channel();
        let profile = crate::profile::Profile::load(Some("fantom-07")).unwrap();
        // No engine there: only what the compositor says matters.
        shell::start(0, &screen.ui, "/nonexistent/engine.sock".into(), &profile, move |e| drop(tx.send(e))).unwrap();
        let (ours, theirs) = UnixDatagram::pair().unwrap();
        theirs.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        shell::attach_compositor(ours, profile.frame_rate()).unwrap();
        Shown { screen, theirs, events }
    }

    fn tiles(&self) -> Vec<(String, bool)> {
        self.screen.ui.global::<HomeState>().get_tiles().iter().map(|t| (t.name.to_string(), t.cursor)).collect()
    }

    /// The compositor says which surface is in front, and what is open; the shell has taken it once Home shows them.
    fn say(&self, front: u32, apps: &[(u32, &str)]) {
        let list: Vec<_> = apps.iter().map(|(id, title)| json!({"id": id, "title": title})).collect();
        self.theirs.send(json!({"front": front, "apps": list}).to_string().as_bytes()).unwrap();
        loop {
            let event = self.events.recv_timeout(std::time::Duration::from_secs(5)).expect("the shell hears the compositor");
            let ours = matches!(&event, Event::Notification { method, .. } if method == "oscairn.app.surfaces");
            shell::dispatch(event);
            if ours {
                return;
            }
        }
    }

    fn heard(&self) -> serde_json::Value {
        let mut message = [0; 1024];
        let n = self.theirs.recv(&mut message).expect("the shell says something");
        serde_json::from_slice(&message[..n]).unwrap()
    }

    fn silent(&self) -> bool {
        self.theirs.set_nonblocking(true).unwrap();
        let none = self.theirs.recv(&mut [0; 1024]).is_err();
        self.theirs.set_nonblocking(false).unwrap();
        none
    }

    /// The panel's navigation totals, as the engine tells them.
    fn panel(&self, navigation: serde_json::Value) {
        shell::dispatch(Event::Notification { method: "controllers".into(), params: json!({ "navigation": navigation }) });
    }
}

#[test]
fn an_open_app_is_a_tile_reached_and_left_by_the_panel() {
    let s = Shown::new();
    assert_eq!(s.heard(), json!({"fps": 30}));
    assert_eq!(s.heard(), json!({"bar": 48}));
    let own = s.tiles().len();
    s.panel(json!({"move": 0, "confirm": 0, "cancel": 0}));

    s.say(3, &[(3, "Stepper")]);
    assert_eq!(s.tiles()[own..], [("Stepper".to_string(), false)]);
    // The app is in front: the dial, ENTER and the rest are its own, and Home's cursor stays off.
    s.panel(json!({"move": 2, "confirm": 1, "cancel": 0}));
    assert_eq!([s.heard(), s.heard(), s.heard()], [json!({"key": "down"}), json!({"key": "down"}), json!({"key": "ok"})]);
    assert!(s.tiles().iter().all(|(_, cursor)| !cursor));
    s.panel(json!({"move": 2, "move:2": -1, "confirm": 1, "cancel": 0}));
    assert_eq!(s.heard(), json!({"key": "left"}));
    // EXIT comes back, and the panel is the UI's again.
    s.panel(json!({"move": 2, "confirm": 1, "cancel": 1}));
    assert_eq!(s.heard(), json!({"front": 0}));
    s.say(0, &[(3, "Stepper")]);
    s.panel(json!({"move": 3, "confirm": 1, "cancel": 1})); // shows the cursor, on the first tile
    s.panel(json!({"move": 3 + own as i64, "confirm": 1, "cancel": 1}));
    assert_eq!(s.tiles()[own], ("Stepper".to_string(), true));
    assert!(s.silent(), "a cursor's move is the UI's own");
    s.panel(json!({"move": 3 + own as i64, "confirm": 2, "cancel": 1}));
    assert_eq!(s.heard(), json!({"front": 3}));

    // It ends: its tile goes, and the panel is the UI's.
    s.say(0, &[]);
    assert_eq!(s.tiles().len(), own);
    s.panel(json!({"move": 2 + own as i64, "confirm": 2, "cancel": 1}));
    assert!(s.silent());
}

// The switcher's button (#274) with an app in front: this UI comes back and the switcher is seen, with the panel its own.
#[test]
fn the_switchers_button_brings_the_ui_back() {
    let s = Shown::new();
    let (_, _) = (s.heard(), s.heard());
    let open = || s.screen.ui.global::<SwitcherState>().get_open();
    s.panel(json!({"move": 0, "apps": 0}));
    s.say(3, &[(3, "Stepper")]);
    s.panel(json!({"move": 0, "apps": 1}));
    assert_eq!(s.heard(), json!({"front": 0}));
    assert!(open());
    s.panel(json!({"move": 1, "apps": 1}));
    assert!(s.silent(), "the dial is the switcher's");
    // An app that comes to the front over the open switcher: the button shows the switcher, not puts it away unseen.
    s.say(4, &[(3, "Stepper"), (4, "Deck")]);
    s.panel(json!({"move": 1, "apps": 2}));
    assert_eq!(s.heard(), json!({"front": 0}));
    assert!(open());
}

// The button between the Library and the Performance, with an app in front (#275): the UI comes back on the Library, also when that
// is the screen the app covered.
#[test]
fn the_librarys_button_brings_the_ui_back() {
    let s = Shown::new();
    let (_, _) = (s.heard(), s.heard());
    s.panel(json!({"library": 0}));
    for (n, from) in [(1, shell::Screen::Home), (2, shell::Screen::Library)] {
        shell::goto(from);
        s.say(3, &[(3, "Stepper")]);
        s.panel(json!({"library": n}));
        assert_eq!(s.heard(), json!({"front": 0}), "{from:?}");
        assert_eq!(s.screen.ui.get_screen(), shell::Screen::Library as i32, "{from:?}");
        s.say(0, &[(3, "Stepper")]);
    }
}

#[test]
fn a_tap_on_its_tile_brings_an_app_back() {
    let s = Shown::new();
    let (_, _) = (s.heard(), s.heard());
    let own = s.tiles().len();
    s.say(0, &[(3, "Stepper"), (8, "Deck")]);
    s.screen.ui.global::<HomeState>().invoke_tapped(own as i32 + 1);
    assert_eq!(s.heard(), json!({"front": 8}));
}

#[test]
fn a_fast_dial_and_every_control_become_keys() {
    use crate::nav::Action;
    let s = Shown::new();
    let (_, _) = (s.heard(), s.heard());
    s.say(1, &[(1, "Stepper")]);
    shell::act(Action::Move { pane: Some(1), by: -1000 });
    for _ in 0..20 {
        assert_eq!(s.heard(), json!({"key": "up"}));
    }
    assert!(s.silent(), "a turn is at most 20 keys");
    let actions = [
        (Action::Arrow { dx: -1, dy: 0 }, "left"),
        (Action::Arrow { dx: 1, dy: 0 }, "right"),
        (Action::Arrow { dx: 0, dy: -1 }, "up"),
        (Action::Arrow { dx: 0, dy: 1 }, "down"),
        (Action::Page(-1), "page-prev"),
        (Action::Page(1), "page-next"),
        (Action::End(-1), "first"),
        (Action::End(1), "last"),
        (Action::Reset, "reset"),
    ];
    for (action, key) in actions {
        shell::act(action);
        assert_eq!(s.heard(), json!({ "key": key }));
    }
}

#[test]
fn a_message_that_makes_no_sense_opens_nothing() {
    use crate::compositor::apps;
    for m in [json!(null), json!({"apps": 5}), json!({"apps": [{"id": 0, "title": "x"}, {"id": -1, "title": "x"}, {"id": 1u64 << 40, "title": "x"}, {"id": 1}, 7]})] {
        assert_eq!(apps(&m), []);
    }
}
