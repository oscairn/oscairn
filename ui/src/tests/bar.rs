// SPDX-License-Identifier: AGPL-3.0-or-later
//! The top bar's actions on the Performance app's screens (J1 undo and redo named by the edit, A15 save)
//! on the shell through the fake engine: by touch, by the cursor (the third pane, Tab, the dial moving
//! up out of the list), and what the engine answers.

use super::*;

/// Play on the shell, the connection's requests answered; `info` is the Performance's.
pub fn play_on_the_shell(name: &str, info: serde_json::Value, graph: serde_json::Value) -> Fixture {
    let mut f = Fixture::new(name);
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(0); // Performance: Play
    // 19 with Play's controls.changed made afresh (unsubscribe, subscribe), as the control popup (issue #513) had it on Home,
    // and with what its controls panel and scene row show (assignments.get, play.get, controllers.sceneSelect), and the
    // Setlist's compatibility report.
    for _ in 0..19 {
        let request = f.engine.request();
        let result = match request["method"].as_str().unwrap() {
            "performance.info" => info.clone(),
            "graph.get" => graph.clone(),
            "library.query" => json!({"items": [], "total": 0}),
            "edit.history" => json!({"undo": "Volume of Keys", "redo": ""}),
            _ => json!({}),
        };
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})));
        f.pump();
    }
    f
}

/// The next request the test is waiting for; the shell's own polls are answered as an engine would.
pub fn request_in(f: &mut Fixture, want: &str, history: &serde_json::Value, graph: &serde_json::Value) -> serde_json::Value {
    loop {
        let r = f.engine.request();
        let result = match r["method"].as_str().unwrap() {
            m if m == want => return r,
            "parts.meters" => json!({"meters": []}),
            "edit.history" => history.clone(),
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "graph.get" => graph.clone(),
            "subscribe" | "unsubscribe" | "controllers.view" | "record.get" | "memory.state" | "transport.get" | "assignments.get" | "play.get" | "controllers.sceneSelect" | "plugins.compatibilityReport" => json!({}),
            _ => return r,
        };
        f.reply(&r, json!({"result": result}));
    }
}

pub fn request(f: &mut Fixture, want: &str, history: &serde_json::Value) -> serde_json::Value {
    request_in(f, want, history, &play_graph())
}

/// The cursor is on one of the top bar's stops.
pub fn on_the_bar(ui: &crate::Shell) -> bool {
    let bar = ui.global::<Bar>();
    bar.get_back_cursor() || bar.get_apps_cursor() || bar.get_pill_cursor() || bar.get_more_cursor() || bar.get_panic_cursor() || bar.get_tempo_cursor() || bar.get_quick_cursor() || bar.get_actions().iter().any(|a| a.cursor)
}

// A Performance with no controls: the dial moving up still reaches the top bar from their screen.
#[test]
fn an_empty_controls_screen_leaves_for_the_top_bar() {
    let empty = json!({"nodes": [], "parts": [], "controls": [], "scenes": []});
    let mut f = play_on_the_shell("bar-empty", json!({"id": "p1", "name": "Grand", "unsaved": false}), empty);
    let ui = f.screen.ui.clone_strong();
    f.drain();
    shell::goto(crate::shell::Screen::Controls);
    assert!(!on_the_bar(&ui));
    shell::act(Action::Move { pane: None, by: -1 });
    assert!(on_the_bar(&ui));
}

/// The labels of every accessible button in the window, its tree walked from the root.
pub fn accessible_buttons(ui: &crate::Shell) -> Vec<String> {
    use slint::private_unstable_api::re_exports::{AccessibleRole, AccessibleStringProperty, ItemRc, WindowInner};
    fn walk(item: ItemRc, out: &mut Vec<String>) {
        if item.is_accessible() && item.accessible_role() == AccessibleRole::Button {
            out.push(item.accessible_string_property(AccessibleStringProperty::Label).unwrap_or_default().to_string());
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            walk(c, out);
            child = next;
        }
    }
    let mut out = Vec::new();
    walk(ItemRc::new_root(WindowInner::from_pub(ui.window()).try_component().expect("the window's component")), &mut out);
    out
}

fn labels(f: &Fixture) -> Vec<(String, bool, bool)> {
    f.screen.ui.global::<Bar>().get_actions().iter().map(|a| (a.label.to_string(), a.enabled, a.cursor)).collect()
}

