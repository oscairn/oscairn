// SPDX-License-Identifier: AGPL-3.0-or-later
//! The desktop's windows (#25). A computer starts in multi-window mode unless `--single-window` is given: Home is the first
//! window (shell.rs window 0), and every app opens in a window of its own, one per app (a second request brings it forward),
//! closed independently without ending the program. Each app window is another `Shell` with an app and an engine connection
//! of its own (shell.rs keeps an app per window); what it changes is the engine's or a file's, which the other windows follow.
//! A screen of another app asked for in a window (the Setlist's Play) shows in that app's window. Menus, pickers and questions
//! stay over the window that asked: each is its own shell's. A device, and single-window mode, set nothing up: every app is a
//! screen in the one shell and `open` says no.

use crate::places::{self, Place};
use crate::profile::Profile;
use crate::shell::{self, Screen};
use crate::{theme, Shell};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The apps with a window of their own, in their windows' order (window `i + 1`), with the screen each opens on.
pub const APPS: [(&str, Screen); 5] = [
    ("oscairn.performance", Screen::Play),
    ("oscairn.library", Screen::Library),
    ("oscairn.setlist", Screen::Setlist),
    ("oscairn.settings", Screen::Settings),
    ("oscairn.recordings", Screen::Recorder),
];

/// The least size of a computer's window in logical pixels (the JUCE main window's was the same): every screen fits it.
pub const LEAST: (f32, f32) = (900., 620.);

/// A computer's window: titled `title` (the app's name; "Oscairn" for Home's or the one window), resizable down to `LEAST`.
pub fn dress(ui: &Shell, title: &str) {
    ui.set_window_title(title.into());
    ui.set_least_width(LEAST.0);
    ui.set_least_height(LEAST.1);
}

/// Home's window and one per app.
pub const COUNT: usize = APPS.len() + 1;

/// The app a screen is part of; none for Home.
pub fn app_of(screen: Screen) -> Option<&'static str> {
    Some(match screen {
        Screen::Home => return None,
        Screen::Setlist => "oscairn.setlist",
        Screen::Library => "oscairn.library",
        Screen::Settings => "oscairn.settings",
        Screen::Recorder => "oscairn.recordings",
        _ => "oscairn.performance",
    })
}

/// The window a screen shows in, in multi-window mode: 0 for Home.
pub fn window_of(screen: Screen) -> usize {
    app_of(screen).and_then(|app| APPS.iter().position(|a| a.0 == app)).map_or(0, |i| i + 1)
}

/// Tests: where an app window's engine events go, tagged with the window.
#[cfg(test)]
pub type Posted = std::sync::mpsc::Sender<(usize, crate::client::Event<shell::Request>)>;

struct Setup {
    socket: PathBuf,
    profile: Profile,
    home: slint::Weak<Shell>,
}

thread_local! {
    /// What opening needs: the engine's socket, the profile and Home's window. Set only in multi-window mode.
    static SETUP: RefCell<Option<Setup>> = const { RefCell::new(None) };
    /// Each app's window once made, kept hidden after it is closed; with the timer that follows the theme chosen.
    static WINDOWS: RefCell<[Option<(Shell, slint::Timer)>; COUNT]> = const { RefCell::new([const { None }; COUNT]) };
    /// Each window's place by its `name`, as the file had it and as it moved since; none on a device, which keeps none.
    static PLACES: RefCell<Option<BTreeMap<String, Place>>> = const { RefCell::new(None) };
    /// The window with the focus, which the menu bar's items are about.
    static IN_FRONT: RefCell<Option<(usize, slint::Weak<Shell>)>> = const { RefCell::new(None) };
    /// Tests: where the app windows' engine events go instead of the event loop the headless tests do not run.
    #[cfg(test)]
    static POST: RefCell<Option<Posted>> = const { RefCell::new(None) };
}

/// Multi-window mode, with `home` as Home's window; not called on a device or in single-window mode.
pub fn set_up(socket: PathBuf, profile: &Profile, home: &Shell) {
    if !profile.on_device {
        SETUP.with(|s| *s.borrow_mut() = Some(Setup { socket, profile: profile.clone(), home: home.as_weak() }));
    }
}

/// A window's name in the places' file: its app's id, `home` for Home's or the one window.
fn name(id: usize) -> &'static str {
    id.checked_sub(1).map_or("home", |i| APPS[i].0)
}

/// Reads where the windows were and puts Home's (or the one window) there; not called on a device.
pub fn keep_places(home: &Shell) {
    let text = crate::settings::config_dir().and_then(|dir| places::read(&dir.join("windows.json")).ok());
    places_from(&text.unwrap_or_default());
    put(home, 0);
    follow_window(home, 0);
}

