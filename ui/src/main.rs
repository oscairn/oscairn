// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn's UI in Rust (docs/rust-ui.md):
//!   oscairn-ui [--profile ID|FILE] [--socket PATH] [--handover FILE] [--plugins DIR]
//! The profile: a built-in's id or a file (else OSCAIRN_PROFILE; else this computer's). The
//! engine's control socket: PATH, else /run/oscairn/engine.sock (a device's engine-only start).
//! With --handover, a screen not yet ported ends the program with status 3 and its name (the
//! JUCE app's --app) in FILE, for the start script to give the display to the JUCE app.
//! It never ends because the engine is slow or gone: it says so and waits.

mod browser;
mod chain;
mod client;
mod controls;
mod grid;
mod home;
mod keyboard;
mod keystrip;
mod knobs;
mod lamps;
mod library;
mod menu;
mod mixer;
mod nav;
mod notice;
mod palette;
mod params;
mod tabs;
mod fm;
mod piano;
mod part;
mod row;
mod parts;
mod play;
mod profile;
mod recorder;
mod routing;
mod scan;
mod panel;
mod scene;
mod sounds;
mod setlist;
mod settings;
mod settings_app;
mod settings_audio;
mod settings_controllers;
mod settings_keys;
mod settings_available;
mod settings_installed;
mod settings_look;
mod settings_repos;
mod shell;
mod theme;
mod topbar;
mod views;
mod wires;
#[cfg(test)]
mod tests;

use profile::Profile;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    // The wall clock in milliseconds, for a device run to lay beside the keeper's timing lines
    // (the backend prints "shell first frame" the same way, vendor/README.md).
    eprintln!("oscairn-timing: shell started ms={}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()));
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let profile = Profile::load(arg("--profile").or_else(|| std::env::var("OSCAIRN_PROFILE").ok()).as_deref()).unwrap_or_else(|e| {
        eprintln!("oscairn-ui: {e}");
        std::process::exit(2)
    });
    let socket = arg("--socket").unwrap_or_else(|| "/run/oscairn/engine.sock".into());
    // The frame cap, which the KMS backend (vendor/README.md) reads as it makes the window; one in
    // the environment wins, for measuring. Set before any thread starts.
    if std::env::var_os("SLINT_KMS_MAX_FPS").is_none() && profile.frame_rate() > 0 {
        std::env::set_var("SLINT_KMS_MAX_FPS", profile.frame_rate().to_string());
    }
    // The JUCE app's screen scale, which the KMS backend reads too (its own SLINT_SCALE_FACTOR wins).
    if std::env::var_os("SLINT_SCALE_FACTOR").is_none() && profile.scale > 1. {
        std::env::set_var("SLINT_SCALE_FACTOR", profile.scale.to_string());
    }
    // Started by the desktop app (--handover), on macOS: no Dock icon or menu bar of its own; the app's is the one Oscairn has.
    #[cfg(target_os = "macos")]
    if arg("--handover").is_some() {
        use slint::winit_030::winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        let mut builder = slint::winit_030::winit::event_loop::EventLoop::with_user_event();
        builder.with_activation_policy(ActivationPolicy::Accessory);
        slint::BackendSelector::new().backend_name("winit".into()).with_winit_event_loop_builder(builder).select()?;
    }
    let ui = Shell::new()?;
    let places = theme::Places::found();
    theme::attach(&ui);
    theme::apply(&ui, &theme::chosen(&places, &settings::chosen_theme(), &profile.theme));
    let watch = slint::Timer::default();
    theme::follow(&ui, places, profile.theme.clone(), &watch);
    shell::show_settings(&ui, settings::top_bar(profile.top_bar));
    // macOS has no parent-death signal: a child of the app that has died (a crash, SIGKILL) ends with it, not on as an orphan.
    #[cfg(target_os = "macos")]
    let orphan = slint::Timer::default();
    #[cfg(target_os = "macos")]
    if arg("--handover").is_some() {
        let parent = unsafe { libc::getppid() };
        orphan.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), move || {
            if unsafe { libc::getppid() } != parent {
                std::process::exit(0)
            }
        });
    }
    // The window closed: unsaved changes are asked about first (the window stays until they are answered).
    ui.window().on_close_requested(|| {
        shell::quit_requested();
        slint::CloseRequestResponse::KeepWindowShown
    });
    // The desktop app quitting (its menu's Quit, Cmd-Q) asks this UI to ask, by SIGUSR1.
    #[cfg(unix)]
    let asked = {
        static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        extern "C" fn on_signal(_: libc::c_int) {
            ASKED.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        unsafe { libc::signal(libc::SIGUSR1, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(200), || {
            if ASKED.swap(false, std::sync::atomic::Ordering::Relaxed) {
                shell::quit_requested();
            }
        });
        timer
    };
    let weak = ui.as_weak();
    let post = move |event| {
        let _ = weak.upgrade_in_event_loop(move |_| shell::dispatch(event));
    };
    shell::set_plugin_dir(arg("--plugins"));
    let handover = arg("--handover");
    shell::start(&ui, socket.into(), &profile, handover.is_some(), post).map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    ui.run()?;
    #[cfg(unix)]
    drop(asked);
    if let (Some(file), Some(app)) = (handover, shell::handover()) {
        if let Err(e) = shell::write_handover(file.as_ref(), app) {
            eprintln!("oscairn-ui: cannot write the handover file {file}: {e}");
            std::process::exit(1);
        }
        std::process::exit(3);
    }
    Ok(())
}