// Undo and Redo carry the edit's name and are off while there is nothing to do; Save saves a Performance
// that is in the library at once and asks the name of one that is not; the Performance's name on the bar is
// Save As New. The cursor reaches them without touch and leaves past the last.
#[test]
fn undo_redo_and_save_on_the_top_bar() {
    let mut f = play_on_the_shell("bar", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    let none = json!({"undo": "", "redo": ""});
    assert_eq!(labels(&f), [("Undo Volume of Keys".into(), true, false), ("Redo".into(), false, false), ("Save".into(), true, false), ("Scene".into(), true, false), ("Learn".into(), true, false), ("Edit".into(), true, false), ("Record".into(), true, false), ("Capture".into(), false, false)]);
    f.screen.frame();
    f.screen.save("bar-actions");
    png(&f.screen, "bar-actions");
    // Undo, Redo and Save are icons at every width, Record and Capture too; Play's own keep their words (#962). Each
    // icon is still a button named by its whole label, Undo's edit included.
    use crate::topbar::icon;
    assert_eq!(ui.global::<Bar>().get_actions().iter().map(|a| a.icon).collect::<Vec<_>>(), [icon::UNDO, icon::REDO, icon::SAVE, 0, 0, 0, icon::RECORD, icon::CAPTURE]);
    let buttons = accessible_buttons(&ui);
    for name in ["Undo Volume of Keys", "Redo", "Save", "Record", "Capture", "Panic"] {
        assert!(buttons.iter().any(|b| b == name), "no button named {name} in {buttons:?}");
    }
    // Touch: Undo, whose answer says what undo and redo are now.
    ui.global::<Bar>().invoke_action(0);
    let r = request(&mut f, "edit.undo", &none);
    f.reply(&r, json!({"result": {"undo": "", "redo": "Volume of Keys"}}));
    assert_eq!(labels(&f), [("Undo".into(), false, false), ("Redo Volume of Keys".into(), true, false), ("Save".into(), true, false), ("Scene".into(), true, false), ("Learn".into(), true, false), ("Edit".into(), true, false), ("Record".into(), true, false), ("Capture".into(), false, false)]);
    // A disabled one does nothing.
    ui.global::<Bar>().invoke_action(0);
    // The third pane enters the bar at Back; the cursor then goes to Home, the open apps, the shortcuts, the name (Save As New) and along the actions.
    shell::act(Action::Move { pane: Some(2), by: 1 });
    assert!(ui.global::<Bar>().get_back_cursor() && !ui.global::<Bar>().get_pill_cursor());
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_home_cursor(), "Home");
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_apps_cursor(), "the open apps");
    shell::act(Action::Move { pane: None, by: 2 }); // over the shortcuts, Performance and Library
    assert!(ui.global::<Bar>().get_shortcuts().iter().any(|s| s.cursor && s.label == "Library"));
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_pill_cursor() && !ui.global::<Bar>().get_back_cursor());
    shell::act(Action::Move { pane: None, by: 1 });
    assert_eq!(labels(&f).iter().map(|l| l.2).collect::<Vec<_>>(), [true, false, false, false, false, false, false, false]);
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None)); // Redo
    let r = request(&mut f, "edit.redo", &none);
    assert_eq!(r["params"], json!({}), "nothing else is sent with it");
    f.reply(&r, json!({"result": {"undo": "Volume of Keys", "redo": ""}}));
    assert!(!ui.global::<Bar>().get_pill_cursor());
    // Save: the Performance is in the library (id p1): saved over at once.
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    let r = request(&mut f, "library.save", &none);
    assert_eq!(r["params"], json!({}));
    f.reply(&r, json!({"result": {"id": "p1"}}));
    assert_eq!(ui.global::<Bar>().get_notice().as_str(), "Performance saved.");
    // Past the last stop the cursor goes back to the screen.
    shell::act(Action::Move { pane: None, by: 1 }); // Scene
    shell::act(Action::Move { pane: None, by: 1 }); // Learn
    shell::act(Action::Move { pane: None, by: 1 }); // Edit
    shell::act(Action::Move { pane: None, by: 1 }); // Record
    shell::act(Action::Move { pane: None, by: 1 }); // Capture
    shell::act(Action::Move { pane: None, by: 1 }); // More
    assert!(ui.global::<Bar>().get_more_cursor());
    shell::act(Action::Move { pane: None, by: 1 }); // Panic (#960)
    assert!(ui.global::<Bar>().get_panic_cursor() && !ui.global::<Bar>().get_more_cursor());
    shell::act(Action::Move { pane: None, by: 1 }); // the status marks: quick settings (#68)
    assert!(ui.global::<Bar>().get_quick_cursor() && !ui.global::<Bar>().get_more_cursor());
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(labels(&f).iter().all(|l| !l.2) && !ui.global::<Bar>().get_quick_cursor());
    // The dial moving up out of the first scene reaches the last action; Tab reaches the first and gives it back.
    shell::act(Action::Move { pane: Some(0), by: 1 });
    shell::act(Action::Move { pane: None, by: -1 });
    assert!(ui.global::<Bar>().get_more_cursor(), "the last action is More, which holds Reload fresh");
    shell::act(Action::Move { pane: None, by: -1 });
    assert_eq!(labels(&f).iter().map(|l| l.2).collect::<Vec<_>>(), [false, false, false, false, false, false, false, true]);
    assert!(shell::key("\t") && labels(&f).iter().all(|l| !l.2));
    assert!(shell::key("\t") && ui.global::<Bar>().get_back_cursor(), "Tab enters at the first stop, Back");
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_home_cursor(), "Home");
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_apps_cursor(), "the open apps");
    shell::act(Action::Move { pane: None, by: 2 }); // over the shortcuts, Performance and Library
    assert!(ui.global::<Bar>().get_shortcuts().iter().any(|s| s.cursor && s.label == "Library"));
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_pill_cursor());
    // The name: Save As New asks for the name on the keyboard, which starts as the Performance's.
    shell::act(Action::Confirm(None));
    assert!(ui.global::<crate::KeyboardState>().get_open());
    shell::act(Action::End(1));
    shell::act(Action::Confirm(None)); // Done
    let r = request(&mut f, "library.save", &none);
    assert_eq!(r["params"], json!({"new": true, "name": "Grand"}));
    f.reply(&r, json!({"error": {"code": -32009, "message": "The engine is busy"}}));
    assert_eq!(ui.global::<Bar>().get_notice().as_str(), "The engine is busy. Try again in a moment.", "a busy answer is said in the player's words, not as a failure to save");
    f.screen.frame();
    f.screen.save("bar-notice");
    png(&f.screen, "bar-notice");
    // Cancel is Back in one step, with the cursor on the bar as anywhere: Play goes back to Home.
    shell::act(Action::Move { pane: None, by: -5 }); // from the name past the shortcuts, the open apps and Home to Back
    assert!(ui.global::<Bar>().get_back_cursor());
    shell::act(Action::Cancel(None));
    assert_eq!(ui.get_screen(), 0, "Cancel with the cursor on the bar left Play");
    assert!(!ui.global::<Bar>().get_back_cursor() && !ui.global::<crate::Theme>().get_bar_cursor());
}

// A Performance not in the library has no id: Save asks the name first, a blank name keeps its own, Cancel saves nothing.
#[test]
fn save_asks_the_name_of_a_performance_not_in_the_library() {
    let mut f = play_on_the_shell("bar-new", json!({"id": "", "name": "Untitled", "unsaved": true}), play_graph());
    let none = json!({"undo": "", "redo": ""});
    let ui = f.screen.ui.clone_strong();
    ui.global::<Bar>().invoke_action(2); // Save
    assert!(ui.global::<crate::KeyboardState>().get_open());
    shell::act(Action::Cancel(None)); // closes it, nothing sent
    assert!(!ui.global::<crate::KeyboardState>().get_open());
    ui.global::<Bar>().invoke_action(2);
    shell::act(Action::End(1));
    shell::act(Action::Confirm(None));
    let r = request(&mut f, "library.save", &none);
    assert_eq!(r["params"], json!({"new": false, "name": "Untitled"}));
    f.reply(&r, json!({"result": {"id": "p9"}}));
}

