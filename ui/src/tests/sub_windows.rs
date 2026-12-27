// SPDX-License-Identifier: AGPL-3.0-or-later
//! The windows over the screen (issue #356): a menu, a question, the text form and the app switcher are panels over the
//! screen behind on a large and a medium screen and take a small one whole, with their title and Back in the top bar. The
//! picker, which takes a medium one too, is in setlist_edit.rs. Which it is follows the screen, or what the profile says.

use super::bar::play_on_the_shell;
use super::*;
use crate::{KeyboardState, MenuState, NoticeState, SubWindows, SwitcherState, TempoState};

/// The screens: 1280x720 at the scale 1 (large), the FANTOM-07's (medium), a small one.
const LARGE: (usize, usize, f32) = (1280, 720, 1.0);
const MEDIUM: (usize, usize, f32) = (1280, 720, 1.55);
const SMALL: (usize, usize, f32) = (480, 320, 1.0);

/// A tap in the corner of the area under the bar, which no panel reaches.
pub fn tap_beside(f: &mut Fixture) {
    f.screen.frame();
    let at = (2., f.screen.ui.get_content_top() + 2.);
    super::owner::finger_on(&f.screen.ui, at, at, 1);
}

const TITLE: &str = "Delete Grand?";

/// Each window as the shell opens it (by its kind and the title it has), and whether it is open.
type Kind = (&'static str, &'static str, fn(), fn(&Shell) -> bool);
fn kinds() -> [Kind; 5] {
    [
        ("menu", "More", || WINDOW_UI.with(|u| u.borrow().as_ref().unwrap().global::<Bar>().invoke_more_tapped()), |ui| ui.global::<MenuState>().get_open()),
        ("question", TITLE, || shell::ask(TITLE, "It goes from the library.", &["Delete", "Cancel"]), |ui| ui.global::<NoticeState>().get_open()),
        ("text", "Rename Grand", || shell::prompt("Rename Grand", "Grand"), |ui| ui.global::<KeyboardState>().get_open()),
        ("tempo", "Tempo", || WINDOW_UI.with(|u| u.borrow().as_ref().unwrap().global::<Bar>().invoke_tempo_tapped()), |ui| ui.global::<TempoState>().get_open()),
        ("switcher", "Open apps", || WINDOW_UI.with(|u| u.borrow().as_ref().unwrap().global::<Bar>().invoke_apps_tapped()), |ui| ui.global::<SwitcherState>().get_open()),
    ]
}

thread_local! { static WINDOW_UI: std::cell::RefCell<Option<Shell>> = const { std::cell::RefCell::new(None) }; }

/// Play on a device's shell with a typing keyboard, at `size`.
fn play_at(name: &str, (w, h, scale): (usize, usize, f32)) -> Fixture {
    let mut f = play_on_the_shell(name, json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    shell::set_text_on_screen(false);
    WINDOW_UI.with(|u| *u.borrow_mut() = Some(f.screen.ui.clone_strong()));
    f.screen.resize(w, h);
    f.screen.set_scale(scale);
    f.screen.frame();
    f
}

/// Every kind opened and closed at `size`: over the screen or whole, as `whole` says.
fn check(name: &str, size: (usize, usize, f32), whole: bool) {
    let mut f = play_at(name, size);
    check_kinds(&mut f, name, whole);
}

fn check_kinds(f: &mut Fixture, name: &str, whole: bool) {
    let ui = f.screen.ui.clone_strong();
    let actions = |ui: &Shell| (ui.global::<Bar>().get_actions().row_count(), ui.global::<Bar>().get_extra());
    let (title_before, actions_before) = (title(&ui), actions(&ui));
    for (kind, name_of, open, is_open) in kinds() {
        let what = format!("{name}: {kind}");
        open();
        assert!(is_open(&ui), "{what} opened");
        f.screen.frame();
        shot(&f.screen, &format!("sub-{name}-{kind}"));
        assert_eq!(ui.get_screen(), 3, "{what}: Play is still the screen behind");
        // A panel's header closes it by an x, still a button named Close (#962).
        if !whole && matches!(kind, "menu" | "tempo") {
            let buttons = super::bar::accessible_buttons(&ui);
            assert!(buttons.iter().any(|b| b == "Close"), "{what}: no Close in {buttons:?}");
        }
        if whole {
            assert_eq!(title(&ui), name_of, "{what}: the bar says what is open");
            // The switcher has no header there: its Clear all is the bar's one action (#969).
            let own = usize::from(kind == "switcher");
            assert_eq!(actions(&ui), (own, false), "{what}: the actions of the screen behind are away");
        } else {
            assert_eq!((title(&ui), actions(&ui)), (title_before.clone(), actions_before), "{what}: the bar is the screen's own");
        }
        // A panel is closed by a tap beside it; what takes the screen has no beside.
        tap_beside(f);
        assert_eq!(is_open(&ui), whole, "{what}: a tap in the corner");
        if whole {
            ui.global::<Bar>().invoke_back_tapped();
            assert!(!is_open(&ui), "{what}: Back closes it");
        }
        assert_eq!((title(&ui), ui.get_screen(), actions(&ui)), (title_before.clone(), 3, actions_before), "{what}: closed, the screen as it was left");
        // EXIT closes either.
        open();
        shell::act(Action::Cancel(None));
        assert!(!is_open(&ui) && ui.get_screen() == 3 && title(&ui) == title_before, "{what}: EXIT closes it alone");
    }
}

#[test]
fn a_large_screen_shows_them_as_panels() {
    check("large", LARGE, false);
}

#[test]
fn a_medium_screen_shows_the_short_ones_as_panels() {
    check("medium", MEDIUM, false);
}

#[test]
fn a_small_screen_gives_them_all_of_it() {
    check("small", SMALL, true);
}

// The profile's screens[0].subWindows decides over the size: a medium screen told it is small, a small one told it is large.
#[test]
fn the_profile_says_the_class_over_the_size() {
    let mut f = play_at("as-small", MEDIUM);
    f.screen.ui.global::<SubWindows>().set_screen(1);
    check_kinds(&mut f, "as-small", true);
    drop(f);
    let mut f = play_at("as-large", SMALL);
    f.screen.ui.global::<SubWindows>().set_screen(3);
    check_kinds(&mut f, "as-large", false);
}

#[test]
fn the_shell_takes_the_class_from_its_profile() {
    let mut profile = crate::profile::Profile::load(Some("fantom-07")).unwrap();
    profile.sub_windows = 1;
    let _shared_file = ROUTING_FILE.lock().unwrap_or_else(|e| e.into_inner());
    let f = Fixture::with("sub-profile", &profile);
    assert!(f.screen.ui.invoke_takes_screen(false), "small, whatever the window's size");
}

// A window made smaller while a question is open gives it the whole screen, with its title in the bar, and larger again a panel.
#[test]
fn a_window_resized_under_an_open_question_changes_its_form() {
    let mut f = play_at("resized", LARGE);
    shell::ask(TITLE, "It goes from the library.", &["Delete", "Cancel"]);
    let ui = f.screen.ui.clone_strong();
    assert_ne!(title(&ui), TITLE);
    for (size, whole) in [(SMALL, true), (LARGE, false)] {
        f.screen.resize(size.0, size.1);
        f.screen.frame();
        shell::knobs_again(); // the shell's next look at the screen
        assert_eq!(title(&ui) == TITLE, whole, "{size:?}");
    }
    assert!(ui.global::<NoticeState>().get_open());
}
