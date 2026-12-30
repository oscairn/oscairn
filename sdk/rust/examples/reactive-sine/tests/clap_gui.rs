// SPDX-License-Identifier: MIT
//! End-to-end CLAP GUI test for `oscairn-example-reactive-sine` (RFC 0048 step 9, #400):
//! loads the exported CLAP entry with a plugin path whose sibling `oscairn-example-reactive-sine-ui`
//! binary is this test executable, opens its floating `clap.gui` editor, checks size/resize/title,
//! verifies parameter discovery and gesture+edit round-trips over `--stdio`, and tears down cleanly.
#![allow(clippy::undocumented_unsafe_blocks)]

use oscairn_example_reactive_sine::clap_entry;
use oscairn_plugin::clap_sys::ext::gui::*;
use oscairn_plugin::testing::{Harness, Sent};
use oscairn_plugin::{Event, Note};
use std::ffi::{c_char, CStr, CString};
use std::io::{BufRead, Write};
use std::path::Path;
use std::ptr::null;
use std::time::{Duration, Instant};

const ID: &CStr = c"org.oscairn.example.reactive-sine";

fn fake_ui_module() {
    let log_path = std::env::var("REACTIVE_SINE_UI_LOG").unwrap();
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(log_path).unwrap();
    writeln!(log, "started").unwrap();

    let mut out = std::io::stdout();
    let say = |out: &mut std::io::Stdout, line: &str| {
        out.write_all(line.as_bytes()).unwrap();
        out.write_all(b"\n").unwrap();
        out.flush().unwrap();
    };

    let stdin = std::io::stdin();
    let mut lines = stdin.lock().split(b'\n');

    say(&mut out, "list");
    for line in lines.by_ref() {
        let line = String::from_utf8(line.unwrap()).unwrap();
        writeln!(log, "{line}").unwrap();
        if line == "end" {
            break;
        }
    }

    for cmd in ["get 1 2 3", "gesture 1 1", "set 1 -6", "gesture 1 0"] {
        say(&mut out, cmd);
    }

    for line in lines {
        let line = String::from_utf8(line.unwrap()).unwrap();
        writeln!(log, "{line}").unwrap();
    }
}

fn log_of(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_owned).collect()
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn main() {
    if std::env::args().any(|a| a == "--stdio") {
        return fake_ui_module();
    }

    // On Linux without an X/Wayland display in CI, provide DISPLAY so floating clap.gui is offered.
    if cfg!(all(unix, not(target_os = "macos"))) && std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        std::env::set_var("DISPLAY", ":0");
    }

    let dir = std::env::temp_dir().join(format!("oscairn-reactive-sine-gui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let ui_bin = dir.join(format!("oscairn-example-reactive-sine-ui{}", std::env::consts::EXE_SUFFIX));
    let exe = std::env::current_exe().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&exe, &ui_bin).unwrap();
    #[cfg(not(unix))]
    std::fs::copy(&exe, &ui_bin).unwrap();

    let log_path = dir.join("ui.log");
    std::env::set_var("REACTIVE_SINE_UI_LOG", &log_path);

    let plugin_path = dir.join("reactive-sine.clap");
    let plugin_path_c = CString::new(plugin_path.to_str().unwrap()).unwrap();
    assert!(unsafe { clap_entry.init.unwrap()(plugin_path_c.as_ptr()) }, "clap_entry.init with plugin path");

    let mut h = Harness::new(&clap_entry, ID, 48000.0, 256).unwrap();
    let gui = *unsafe { h.extension::<clap_plugin_gui>(CLAP_EXT_GUI.to_bytes_with_nul()) }.expect("clap.gui extension");

    // Floating-only fallback: embedded is refused, floating is supported and preferred.
    let native_api = if cfg!(target_os = "macos") {
        CLAP_WINDOW_API_COCOA
    } else if cfg!(target_os = "windows") {
        CLAP_WINDOW_API_WIN32
    } else {
        CLAP_WINDOW_API_X11
    };
    assert!(!unsafe { gui.is_api_supported.unwrap()(h.plugin(), native_api.as_ptr(), false) }, "embedded is not supported");
    assert!(unsafe { gui.is_api_supported.unwrap()(h.plugin(), null(), true) }, "floating is supported");
    let (mut pref_api, mut pref_floating): (*const c_char, bool) = (null(), false);
    assert!(unsafe { gui.get_preferred_api.unwrap()(h.plugin(), &mut pref_api, &mut pref_floating) });
    assert!(pref_floating, "preferred mode is floating");

    // Create floating editor, check preferred size and floating resize rules.
    assert!(unsafe { gui.create.unwrap()(h.plugin(), null(), true) }, "create floating editor");
    let (mut w, mut ht) = (0u32, 0u32);
    assert!(unsafe { gui.get_size.unwrap()(h.plugin(), &mut w, &mut ht) });
    assert_eq!((w, ht), (480, 380), "reactive-sine preferred size");
    assert!(!unsafe { gui.can_resize.unwrap()(h.plugin()) }, "floating window is not host-resized");
    assert!(!unsafe { gui.set_size.unwrap()(h.plugin(), 480, 380) }, "set_size refused for floating window");

    // Suggest title before show, then show the floating UI module.
    unsafe { gui.suggest_title.unwrap()(h.plugin(), c"Reactive Sine — Track 1".as_ptr()) };
    assert!(unsafe { gui.show.unwrap()(h.plugin()) }, "show floating editor");

    // Collect CLAP gesture + parameter events emitted from the UI module's edit.
    let want = [
        Sent::Gesture { time: 0, id: 1, begin: true },
        Sent::Event { time: 0, event: Event::Param { id: 1, value: -6.0, note: Note::ANY } },
        Sent::Gesture { time: 0, id: 1, begin: false },
    ];
    let mut sent = Vec::new();
    wait("gesture and param edit from UI module", || {
        h.process(&mut [], &mut [vec![0.0; 256], vec![0.0; 256]], &[]);
        sent.extend_from_slice(h.sent());
        want.iter().all(|w| sent.contains(w))
    });
    let pos = |target: &Sent| sent.iter().position(|s| s == target).unwrap();
    assert!(pos(&want[0]) < pos(&want[1]) && pos(&want[1]) < pos(&want[2]), "gesture order: {sent:?}");

    wait("all 3 parameters and initial title logged", || {
        let log = log_of(&log_path);
        log.iter().any(|l| l == "title Reactive Sine — Track 1")
            && log.iter().any(|l| l == "param 1 -60 0 0 Level")
            && log.iter().any(|l| l == "param 2 0.001 2 0 Attack")
            && log.iter().any(|l| l == "param 3 0.005 5 0 Release")
    });

    // Update title live while shown.
    unsafe { gui.suggest_title.unwrap()(h.plugin(), c"Reactive Sine — Lead".as_ptr()) };
    wait("live title update", || log_of(&log_path).iter().any(|l| l == "title Reactive Sine — Lead"));

    // Hide, re-show (verifying restart + title re-sent), and destroy.
    assert!(unsafe { gui.hide.unwrap()(h.plugin()) });
    assert!(unsafe { gui.show.unwrap()(h.plugin()) });
    wait("second start with title re-sent", || {
        let log = log_of(&log_path);
        log.iter().filter(|l| *l == "started").count() == 2
            && log.iter().filter(|l| *l == "title Reactive Sine — Lead").count() == 2
    });

    unsafe { gui.destroy.unwrap()(h.plugin()) };
    assert_eq!(h.gui_closed(), 0, "host-driven destroy does not report user close");

    let _ = std::fs::remove_dir_all(&dir);
    println!("reactive-sine clap_gui: passed");
}