// The bar with every part on it at once (actions with a cursor, a recording take, the tempo and the load), in
// every theme and at a narrow device's width: nothing overlaps, the name's pill gives way first.
#[test]
fn the_bar_draws_in_every_theme_and_at_a_narrow_width() {
    use crate::BarAction;
    for (w, h) in [(1280, 720), (800, 480)] {
        let mut s = Screen::sized(w, h);
        let bar = s.ui.global::<Bar>();
        let action = |label: &str, enabled: bool, cursor: bool| BarAction { label: label.into(), enabled, cursor, icon: 0, on: false };
        bar.set_actions(slint::ModelRc::new(slint::VecModel::from(vec![action("Undo Volume of Keys", true, false), action("Redo", false, false), action("Save", true, true)])));
        bar.set_performance("Grand Piano with a rather long name".into());
        bar.set_scene("Chorus".into());
        bar.set_tempo("120.0 BPM".into());
        bar.set_cpu(42);
        bar.set_cpu_known(true);
        bar.set_ram(60);
        bar.set_ram_known(true);
        bar.set_recording(true);
        bar.set_recording_time("12:07".into());
        bar.set_recording_behind(true);
        bar.set_pill_cursor(true);
        bar.set_path(slint::ModelRc::new(slint::VecModel::from(vec![slint::SharedString::from("Grand Piano with a rather long name  ·  Chorus")])));
        bar.set_title_field(true);
        bar.set_back(true);
        bar.set_home_button(true);
        s.ui.set_screen(3);
        for t in all_themes() {
            theme::apply(&s.ui, &t);
            assert!(s.frame().is_some(), "{}: drawn", t.id);
            shot(&s, &format!("bar-{}-{w}", t.id));
        }
    }
}

// The bar's actions are the Performance app's: Home has only Record and Capture, which every screen has.
#[test]
fn only_the_performance_apps_screens_have_actions() {
    let f = Fixture::new("bar-home");
    assert_eq!(labels(&f).iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Record", "Capture"]);
}

// A narrow bar gives up, in order: the actions' words (those with an icon are icons at every width, #962; then all the actions into one "More")
// while the name keeps its comfortable room, the name's room down to its least (its text shrinks to 70%, then is cut),
// the meters' names, then their bars' length. The recording mark and the tempo stay, and nothing runs off the bar:
// at the keyboard's 826 across, 800 and 640, with a take recording (slow, or not), the longest actions and a long name.
#[test]
fn a_narrow_bar_folds_its_actions_before_it_cuts_anything() {
    use crate::BarAction;
    for (w, h, scale) in [(1280, 720, 1.55), (800, 480, 1.0), (640, 480, 1.0), (1280, 720, 1.0)] {
        for behind in [false, true] {
            let mut s = Screen::sized(w, h);
            s.set_scale(scale);
            let logical = w as f32 / scale;
            let ui = s.ui.clone_strong();
            let bar = ui.global::<Bar>();
            let action = |label: &str, enabled: bool, icon: i32| BarAction { label: label.into(), enabled, cursor: false, icon, on: false };
            let list = [action("Undo Volume of Keys", true, 1), action("Redo", false, 2), action("Save", true, 0), action("Scene", true, 0), action("Learn", true, 0), action("Edit", true, 0)];
            bar.set_actions(slint::ModelRc::new(slint::VecModel::from(list.to_vec())));
            bar.set_performance("Grand Piano with a rather long name".into());
            bar.set_scene("Chorus".into());
            bar.set_tempo("120.0 BPM".into());
            bar.set_cpu(42);
            bar.set_cpu_known(true);
            bar.set_ram(60);
            bar.set_ram_known(true);
            bar.set_recording(true);
            bar.set_recording_time("12:07".into());
            bar.set_recording_behind(behind);
            bar.set_path(slint::ModelRc::new(slint::VecModel::from(vec![slint::SharedString::from("Grand Piano with a rather long name  ·  Chorus")])));
        bar.set_title_field(true);
        bar.set_back(true);
            bar.set_home_button(true);
            s.ui.set_screen(3);
            let mut modes = vec![];
            let mut unfit = vec![];
            for t in all_themes() {
                theme::apply(&s.ui, &t);
                s.frame();
                s.frame();
                let what = format!("{w}x{h}@{scale} behind {behind} in {}", t.id);
                let small = s.ui.global::<crate::Theme>().get_small();
                let pad = s.ui.global::<crate::Theme>().get_pad();
                let (end, pill_end) = (s.ui.get_resources_x() + s.ui.get_resources_width(), s.ui.get_pill_x() + s.ui.get_pill_width());
                let mark = s.ui.get_rec_width();
                let fits = end <= logical - pad + 0.5 && s.ui.get_pill_width() >= (small * 9.).round() - 0.5 && mark > 0. && s.ui.get_tempo_x() - mark >= pill_end - 0.5;
                eprintln!("BAR {what}: modes {:?}, name {:.0}, meters end {end:.0} of {logical:.0}, fits {fits}", (s.ui.get_actions_mode(), s.ui.get_meters_mode()), s.ui.get_pill_width());
                if !fits {
                    unfit.push(what.clone());
                }
                modes.push((s.ui.get_actions_mode(), s.ui.get_meters_mode()));
                shot(&s, &format!("bar-narrow-{}-{w}x{h}@{scale}{}", t.id, if behind { "-slow" } else { "" }));
            }
            // In the dark theme: what the width gives.
            let (actions, meters) = modes[0];
            match logical {
                // Back takes its place on the bar: room for everything at 1280, a slow disk's words up as well.
                x if x >= 1200. => assert!(meters == 0 && actions <= if behind { 1 } else { 0 }, "{w}x{h}@{scale}: room for everything, a slow disk's words up as well: {actions} {meters}"),
                x if x < 700. => assert_eq!(actions, 2, "{w}x{h}@{scale}: folded into More"),
                _ => assert!(actions >= 1, "{w}x{h}@{scale}: icons or More"),
            }
            assert!(meters == 0 || actions == 2, "the meters give up nothing while the actions can still fold");
            // Nothing runs off the bar or leaves the name under its least, in any theme (the roomy odd one included: type 1.39,
            // spacing 1.6), but for that theme at 640 across, which the fixed parts alone (Home, Back, More, the mark, the
            // tempo, the percents) are wider than.
            let unfit: Vec<_> = unfit.into_iter().filter(|w| !(w.ends_with("in odd") && logical < 700.)).collect();
            assert!(unfit.is_empty(), "{unfit:?}");
        }
    }
}

// #941: every icon of the bar is drawn bare, More's three dots too: no button's fill around them, in the theme's raised
// color, anywhere in More's place (the cursor elsewhere, so nothing else is drawn there but the dots).
#[test]
fn more_is_a_bare_icon_as_the_other_icons_of_the_bar() {
    let mut f = play_on_the_shell("bar-bare", json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    f.screen.set_scale(2.0);
    f.screen.frame();
    f.screen.frame();
    let ui = f.screen.ui.clone_strong();
    assert!(ui.global::<Bar>().get_more(), "folded at 640");
    let (raised, background) = (ui.global::<crate::Theme>().get_raised(), ui.global::<crate::Theme>().get_background());
    assert_ne!(raised, background, "a button's fill is seen on the bar");
    let k = f.screen.scale;
    let (x0, x1) = ((ui.get_more_x() * k) as usize, ((ui.get_more_x() + ui.get_more_width()) * k) as usize);
    let height = (ui.global::<crate::Theme>().get_bar_height() * k) as usize;
    let filled = (0..height).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| {
        let p = f.screen.pixels[y * f.screen.w + x];
        (p.r, p.g, p.b) == (raised.red(), raised.green(), raised.blue())
    });
    assert_eq!(filled.count(), 0, "no button around More's dots");
}

// On the shell: at 640 across the actions are one "More" stop; it opens a menu of them (a disabled one cannot be chosen)
// by the dial and by touch, and a choice does what the action does.
#[test]
fn more_opens_a_menu_of_the_actions_by_the_dial_and_by_touch() {
    let mut f = play_on_the_shell("bar-more", json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    f.screen.set_scale(2.0); // 640 across
    f.screen.frame();
    f.screen.frame();
    let ui = f.screen.ui.clone_strong();
    assert!(ui.global::<Bar>().get_more(), "folded at 640");
    f.screen.frame();
    // The stops are Back, Home, the open apps, the shortcuts, the name and More: the third pane enters at Back, the dial goes on to More.
    shell::act(Action::Move { pane: Some(2), by: 1 });
    assert!(ui.global::<Bar>().get_back_cursor());
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_home_cursor(), "Home");
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_apps_cursor(), "the open apps");
    shell::act(Action::Move { pane: None, by: 2 }); // over the shortcuts, Performance and Library
    assert!(ui.global::<Bar>().get_shortcuts().iter().any(|s| s.cursor && s.label == "Library"));
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_pill_cursor());
    shell::act(Action::Move { pane: None, by: 1 });
    assert!(ui.global::<Bar>().get_more_cursor(), "the cursor is on More");
    shell::act(Action::Confirm(None));
    assert!(ui.global::<crate::MenuState>().get_open(), "More opened its menu");
    f.screen.frame();
    f.screen.frame();
    let rows = || -> Vec<(String, bool, bool)> { ui.global::<crate::MenuState>().get_rows().iter().map(|r| (r.label.to_string(), r.enabled, r.cursor)).collect() };
    assert_eq!((rows()[0].0.as_str(), rows()[1].0.as_str(), rows()[1].1), ("Undo Volume of Keys", "Redo", false), "{:?}", rows());
    // Redo is off: touching it does nothing. The dial goes down to Edit (the last) and a press does it: the Parts list.
    ui.global::<crate::MenuState>().invoke_tapped(1);
    assert_eq!(ui.get_screen(), 3, "a disabled action does nothing");
    for _ in 0..10 {
        if rows().iter().any(|r| r.2 && r.0 == "Edit") {
            break;
        }
        shell::act(Action::Move { pane: None, by: 1 });
    }
    assert!(rows().iter().any(|r| r.2 && r.0 == "Edit"), "the dial reached Edit: {:?}", rows());
    shell::act(Action::Confirm(None));
    assert_eq!(ui.get_screen(), 9);
    assert!(!ui.global::<crate::MenuState>().get_open());
    // And by touch on More itself, closed by Cancel.
    f.screen.frame();
    ui.global::<Bar>().invoke_more_tapped();
    assert!(ui.global::<crate::MenuState>().get_open());
    shell::act(Action::Cancel(None));
    assert!(!ui.global::<crate::MenuState>().get_open());
}

