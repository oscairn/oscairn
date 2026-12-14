// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn's UI in Rust (docs/rust-ui.md):
//!   oscairn-ui [--profile ID|FILE] [--socket PATH] [--plugins DIR] [--play] [--single-window] [the engine's audio options]
//!   oscairn-ui --version
//! The profile: a built-in's id or a file (else OSCAIRN_PROFILE; else this computer's). The
//! engine's control socket: PATH, else /run/oscairn/engine.sock (a device's engine-only start).
//! On a computer (a profile that is not a device's, no --socket) this is the desktop app: it starts the
//! engine beside it, keeps it running and stops it on quit (desktop.rs); --plugins, --play and the audio
//! options (`oscairn-engine --help`) are the engine's. A computer opens Home in a window of its own and each app in another
//! (windows.rs); `--single-window` keeps everything as screens in one window, as a device does.
//! `--no-window` (tests): the same with no window; it ends with SIGTERM, SIGINT or SIGUSR1 (Windows: its stop event,
//! desktop::windows) (status 0), or 1 when the engine is given up.
//! It never ends because the engine is slow or gone: it says so and waits.

// Windows: a desktop program, with no console window of its own.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod apps;
mod browser;
mod chain;
mod client;
mod controls;
mod desktop;
mod edit;
#[cfg(target_os = "macos")]
mod macos;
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
mod plugin_layout;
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
mod settings_apps;
mod settings_audio;
mod settings_controllers;
mod settings_keys;
mod settings_available;
mod settings_installed;
mod settings_look;
mod settings_repos;
mod shell;
mod splash;
mod theme;
mod windows;
mod topbar;
mod views;
mod wires;
#[cfg(test)]
mod tests;

use profile::Profile;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    // The theme splash helper (splash.rs): one SVG drawn into a PNG, nothing else started.
    if std::env::args().nth(1).as_deref() == Some("--draw-splash") {
        std::process::exit(splash::helper(&std::env::args().skip(2).collect::<Vec<_>>()));
    }
    // The wall clock in milliseconds, for a device run to lay beside the keeper's timing lines
    // (the backend prints "shell first frame" the same way, vendor/README.md).
    eprintln!("oscairn-timing: shell started ms={}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()));
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--version") {
        println!("Oscairn {}", option_env!("OSCAIRN_RELEASE").filter(|v| !v.is_empty()).unwrap_or(env!("CARGO_PKG_VERSION")));
        return Ok(());
    }
    if args.iter().any(|a| a == "--no-window") {
        std::process::exit(supervise_only(&args));
    }
    let profile = Profile::load(arg("--profile").or_else(|| std::env::var("OSCAIRN_PROFILE").ok()).as_deref()).unwrap_or_else(|e| {
        eprintln!("oscairn-ui: {e}");
        std::process::exit(2)
    });
    // The frame cap, which the KMS backend (vendor/README.md) reads as it makes the window; one in
    // the environment wins, for measuring. Set before any thread starts.
    if std::env::var_os("SLINT_KMS_MAX_FPS").is_none() && profile.frame_rate() > 0 {
        std::env::set_var("SLINT_KMS_MAX_FPS", profile.frame_rate().to_string());
    }
    // The profile's screen scale, which the KMS backend reads too (its own SLINT_SCALE_FACTOR wins).
    if std::env::var_os("SLINT_SCALE_FACTOR").is_none() && profile.scale > 1. {
        std::env::set_var("SLINT_SCALE_FACTOR", profile.scale.to_string());
    }
    let ui = Shell::new()?;
    if !profile.on_device {
        windows::dress(&ui, "Oscairn");
    }
    let places = theme::Places::found();
    theme::attach(&ui);
    ui.global::<crate::Theme>().set_touch_primary(profile.touch_primary);
    theme::apply(&ui, &theme::chosen(&places, &settings::chosen_theme(), &profile.theme));
    let watch = slint::Timer::default();
    theme::follow(&ui, places, profile.theme.clone(), &watch);
    shell::show_settings(&ui, settings::top_bar(profile.top_bar));
    // The window closed: unsaved changes are asked about first (the window stays until they are answered).
    ui.window().on_close_requested(|| {
        shell::quit_requested();
        slint::CloseRequestResponse::KeepWindowShown
    });
    // Something asks this UI to ask (the quit question), by SIGUSR1: the quit request of the system's session, a script.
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
    // macOS: the app's Quit (Command-Q, the Dock's) asks the quit question too, once the event loop has made its delegate (macos.rs).
    #[cfg(target_os = "macos")]
    let quit_hook = {
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(100), || {
            static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !DONE.load(std::sync::atomic::Ordering::Relaxed) && macos::install() && macos::install_menu() {
                DONE.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        });
        timer
    };
    let weak = ui.as_weak();
    let post = move |event| {
        let _ = weak.upgrade_in_event_loop(move |_| shell::dispatch_in(0, event));
    };
    shell::set_plugin_dir(arg("--plugins"));
    // On a computer this program starts the engine beside it; with --socket, or on a device (its start script starts the
    // engine), the engine is somebody else's.
    let mut engine = None;
    let socket = match arg("--socket") {
        Some(socket) => socket.into(),
        None if profile.on_device => "/run/oscairn/engine.sock".into(),
        None => {
            let changed = ui.as_weak();
            let started = desktop::start(desktop::engine_arguments(&args, &arg("--profile").unwrap_or_else(|| "desktop".into())), move || {
                let _ = changed.upgrade_in_event_loop(|_| shell::engine_changed());
            });
            let started = started.unwrap_or_else(|e| {
                eprintln!("oscairn-ui: {e}");
                std::process::exit(1)
            });
            let socket = started.socket().to_owned();
            engine = Some(started);
            socket
        }
    };
    if !args.iter().any(|a| a == "--single-window") {
        windows::set_up(socket.clone(), &profile, &ui);
    }
    shell::start(0, &ui, socket, &profile, post).map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let result = ui.run();
    #[cfg(unix)]
    drop(asked);
    #[cfg(target_os = "macos")]
    drop(quit_hook);
    // Quit, after its question: the engine this program started ends with it.
    drop(engine);
    result
}

/// `--no-window`: the desktop app's engine supervision alone, for the tests (hosts/standalone/tests/desktop_rust_ui.py).
fn supervise_only(args: &[String]) -> i32 {
    #[cfg(unix)]
    static ENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    #[cfg(unix)]
    extern "C" fn on_signal(_: libc::c_int) {
        ENDED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(unix)]
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGUSR1] {
        unsafe { libc::signal(signal, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
    #[cfg(windows)]
    let stop = match desktop::windows::StopEvent::new() {
        Ok(stop) => stop,
        Err(e) => {
            eprintln!("oscairn-ui: no stop event: {e}");
            return 1;
        }
    };
    #[cfg(windows)]
    let ended = || stop.asked();
    #[cfg(unix)]
    let ended = || ENDED.load(std::sync::atomic::Ordering::Relaxed);
    let profile = args.iter().position(|a| a == "--profile").and_then(|i| args.get(i + 1)).map_or("desktop", String::as_str);
    let engine = match desktop::start(desktop::engine_arguments(args, profile), || {}) {
        Ok(engine) => engine,
        Err(e) => {
            eprintln!("oscairn-ui: {e}");
            return 1;
        }
    };
    println!("oscairn-ui: the engine is at {} ({})", engine.socket().display(), if engine.owned() { "started here" } else { "found running" });
    while !ended() {
        if desktop::given_up() {
            eprintln!("oscairn-ui: the engine would not stay up");
            return 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    drop(engine);
    0
}