pub fn places_from(text: &str) {
    let names: Vec<&str> = (0..COUNT).map(name).collect();
    PLACES.with(|p| *p.borrow_mut() = Some(places::parse(text, &names, LEAST)));
}

/// Keeps where the windows are for the next start, as the program ends.
pub fn write_places() {
    let Some(text) = PLACES.with(|p| p.borrow().as_ref().filter(|p| !p.is_empty()).map(places::text)) else { return };
    let Some(dir) = crate::settings::config_dir() else { return };
    if let Err(e) = crate::settings_look::write_atomic(&dir.join("windows.json"), &text) {
        eprintln!("oscairn-ui: the windows' places are not kept: {e}");
    }
}

/// Puts window `id` where it was, before it is shown.
fn put(ui: &Shell, id: usize) {
    let Some(place) = PLACES.with(|p| p.borrow().as_ref().and_then(|p| p.get(name(id)).copied())) else { return };
    set_place(ui, &place);
}

fn set_place(ui: &Shell, place: &Place) {
    ui.window().set_size(slint::LogicalSize::new(place.size.0 as f32, place.size.1 as f32));
    if let Some((x, y)) = place.at {
        // The desktop's units are points on macOS and pixels elsewhere (places.rs).
        ui.window().set_position(if cfg!(target_os = "macos") {
            slint::WindowPosition::Logical(slint::LogicalPosition::new(x as f32, y as f32))
        } else {
            slint::WindowPosition::Physical(slint::PhysicalPosition::new(x as i32, y as i32))
        });
    }
}

/// Whether apps open in windows of their own.
pub fn multi() -> bool {
    SETUP.with(|s| s.borrow().is_some())
}

/// `screen` asked for in window `from`: in multi-window mode, a screen of another app shows in that app's window (made, or
/// brought forward) and true is returned; false where the screen is the asking window's (Home's is always), or with one shell.
/// Home asks for an app (its tiles, the start page): an open window is brought forward on the screen it is on.
pub fn elsewhere(from: usize, screen: Screen) -> bool {
    let to = window_of(screen);
    to != 0 && to != from && multi() && open(to, (from != 0).then_some(screen))
}

/// Opens app window `id` (1 and up, `APPS`' order), or brings it forward if it is open. `screen` is shown in it; with none,
/// an open window keeps its screen and a closed one opens on its app's first. False when there are no windows (a device,
/// single-window mode, a test) or the window could not be made.
pub fn open(id: usize, screen: Option<Screen>) -> bool {
    if !(1..COUNT).contains(&id) {
        return false;
    }
    let Some((socket, profile)) = SETUP.with(|s| s.borrow().as_ref().map(|s| (s.socket.clone(), s.profile.clone()))) else { return false };
    let made = WINDOWS.with(|w| w.borrow()[id].is_some());
    if !made {
        match make(id, socket, &profile) {
            Ok(window) => WINDOWS.with(|w| w.borrow_mut()[id] = Some(window)),
            Err(e) => {
                eprintln!("oscairn-ui: the {} window: {e}", APPS[id - 1].0);
                return false;
            }
        }
    }
    let ui = window(id).expect("made above");
    // A closed window went back to Home: it opens again on its app's first screen.
    match screen {
        Some(screen) => shell::go_in(id, screen),
        None if shell::screen_in(id) == Some(Screen::Home) => shell::go_in(id, APPS[id - 1].1),
        None => {}
    }
    // Brought forward: its app is the one used last again (a new window's `go` said so already).
    if made {
        shell::fronted(id);
    }
    if !ui.window().is_visible() {
        put(&ui, id);
    }
    if ui.show().is_ok() {
        focus(&ui);
    }
    true
}

/// The on-screen keyboard's window (#992) for window `owner`'s keyboard: a shell showing the playing keyboard alone, wide
/// and short, resizable; none with one shell (a device, single-window mode, the tests that set nothing up), where the
/// keyboard is a drawer instead. Its close box closes the keyboard, its notes let go.
pub fn piano_window(owner: usize) -> Option<(Shell, slint::Timer)> {
    let profile = SETUP.with(|s| s.borrow().as_ref().map(|s| s.profile.clone()))?;
    let ui = Shell::new().map_err(|e| eprintln!("oscairn-ui: the keyboard window: {e}")).ok()?;
    ui.set_window_title("On-screen keyboard".into());
    ui.set_least_width(600.);
    ui.set_least_height(200.);
    ui.set_piano_window(true);
    ui.window().set_size(slint::LogicalSize::new(1200., 280.));
    let watch = themed(&ui, &profile);
    shell::wire_piano_window(&ui, owner);
    Some((ui, watch))
}