// Record and Capture, the JUCE record buttons, are the last two actions of every screen's bar (Home's included): Record starts
// a take (and, while one records, ends it by its number), Capture saves the last seconds the buffer keeps (off while it
// keeps none) as a take named for the Performance.
#[test]
fn record_and_capture_are_on_the_bar() {
    let mut f = play_on_the_shell("bar-record", json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    let ui = f.screen.ui.clone_strong();
    let index = |f: &Fixture, label: &str| labels(f).iter().position(|l| l.0.starts_with(label)).unwrap_or_else(|| panic!("{label} in {:?}", labels(f)));
    let none = json!({"undo": "", "redo": ""});
    let last = labels(&f).len();
    assert_eq!((index(&f, "Record"), index(&f, "Capture")), (last - 2, last - 1));
    assert!(!labels(&f)[last - 1].1, "Capture is off while the buffer keeps nothing");
    ui.global::<Bar>().invoke_action(index(&f, "Capture") as i32); // does nothing while off
    ui.global::<Bar>().invoke_action(index(&f, "Record") as i32);
    let r = request(&mut f, "record.start", &none);
    assert_eq!(r["params"], json!({}));
    f.reply(&r, json!({"result": {"take": 4}}));
    let r = request(&mut f, "record.get", &none);
    f.reply(&r, json!({"result": {"recording": 4, "retro": {"seconds": 45}, "takes": [{"take": 4, "state": "recording", "frames": 0, "sampleRate": 48000}]}}));
    assert!(ui.global::<Bar>().get_recording());
    assert_eq!(labels(&f)[last - 2].0, "Stop recording");
    assert!(labels(&f)[last - 1].1, "Capture is on now");
    ui.global::<Bar>().invoke_action(index(&f, "Stop recording") as i32);
    let r = request(&mut f, "record.stop", &none);
    assert_eq!(r["params"], json!({"take": 4}));
    f.reply(&r, json!({"result": {"accepted": true}}));
    let r = request(&mut f, "record.get", &none);
    f.reply(&r, json!({"result": {"recording": 0, "retro": {"seconds": 45}, "takes": [{"take": 4, "state": "done"}]}}));
    assert!(!ui.global::<Bar>().get_recording());
    // Capture: the last 30 seconds at most, named for the Performance.
    ui.global::<Bar>().invoke_action(index(&f, "Capture") as i32);
    let r = request(&mut f, "record.start", &none);
    assert_eq!(r["params"], json!({"name": "Grand capture", "from": {"secondsAgo": 30.0}}));
    f.reply(&r, json!({"result": {"take": 5}}));
    assert_eq!(ui.global::<Bar>().get_notice().as_str(), "Captured to Recordings");
    let r = request(&mut f, "record.get", &none);
    f.reply(&r, json!({"result": {"recording": 0, "retro": {"seconds": 45}, "takes": []}}));
    // A refusal is said in the name's place.
    ui.global::<Bar>().invoke_action(index(&f, "Record") as i32);
    let r = request(&mut f, "record.start", &none);
    f.reply(&r, json!({"error": {"code": -32007, "message": "A take is recording"}}));
    assert_eq!(ui.global::<Bar>().get_notice().as_str(), "Not recorded: A take is recording");
    f.screen.frame();
    f.screen.frame();
    shot(&f.screen, "bar-record");
    png(&f.screen, "bar-record");
}

// A second change that comes while the answer to what undo names is on its way is not lost: the answer may predate it, so it
// is asked again (a drag that sets two parameters is two undo steps, and the bar must name the last).
#[test]
fn a_change_while_undo_is_being_read_asks_again() {
    let mut f = play_on_the_shell("bar-again", json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    let note = |f: &mut Fixture| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
    };
    note(&mut f);
    // graph.changed asks the Performance and what undo names; the history answer is held back.
    let mut history = None;
    for _ in 0..3 {
        let r = f.engine.request();
        match r["method"].as_str().unwrap() {
            "edit.history" => history = Some(r),
            "performance.info" => f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": false}})),
            "graph.get" => f.reply(&r, json!({"result": play_graph()})),
            other => panic!("{other}"),
        }
    }
    let first = history.expect("what undo names was asked");
    note(&mut f); // another change while it is out: the ask is dropped, but remembered
    f.reply(&first, json!({"result": {"undo": "Decay", "redo": ""}}));
    let r = request_in(&mut f, "edit.history", &json!({"undo": "Sustain", "redo": ""}), &play_graph());
    assert_eq!(r["method"], "edit.history", "asked again when the first answered");
    f.reply(&r, json!({"result": {"undo": "Sustain", "redo": ""}}));
    assert_eq!(labels(&f)[0].0, "Undo Sustain");
}

// A short title leaves its room to the actions: the bar folds them into More only when they do not fit with the title as
// it is written (up to the comfortable room), measured, not whenever the comfortable room would not be left.
#[test]
fn a_short_title_leaves_its_room_to_the_actions() {
    use crate::BarAction;
    let mode_with = |path: &str| {
        let mut s = Screen::sized(1280, 720);
        s.set_scale(1.55); // the keyboard's 826 across
        let ui = s.ui.clone_strong();
        let bar = ui.global::<Bar>();
        let action = |label: &str, icon: i32| BarAction { label: label.into(), enabled: true, cursor: false, icon, on: false };
        let list = [action("Sends", 0), action("Undo", 1), action("Redo", 2), action("Save", 0)];
        bar.set_actions(slint::ModelRc::new(slint::VecModel::from(list.to_vec())));
        bar.set_tempo("120.0 BPM".into());
        bar.set_cpu(5);
        bar.set_cpu_known(true);
        bar.set_ram(20);
        bar.set_ram_known(true);
        bar.set_path(slint::ModelRc::new(slint::VecModel::from(vec![slint::SharedString::from(path)])));
        bar.set_title_field(false);
        bar.set_back(true);
        bar.set_home_button(true);
        s.ui.set_screen(10);
        s.frame();
        s.frame();
        shot(&s, &format!("bar-title-{}", path.len()));
        s.ui.get_actions_mode()
    };
    let short = mode_with("Mixer");
    let long = mode_with("Lead  ›  Insert effects  ›  Basic Synth  ›  Modulation Matrix");
    assert!(short < 2, "the actions fit beside a short title: {short}");
    assert!(short <= long, "a short title never folds more than a long one: {short} {long}");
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

/// The theme's focus color in the bar's rows: the cursor's border, as drawn.
fn focus_pixels(s: &Screen, height: usize) -> usize {
    let focus = s.ui.global::<crate::Theme>().get_focus();
    let mut n = 0;
    for y in 0..height.min(s.h) {
        for x in 0..s.w {
            let px = s.pixels[y * s.w + x];
            n += usize::from((px.r, px.g, px.b) == (focus.red(), focus.green(), focus.blue()));
        }
    }
    n
}

// The bar in the light theme: the text it draws in a theme token reads on the bar's surface (4.5 to 1 at
// least; the bar has no large text, so nothing falls to the 3 to 1 bound), the surface where
// nothing is drawn is the light theme's background, and the cursor's focus border is drawn in the
// bar's pixels when it is on a stop and absent when it is not (measured, not just the property).
#[test]
fn the_bar_reads_in_the_light_theme_and_its_cursor_is_drawn() {
    let light = theme::chosen(&theme::Places::default(), "oscairn-light", "");
    let mut s = Screen::sized(1280, 720);
    theme::apply(&s.ui, &light);
    s.frame();
    let height = {
        let g = s.ui.global::<crate::Theme>();
        assert!(!g.get_dark(), "the light theme draws a light surface");
        let bg = g.get_background();
        let corner = [s.pixels[0].r, s.pixels[0].g, s.pixels[0].b];
        assert_eq!(corner, [bg.red(), bg.green(), bg.blue()], "the bar's surface where nothing is drawn");
        for (what, ink) in [("the name", g.get_text()), ("the tempo and the meter labels", g.get_muted()), ("the REC mark", g.get_danger())] {
            let ratio = contrast(ink, bg);
            assert!(ratio >= 4.5, "{what}: {ratio:.2} to 1 against the bar's surface in {}", g.get_id());
        }
        g.get_bar_height() as usize
    };
    let ui = s.ui.clone_strong();
    let bar = ui.global::<Bar>();
    ui.set_screen(3);
    bar.set_back(true);
    bar.set_home_button(true);
    bar.set_path(slint::ModelRc::new(slint::VecModel::from(vec![slint::SharedString::from("Keys")])));
    bar.set_back_cursor(true);
    s.frame();
    let on = focus_pixels(&s, height);
    bar.set_back_cursor(false);
    s.frame();
    let off = focus_pixels(&s, height);
    assert!(on > 100, "the focus border is drawn: {on} px of it");
    assert_eq!(off, 0, "no focus border without the cursor");
    shot(&s, "bar-light-cursor");
}

// The bar has no color or wait-time of its own: a grep of the .slint for a `#`-color and for a time
// (ms, s) finds none, so every color and wait the bar draws is a theme token's. Its own hard pixel
// dimensions (the meter's 6 px, the 36 px field and button) are sizes the theme has no token for, and
// the codebase keeps such elements in hard pixels elsewhere too.
#[test]
fn the_bar_has_no_literal_colors_or_durations() {
    let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("slint/topbar.slint")).unwrap();
    for (n, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or_default();
        assert!(!code.contains('#'), "topbar.slint:{}: a literal color: {line}", n + 1);
        for word in code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')) {
            let digits: String = word.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            let unit = &word[digits.len()..];
            assert!(digits.is_empty() || !["ms", "s"].contains(&unit), "topbar.slint:{}: a literal time {word}: {line}", n + 1);
        }
    }
}

