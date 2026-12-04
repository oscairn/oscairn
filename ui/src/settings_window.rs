// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings window (#25): on a computer the Settings app opens in a window of its own, one at a time (a second request
//! brings the first forward), and closing it does not end the program. The window is a second `Shell` showing the Settings
//! screen alone, with an app and an engine connection of its own (shell.rs, window 1); what it changes is the engine's or a
//! file's, which the main window follows as it did when Settings was a screen in it. On a device there is one shell and
//! Settings stays a screen in it: nothing is set up, so `open` says no.

use crate::profile::Profile;
use crate::shell::{self, Screen};
use crate::{theme, Shell};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::PathBuf;

/// The window's app.
const ID: usize = 1;

thread_local! {
    /// What opening needs: the engine's socket and the profile. Set only where windows are the structure (a computer).
    static SETUP: RefCell<Option<(PathBuf, Profile)>> = const { RefCell::new(None) };
    /// The window, once made, kept hidden after it is closed; with the timer that follows the theme chosen.
    static WINDOW: RefCell<Option<(Shell, slint::Timer)>> = const { RefCell::new(None) };
}

/// Lets Settings open in its own window; not called on a device.
pub fn set_up(socket: PathBuf, profile: &Profile) {
    if !profile.on_device {
        SETUP.with(|s| *s.borrow_mut() = Some((socket, profile.clone())));
    }
}

/// Opens the Settings window, or brings it forward if it is open; false when windows are not set up (a device, or a test),
/// where the caller shows the screen in its own window.
pub fn open() -> bool {
    let Some((socket, profile)) = SETUP.with(|s| s.borrow().clone()) else { return false };
    if WINDOW.with(|w| w.borrow().is_none()) {
        match make(socket, &profile) {
            Ok(window) => WINDOW.with(|w| *w.borrow_mut() = Some(window)),
            Err(e) => {
                eprintln!("oscairn-ui: the Settings window: {e}");
                return false;
            }
        }
    }
    let ui = WINDOW.with(|w| w.borrow().as_ref().map(|w| w.0.clone_strong())).expect("made above");
    // A closed window went back to Home: the Settings app opens again, from its first page.
    shell::go_in(ID, Screen::Settings);
    if ui.show().is_ok() {
        focus(&ui);
    }
    true
}

/// Tests: the window, if one was made.
#[cfg(test)]
pub fn window() -> Option<Shell> {
    WINDOW.with(|w| w.borrow().as_ref().map(|w| w.0.clone_strong()))
}

fn make(socket: PathBuf, profile: &Profile) -> Result<(Shell, slint::Timer), String> {
    let ui = Shell::new().map_err(|e| e.to_string())?;
    let places = theme::Places::found();
    theme::attach(&ui);
    theme::apply(&ui, &theme::chosen(&places, &crate::settings::chosen_theme(), &profile.theme));
    let watch = slint::Timer::default();
    theme::follow(&ui, places, profile.theme.clone(), &watch);
    shell::show_settings(&ui, crate::settings::top_bar(profile.top_bar));
    // The close box goes Back to Home, which hides the window; the program goes on.
    ui.window().on_close_requested(|| {
        shell::go_in(ID, Screen::Home);
        slint::CloseRequestResponse::HideWindow
    });
    let weak = ui.as_weak();
    shell::start(ID, &ui, socket, profile, move |event| {
        let _ = weak.upgrade_in_event_loop(move |_| shell::dispatch_in(ID, event));
    })
    .map_err(|e| e.to_string())?;
    Ok((ui, watch))
}

/// The window in front, which a window that was already open may not be.
#[cfg(target_os = "macos")]
fn focus(ui: &Shell) {
    use slint::winit_030::WinitWindowAccessor;
    ui.window().with_winit_window(|w| w.focus_window());
}

#[cfg(not(target_os = "macos"))]
fn focus(_: &Shell) {}