/// A window shown and brought forward (`on`), or hidden.
pub fn show(ui: &Shell, on: bool) {
    if !on {
        let _ = ui.hide();
    } else if !ui.window().is_visible() && ui.show().is_ok() {
        focus(ui);
    }
}

/// Opens an app's window by the app's id (the macOS menu's); false for an app with no window.
#[cfg(any(target_os = "macos", test))]
pub fn open_app(app: &str) -> bool {
    APPS.iter().position(|a| a.0 == app).is_some_and(|i| open(i + 1, None))
}

/// Brings Home's window forward (the top bar's Home in an app window, the quit question); false with one shell.
pub fn front_home() -> bool {
    let home = SETUP.with(|s| s.borrow().as_ref().and_then(|s| s.home.upgrade()));
    if let Some(home) = &home {
        let _ = home.show();
        focus(home);
    }
    home.is_some()
}

/// App window `id`, if it was made.
pub fn window(id: usize) -> Option<Shell> {
    WINDOWS.with(|w| w.borrow().get(id).and_then(|w| w.as_ref().map(|w| w.0.clone_strong())))
}

/// Tests: the app windows' engine events are sent to `tx`, tagged with the window, for the test to dispatch.
#[cfg(test)]
pub fn post_to(tx: Posted) {
    POST.with(|p| *p.borrow_mut() = Some(tx));
}

/// A window in the theme and with the look the settings choose, and the timer that follows them.
pub fn themed(ui: &Shell, profile: &Profile) -> slint::Timer {
    let places = theme::Places::found();
    theme::attach(ui);
    ui.global::<crate::Theme>().set_touch_primary(profile.touch_primary);
    ui.global::<crate::Theme>().set_touch_feedback(profile.touch_feedback);
    ui.global::<crate::Theme>().set_reorder(profile.reorder);
    ui.global::<crate::Bar>().set_icon_spacing(profile.bar_spacing);
    theme::apply(ui, &theme::chosen(&places, &crate::settings::chosen_theme(), &profile.theme));
    ui.global::<crate::Theme>().set_tab_placement_setting(crate::settings::tab_placement());
    let watch = slint::Timer::default();
    theme::follow(ui, places, profile.theme.clone(), &watch);
    shell::show_settings(ui, crate::settings::top_bar(profile.top_bar));
    watch
}

fn make(id: usize, socket: PathBuf, profile: &Profile) -> Result<(Shell, slint::Timer), String> {
    let ui = Shell::new().map_err(|e| e.to_string())?;
    dress(&ui, crate::home::APPS.iter().find(|a| a.id == APPS[id - 1].0).map_or("Oscairn", |a| a.name));
    let watch = themed(&ui, profile);
    // The close box goes Back to Home, which hides the window; the program goes on.
    ui.window().on_close_requested(move || {
        shell::go_in(id, Screen::Home);
        slint::CloseRequestResponse::HideWindow
    });
    #[cfg(test)]
    let post = {
        let tx = POST.with(|p| p.borrow().clone());
        move |event| {
            if let Some(tx) = &tx {
                let _ = tx.send((id, event));
            }
        }
    };
    #[cfg(not(test))]
    let post = {
        let weak = ui.as_weak();
        move |event| {
            let _ = weak.upgrade_in_event_loop(move |_| shell::dispatch_in(id, event));
        }
    };
    shell::start(id, &ui, socket, profile, post).map_err(|e| e.to_string())?;
    follow_window(&ui, id);
    Ok((ui, watch))
}

/// The window in front, which a window that was already open may not be.
#[cfg(feature = "desktop")]
fn focus(ui: &Shell) {
    use slint::winit_030::WinitWindowAccessor;
    ui.window().with_winit_window(|w| w.focus_window());
}

#[cfg(not(feature = "desktop"))]
fn focus(_: &Shell) {}

/// Follows the system's events of window `id`: its place as it is moved and sized, and its focus. A click on an app's window
/// makes its app the one used last again (`shell::fronted`), after the event, outside any app's turn; a window that comes to
/// the front where no display shows it any more (its display was unplugged) is brought back.
#[cfg(feature = "desktop")]
fn follow_window(ui: &Shell, id: usize) {
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |window, event| {
        match event {
            WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                if let Some(place) = window.with_winit_window(|w| place_of(w, window.scale_factor().into())).flatten() {
                    keep(id, place);
                }
            }
            WindowEvent::Focused(false) => focused(id, &weak, false),
            WindowEvent::Focused(true) => {
                focused(id, &weak, true);
                let weak = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    #[cfg(target_os = "macos")]
                    crate::macos::install_menu();
                    if id != 0 {
                        shell::fronted(id);
                    }
                    if let Some(ui) = weak.upgrade() {
                        bring_back(&ui);
                    }
                });
            }
            _ => {}
        }
        EventResult::Propagate
    });
}