/// The next request for `method`; the others the shell asks meanwhile are answered empty.
pub fn next_for(f: &mut Fixture, method: &str) -> serde_json::Value {
    loop {
        let r = f.engine.request();
        if r["method"] == method {
            return r;
        }
        f.reply(&r, json!({"result": {}}));
    }
}

// The window closed with nothing unsaved: the UI ends at once.
#[test]
fn closing_the_window_with_nothing_unsaved_ends_the_ui() {
    let mut f = play_on_the_shell("quit", json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    shell::quit_requested();
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": false}}));
    assert!(shell::quit_done());
}

// The window closed with unsaved changes: they are asked about with Save, Don't Save and Cancel (Cancel stays, and
// the next close asks again); Save saves over a Performance in the library and then ends; a refused save stays.
#[test]
fn closing_the_window_asks_about_unsaved_changes() {
    let unsaved = json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}});
    let mut f = play_on_the_shell("quit-asks", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui2 = f.screen.ui.clone_strong();
    shell::quit_requested();
    shell::quit_requested(); // asked again while it is out: one question
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, unsaved.clone());
    assert_eq!(ui2.global::<crate::NoticeState>().get_title().as_str(), "Save changes to Grand before quitting?");
    assert!(!shell::quit_done());
    ui2.global::<crate::NoticeState>().invoke_tapped(2); // Cancel
    assert!(!shell::quit_done());
    shell::quit_requested();
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, unsaved.clone());
    ui2.global::<crate::NoticeState>().invoke_tapped(0); // Save
    let r = next_for(&mut f, "library.save");
    assert_eq!(r["params"], json!({}));
    f.reply(&r, json!({"error": {"code": -32000, "message": "disk full"}}));
    assert!(!shell::quit_done(), "a save that failed keeps the window");
    shell::quit_requested();
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, unsaved.clone());
    ui2.global::<crate::NoticeState>().invoke_tapped(0); // Save
    let r = next_for(&mut f, "library.save");
    f.reply(&r, json!({"result": {"id": "p1"}}));
    assert!(shell::quit_done(), "saved: the UI ends");
}

#[test]
fn closing_the_window_without_saving_ends_the_ui() {
    let mut f = play_on_the_shell("quit-discard", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    shell::quit_requested();
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}}));
    ui.global::<crate::NoticeState>().invoke_tapped(1); // Don't Save
    assert!(shell::quit_done());
}

/// The engine gone for good: its end closed, and every event of that handed to the shell. The screen stays up.
fn engine_gone(f: Fixture) -> Screen {
    let Fixture { screen, engine, events, _listener } = f;
    drop(_listener);
    drop(engine);
    loop {
        let event = events.recv_timeout(WAIT).unwrap();
        let lost = matches!(event, Event::Lost(_));
        shell::dispatch(event);
        if lost {
            return screen;
        }
    }
}

// A question left behind by going to another screen is answered by no one: the next question's first choice does only what
// that question says.
#[test]
fn a_question_left_behind_does_not_answer_the_next() {
    let unsaved = json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}});
    let mut f = play_on_the_shell("question-left", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    open_reload(&ui);
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, unsaved.clone());
    assert_eq!(ui.global::<crate::NoticeState>().get_title().as_str(), "Reload fresh?");
    ui.global::<Bar>().invoke_home();
    assert!(!ui.global::<crate::NoticeState>().get_open());
    shell::quit_requested();
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, unsaved);
    assert_eq!(ui.global::<crate::NoticeState>().get_title().as_str(), "Save changes to Grand before quitting?");
    ui.global::<crate::NoticeState>().invoke_tapped(0); // Save
    loop {
        let r = f.engine.request();
        assert_ne!(r["method"], "performance.reload", "Save is no answer to the question left behind");
        if r["method"] == "library.save" {
            break;
        }
        f.reply(&r, json!({"result": {}}));
    }
}

// The question before quitting left behind the same way: closing the window asks again.
#[test]
fn a_quit_question_left_behind_is_asked_again() {
    let unsaved = json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}});
    let mut f = play_on_the_shell("quit-left", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    for _ in 0..2 {
        shell::quit_requested();
        let r = next_for(&mut f, "performance.info");
        f.reply(&r, unsaved.clone());
        assert!(ui.global::<crate::NoticeState>().get_open());
        assert_eq!(ui.global::<crate::NoticeState>().get_title().as_str(), "Save changes to Grand before quitting?");
        ui.global::<Bar>().invoke_home();
        assert!(!ui.global::<crate::NoticeState>().get_open());
    }
}

// The engine gone: the window still closes, as nothing of it can be saved or asked.
#[test]
fn closing_the_window_with_the_engine_gone_ends_the_ui() {
    let _screen = engine_gone(play_on_the_shell("quit-gone", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph()));
    shell::quit_requested();
    assert!(shell::quit_done());
}

// The engine goes while the changes are saved: the window stays, and closing it again ends it.
#[test]
fn an_engine_gone_under_the_save_does_not_hold_the_window() {
    let mut f = play_on_the_shell("quit-gone-saving", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    shell::quit_requested();
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}}));
    ui.global::<crate::NoticeState>().invoke_tapped(0); // Save
    next_for(&mut f, "library.save");
    let _screen = engine_gone(f);
    assert!(!shell::quit_done(), "not saved: the window stays");
    shell::quit_requested();
    assert!(shell::quit_done());
}

// The name asked before quitting, left by going to another screen: as canceled, so closing the window asks again.
#[test]
fn a_name_left_ungiven_does_not_hold_the_window() {
    let unsaved = json!({"result": {"id": "", "name": "", "unsaved": true}});
    let mut f = play_on_the_shell("quit-name-left", json!({"id": "", "name": "", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    shell::quit_requested();
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, unsaved.clone());
    ui.global::<crate::NoticeState>().invoke_tapped(0); // Save
    assert!(ui.global::<crate::KeyboardState>().get_open());
    ui.global::<Bar>().invoke_home();
    assert!(!ui.global::<crate::KeyboardState>().get_open());
    ui.global::<crate::NoticeState>().set_title("".into());
    shell::quit_requested();
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, unsaved);
    assert_eq!(ui.global::<crate::NoticeState>().get_title().as_str(), "Save changes to Untitled before quitting?");
}

// Capture is off while the buffer keeps nothing (issue #19): the action is dimmed, and pressing it
// says why instead of doing nothing.
#[test]
fn capture_says_why_it_is_off() {
    let f = play_on_the_shell("bar-capture-off", json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    let ui = f.screen.ui.clone_strong();
    let capture = labels(&f).iter().position(|l| l.0 == "Capture").expect("Capture on the bar");
    assert!(!labels(&f)[capture].1, "Capture is off while the buffer keeps nothing");
    ui.global::<Bar>().invoke_action(capture as i32);
    assert_eq!(ui.global::<Bar>().get_notice().as_str(), "Capture is off: the capture buffer keeps nothing");
}

fn open_reload(ui: &crate::Shell) {
    ui.global::<Bar>().invoke_more_tapped();
    ui.global::<crate::MenuState>().invoke_tapped(2); // under Play view and New Performance, the menu's last row: Reload fresh
}

// Reload fresh (issue 333): with unsaved edits it asks first (Cancel sends nothing, Reload sends performance.reload) and
// the chip, not the banner, names the wait; with none it sends at once.
#[test]
fn reload_fresh_asks_about_unsaved_edits_and_shows_the_load_calmly() {
    let mut f = play_on_the_shell("reload-asks", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    assert!(labels(&f).iter().all(|l| l.0 != "Reload fresh"), "never a button of the bar");
    open_reload(&ui);
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}}));
    assert_eq!(ui.global::<crate::NoticeState>().get_title().as_str(), "Reload fresh?");
    ui.global::<crate::NoticeState>().invoke_tapped(1); // Cancel
    open_reload(&ui);
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}}));
    ui.global::<crate::NoticeState>().invoke_tapped(0); // Reload
    let r = next_for(&mut f, "performance.reload");
    assert_eq!(r["params"], json!({}), "Cancel sent nothing; this is the one request");
    assert_eq!(ui.global::<Bar>().get_loading().as_str(), "Reloading Grand");
    assert_eq!(ui.get_engine().as_str(), "", "a wait is no warning");
    f.reply(&r, json!({"result": {"reloaded": true}}));
    assert_eq!(ui.global::<Bar>().get_loading().as_str(), "");
    assert_eq!(ui.global::<Bar>().get_notice().as_str(), "Performance reloaded.");
}