#[cfg(not(feature = "desktop"))]
fn follow_window(_: &Shell, _: usize) {}

/// Window `id` took the focus or lost it.
#[cfg(any(feature = "desktop", test))]
pub fn focused(id: usize, ui: &slint::Weak<Shell>, on: bool) {
    IN_FRONT.with(|f| {
        let mut f = f.borrow_mut();
        if on {
            *f = Some((id, ui.clone()));
        } else if f.as_ref().is_some_and(|f| f.0 == id) {
            *f = None;
        }
    });
}

/// Whether the top bar of the window in front offers Undo, or Redo: its button (the icons of topbar.slint) is there, enabled.
#[cfg(any(target_os = "macos", test))]
pub fn offers_history(redo: bool) -> bool {
    use slint::Model;
    let icon = if redo { 2 } else { 1 };
    in_front().is_some_and(|ui| ui.global::<crate::Bar>().get_actions().iter().any(|a| a.icon == icon && a.enabled))
}

/// The Edit menu's Undo and Redo: what the keys do in the window in front (shell.rs `shortcut`).
#[cfg(any(target_os = "macos", test))]
pub fn history(redo: bool) {
    if let Some(ui) = in_front() {
        ui.invoke_shortcut("z".into(), redo);
    }
}

#[cfg(any(target_os = "macos", test))]
fn in_front() -> Option<Shell> {
    IN_FRONT.with(|f| f.borrow().as_ref().and_then(|f| f.1.upgrade()))
}

#[cfg(any(feature = "desktop", test))]
fn keep(id: usize, place: Place) {
    PLACES.with(|p| {
        if let Some(places) = p.borrow_mut().as_mut() {
            places.insert(name(id).into(), place);
        }
    });
}

/// Where a window is, `scale` pixels to the logical one; none while it fills its display or is minimized, so that it opens at
/// the size it had before.
#[cfg(feature = "desktop")]
fn place_of(w: &slint::winit_030::winit::window::Window, scale: f64) -> Option<Place> {
    if w.fullscreen().is_some() || w.is_maximized() || w.is_minimized() == Some(true) {
        return None;
    }
    // The corner winit makes a window at: on macOS that of its content, in points, elsewhere that of its frame.
    let (corner, unit) = if cfg!(target_os = "macos") { (w.inner_position(), w.scale_factor()) } else { (w.outer_position(), 1.) };
    let size = w.inner_size();
    // (A window going away says it has no size.)
    (size.width > 0 && size.height > 0).then(|| Place { at: corner.ok().map(|c| (c.x as f64 / unit, c.y as f64 / unit)), size: (size.width as f64 / scale, size.height as f64 / scale) })
}

#[cfg(feature = "desktop")]
fn bring_back(ui: &Shell) {
    use slint::winit_030::WinitWindowAccessor;
    let back = ui.window().with_winit_window(|w| {
        let first = w.primary_monitor();
        let displays: Vec<places::Display> = first
            .into_iter()
            .chain(w.available_monitors())
            .map(|m| {
                let (at, size, scale) = (m.position(), m.size(), m.scale_factor());
                let (pixels, unit) = if cfg!(target_os = "macos") { (scale, 1.) } else { (1., scale) };
                places::Display { at: (at.x as f64 / pixels, at.y as f64 / pixels), size: (size.width as f64 / pixels, size.height as f64 / pixels), unit }
            })
            .collect();
        places::brought_back(&place_of(w, ui.window().scale_factor().into())?, &displays)
    });
    if let Some(place) = back.flatten() {
        set_place(ui, &place);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_screen_shows_in_its_apps_window() {
        assert_eq!(window_of(Screen::Home), 0);
        for (i, (app, first)) in APPS.iter().enumerate() {
            assert_eq!((window_of(*first), app_of(*first)), (i + 1, Some(*app)), "{app}");
        }
        // The Performance app's screens all share its window.
        for screen in [Screen::Chain, Screen::Sounds, Screen::Params, Screen::Scene, Screen::Parts, Screen::Mixer, Screen::Controls, Screen::Routing, Screen::Panel] {
            assert_eq!(window_of(screen), 1, "{screen:?}");
        }
    }
}