#[test]
fn reload_fresh_without_edits_sends_at_once_and_says_the_refusal_of_an_untitled_one() {
    let mut f = play_on_the_shell("reload-untitled", json!({"id": "", "name": "", "unsaved": false}), play_graph());
    let ui = f.screen.ui.clone_strong();
    // By buttons: Tab enters the bar, Next moves along the stops to "More", Confirm opens it, the dial goes to its last row and Confirm chooses it.
    assert!(shell::key("\t"));
    for _ in 0..20 {
        if ui.global::<Bar>().get_more_cursor() {
            break;
        }
        shell::act(Action::Move { pane: None, by: 1 });
    }
    assert!(ui.global::<Bar>().get_more_cursor(), "the cursor reaches More");
    shell::act(Action::Confirm(None));
    shell::act(Action::End(1));
    shell::act(Action::Confirm(None));
    let r = next_for(&mut f, "performance.info");
    f.reply(&r, json!({"result": {"id": "", "name": "", "unsaved": false}}));
    assert!(!ui.global::<crate::NoticeState>().get_open());
    let r = next_for(&mut f, "performance.reload");
    let said = "The open Performance was never saved; there is nothing to reload.";
    f.reply(&r, json!({"error": {"code": -32005, "message": said}}));
    assert!(ui.global::<Bar>().get_notice().as_str().ends_with(said), "the engine's message is shown as a notice");
    assert_eq!(ui.global::<Bar>().get_loading().as_str(), "");
}

// Play's title carries the edited mark while the Performance has unsaved edits, and none once it is saved: the
// engine's performance.info says which, and the mark is drawn right after the name (issue #531). The bar exports no
// box for the mark, so the title's pixels are compared with the mark shown and with it hidden at the same name.
#[test]
fn play_title_shows_the_edited_mark_only_while_unsaved() {
    let mut f = play_on_the_shell("bar-edited", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    let title = |f: &Fixture| -> Vec<slint::Rgb8Pixel> {
        let x0 = f.screen.ui.get_pill_x() as i32;
        let x1 = (f.screen.ui.get_pill_x() + f.screen.ui.get_pill_width()) as i32;
        (0..48).flat_map(|y| (x0..x1).map(move |x| f.screen.pixels[y as usize * f.screen.w + x as usize])).collect()
    };
    f.screen.frame();
    let marked = title(&f);
    // The same Performance with the mark hidden: only the mark's own pixels differ.
    ui.global::<Bar>().set_edited(false);
    f.screen.frame();
    let plain = title(&f);
    assert_eq!(marked.len(), plain.len(), "the same title's field both times");
    assert!(marked != plain, "unsaved: the mark changes the title's pixels");
    assert!(marked.iter().zip(plain.iter()).any(|(a, b)| a != b), "and only where the mark is drawn");
    // Saved: the engine says the Performance has nothing unsaved, and the mark is gone.
    let mut saved = play_on_the_shell("bar-saved", json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    saved.screen.frame();
    assert_eq!(title(&saved), plain, "saved: the title is as it is without the mark");
}

// While a notice is in the name's place (shell.rs `say`: a failed save with unsaved edits, a capture, a failed record),
// the edited mark follows the notice, not the name that is not drawn, and its glyph covers none of the notice's ink. The
// notice is the accent and the mark's glyph is the accent too, so the mark is made the background color and the accent
// pixels of the title's field are counted with the mark shown and hidden: the glyph may cover no ink.
#[test]
fn the_edited_mark_follows_a_notice_and_covers_none_of_it() {
    let mut f = play_on_the_shell("bar-notice-edited", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    let accent = f.screen.ui.global::<crate::Theme>().get_accent();
    let accent = slint::Rgb8Pixel { r: accent.red(), g: accent.green(), b: accent.blue() };
    let ink = |f: &Fixture| -> usize {
        let x0 = f.screen.ui.get_pill_x() as i32;
        let x1 = (f.screen.ui.get_pill_x() + f.screen.ui.get_pill_width()) as i32;
        (0..48).flat_map(|y| (x0..x1).map(move |x| f.screen.pixels[y as usize * f.screen.w + x as usize])).filter(|p| *p == accent).count()
    };
    // A save the engine refuses: the notice, and the Performance stays unsaved.
    ui.global::<Bar>().invoke_action(2);
    let r = request(&mut f, "library.save", &json!({"undo": "", "redo": ""}));
    f.reply(&r, json!({"error": {"code": -32000, "message": "The disk is full"}}));
    assert_eq!(ui.global::<Bar>().get_notice().as_str(), "Not saved: The disk is full", "the refusal is a notice");
    let was = f.screen.pixels.clone();
    f.screen.ui.global::<crate::Theme>().set_edited_mark(f.screen.ui.global::<crate::Theme>().get_background());
    f.screen.frame();
    let plain = ink(&f);
    assert!(was.iter().zip(f.screen.pixels.iter()).any(|(a, b)| a != b), "the mark draws while the notice is shown");
    ui.global::<Bar>().set_edited(false);
    f.screen.frame();
    assert_eq!(ink(&f), plain, "the mark's glyph covers none of the notice's ink");
}

// A name too long for the field is cut (PathTitle): the mark is drawn after what the title shows, and clear of the
// loading chip at the field's right edge. The mark is made the background color, so what changes between the two frames
// is the glyph alone; no pixel of the title's ink (the theme's text) and no pixel of the chip (the warning color) changes.
#[test]
fn the_edited_mark_clears_a_cut_title_and_the_loading_chip() {
    use crate::BarAction;
    for (w, h, scale) in [(800, 480, 1.0), (640, 480, 1.0)] {
        let mut s = Screen::sized(w, h);
        s.set_scale(scale);
        let bar = s.ui.global::<Bar>();
        bar.set_title_field(true);
        bar.set_edited(true);
        bar.set_actions(slint::ModelRc::new(slint::VecModel::from(vec![BarAction { label: "Undo Volume of Keys".into(), enabled: true, cursor: false, icon: 1, on: false }, BarAction { label: "Save".into(), enabled: true, cursor: false, icon: 0, on: false }])));
        bar.set_home_button(true);
        bar.set_back(true);
        bar.set_path(slint::ModelRc::new(slint::VecModel::from(vec![slint::SharedString::from("Grand Piano with a rather long name that goes on and on and on and on and on and on and on and on and on")])));
        drop(bar);
        s.ui.set_screen(3);
        s.frame();
        assert!(s.ui.get_title_cut(), "{w}: the name is cut (pill {}x{})", s.ui.get_pill_x(), s.ui.get_pill_width());
        let text = s.ui.global::<crate::Theme>().get_text();
        let text = slint::Rgb8Pixel { r: text.red(), g: text.green(), b: text.blue() };
        let warning = s.ui.global::<crate::Theme>().get_warning();
        let warning = slint::Rgb8Pixel { r: warning.red(), g: warning.green(), b: warning.blue() };
        let count = |s: &Screen, c: slint::Rgb8Pixel| s.pixels.iter().filter(|p| **p == c).count();
        s.ui.global::<crate::Theme>().set_edited_mark(s.ui.global::<crate::Theme>().get_background());
        s.frame();
        let plain = count(&s, text);
        let plain_frame = s.pixels.clone();
        s.ui.global::<Bar>().set_loading("Loading Grand".into());
        s.frame();
        let (cut, chip) = (count(&s, text), count(&s, warning));
        s.ui.global::<crate::Theme>().set_edited_mark(s.ui.global::<crate::Theme>().get_accent());
        s.frame();
        assert_eq!(count(&s, text), cut, "{w}: the mark's glyph covers none of the cut title's ink");
        assert_eq!(count(&s, warning), chip, "{w}: the mark's glyph covers none of the loading chip");
        s.ui.global::<Bar>().set_loading("".into());
        s.frame();
        assert_eq!(count(&s, text), plain, "{w}: without the chip the title is as it was");
        assert!(s.pixels != plain_frame, "{w}: the mark draws");
    }
}

// Command-Z and Shift-Command-Z (Control off a Mac) are Undo and Redo on a computer (issue #25), as the JUCE window had
// them: typed on the window, they send what the top bar's Undo and Redo send, and a disabled one sends nothing.
#[test]
fn command_z_undoes_and_shift_command_z_redoes() {
    use slint::platform::{Key, WindowEvent};
    let mut f = play_on_the_shell("bar-shortcuts", json!({"id": "p1", "name": "Grand", "unsaved": true}), play_graph());
    let ui = f.screen.ui.clone_strong();
    let none = json!({"undo": "", "redo": ""});
    let typed = |text: &str, shift: bool| {
        let w = ui.window();
        let keys: Vec<slint::SharedString> = [Some(Key::Control.into()), shift.then(|| Key::Shift.into()), Some(text.into())].into_iter().flatten().collect();
        for k in &keys {
            w.dispatch_event(WindowEvent::KeyPressed { text: k.clone() });
        }
        for k in keys.iter().rev() {
            w.dispatch_event(WindowEvent::KeyReleased { text: k.clone() });
        }
    };
    typed("z", false);
    let r = request(&mut f, "edit.undo", &none);
    assert_eq!(r["method"], "edit.undo", "Command-Z undoes");
    f.reply(&r, json!({"result": {"undo": "", "redo": "Volume of Keys"}}));
    typed("z", false); // Undo is off now: nothing is sent, so the next request is the redo's
    typed("Z", true);
    let r = request(&mut f, "edit.redo", &none);
    assert_eq!(r["method"], "edit.redo", "a disabled Undo sent nothing; Shift-Command-Z redoes");
    assert_eq!(r["params"], json!({}), "nothing else is sent with it");
}

// The top bar's icons (#961) are the bar's gap apart unless the device profile asks for more (`topBar.iconSpacing`, the
// FANTOM's 16): then each icon's box is that far from the next, measured from where Back, Home and the open apps are drawn.
#[test]
fn the_profiles_icon_spacing_spaces_the_bars_icons() {
    let fantom = crate::profile::Profile::load(Some("fantom-07")).unwrap();
    let desktop = crate::profile::Profile::load(None).unwrap();
    assert_eq!((fantom.bar_spacing, desktop.bar_spacing), (16., 0.), "the FANTOM's, and none on a computer");
    let mut s = Screen::sized(1280, 720);
    s.frame();
    let step = |s: &mut Screen, spacing: f32| {
        s.ui.global::<Bar>().set_icon_spacing(spacing);
        s.frame();
        let found = labeled_at(&s.ui);
        let x = |label: &str| found.iter().find(|(l, _)| l == label).unwrap_or_else(|| panic!("no {label} in {found:?}")).1;
        (x("Home") - x("Back"), x("Open apps") - x("Home"))
    };
    let theme = s.ui.global::<crate::Theme>();
    let (apps, gap) = (theme.get_icon() + 2. * theme.get_pad_tight(), theme.get_pad_narrow());
    assert_eq!(step(&mut s, 0.), (apps + gap, apps + gap), "none asked: the bar's gap");
    assert_eq!(step(&mut s, fantom.bar_spacing), (apps + 16., apps + 16.), "the FANTOM's");
}

/// Every accessible item's label and where its left edge is in the window.
fn labeled_at(ui: &crate::Shell) -> Vec<(String, f32)> {
    use slint::private_unstable_api::re_exports::{AccessibleStringProperty, ItemRc, WindowInner};
    fn walk(item: ItemRc, out: &mut Vec<(String, f32)>) {
        if item.is_accessible() {
            if let Some(label) = item.accessible_string_property(AccessibleStringProperty::Label) {
                out.push((label.to_string(), item.map_to_window(item.geometry().origin).x));
            }
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            walk(c, out);
            child = next;
        }
    }
    let mut out = Vec::new();
    walk(ItemRc::new_root(WindowInner::from_pub(ui.window()).try_component().expect("the window's component")), &mut out);
    out
}
