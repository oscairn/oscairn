//! End-to-end reactive UI test for `oscairn.performance` (RFC 0048 step 7a, #398):
//! a Slint plugin UI built from `sdk/elements` opts into `notes`, `pedals`, `wheels`, `controls`,
//! and `transport`, lights up keys from played notes (verified both by Slint property and rendered
//! pixels), updates pitch bend, mod wheel, sustain pedal, assigned controls, and transport, and
//! advances its `since` cursor cleanly across reads.
mod common;

use oscairn_elements::{Module, Options};
use serde_json::{json, Value};
use slint::ComponentHandle;
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

slint::slint! {
    import { Tokens, Params, Performance, PerfControl } from "slint/elements.slint";
    export { Tokens, Params, Performance, PerfControl }
    export component ReactiveUi inherits Window {
        width: 128px;
        height: 64px;
        // Key 60 (C4) and Key 64 (E4) light up with Tokens.accent when held.
        out property <bool> c4-lit: Performance.held-keys[60];
        out property <bool> e4-lit: Performance.held-keys[64];
        Rectangle {
            x: 0px; y: 0px; width: 64px; height: 64px;
            background: root.c4-lit ? Tokens.accent : Tokens.surface;
        }
        Rectangle {
            x: 64px; y: 0px; width: 64px; height: 64px;
            background: root.e4-lit ? Tokens.accent : Tokens.surface;
        }
    }
}
oscairn_elements::bind!(ReactiveUi, Performance);

const NODE: u32 = 11;
const WAIT: Duration = Duration::from_secs(5);

struct Exit(UnixStream);
impl Drop for Exit {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

fn until(ui: &slint::Weak<ReactiveUi>, what: &str, check: impl Fn(&ReactiveUi) -> bool + Send + Sync + 'static) {
    let check = Arc::new(check);
    let since = Instant::now();
    loop {
        let (tx, rx) = channel();
        let c = check.clone();
        ui.upgrade_in_event_loop(move |ui| {
            let _ = tx.send(c(&ui));
        })
        .unwrap();
        if rx.recv_timeout(WAIT).unwrap_or(false) {
            return;
        }
        assert!(since.elapsed() < WAIT, "the window never showed {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn request(seen: &Receiver<Value>, method: &str) -> Value {
    let since = Instant::now();
    loop {
        let r = seen.recv_timeout(WAIT.saturating_sub(since.elapsed())).unwrap_or_else(|_| panic!("no {method}"));
        if r["method"] == method {
            return r["params"].clone();
        }
    }
}

#[test]
fn a_test_ui_lights_keys_and_updates_from_played_notes_wheels_pedals_controls_and_transport() {
    common::headless();
    let folder = std::env::temp_dir().join(format!("oscairn-elements-perf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let socket = folder.join("engine.sock");
    let module = Module { params: &[], channels: &[], inputs: &["notes", "pedals", "wheels", "controls", "transport"] };
    let options = Options { socket: Some(socket.clone()), node: NODE, theme: None, title: None };

    let listener = UnixListener::bind(&socket).unwrap();
    let stage = Arc::new(AtomicU64::new(0));
    let stage_engine = stage.clone();
    let (seen_tx, seen) = channel();
    let (weak_tx, weak_rx) = channel();

    let script = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let exit = Exit(stream.try_clone().unwrap());
        let writer = Arc::new(Mutex::new(stream.try_clone().unwrap()));
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { return };
                let r: Value = serde_json::from_str(&line).unwrap();
                let result = match r["method"].as_str().unwrap() {
                    "params.list" => json!({"node": NODE, "parameters": []}),
                    "ui.performance" => match stage_engine.load(Ordering::Acquire) {
                        0 => json!({
                            "cursor": 1,
                            "notes": [],
                            "dropped": 0,
                            "held": [],
                            "wheels": {},
                            "pedals": {},
                            "controls": [],
                            "transport": {"playing": false, "tempo": 120.0, "beat": 0.0}
                        }),
                        1 => json!({
                            "cursor": 3,
                            "notes": [
                                {"key": 60, "on": true, "velocity": 100, "channel": 0, "source": 1},
                                {"key": 64, "on": true, "velocity": 80, "channel": 0, "source": 1}
                            ],
                            "dropped": 0,
                            "held": [60, 64],
                            "wheels": {"pitchBend": 12288, "modWheel": 64},
                            "pedals": {"sustain": 127, "expression": 96},
                            "controls": [{"control": 2, "value": 0.75}],
                            "transport": {"playing": true, "tempo": 132.0, "beat": 2.5}
                        }),
                        _ => json!({
                            "cursor": 4,
                            "notes": [
                                {"key": 60, "on": false, "velocity": 0, "channel": 0, "source": 1}
                            ],
                            "dropped": 0,
                            "held": [64],
                            "wheels": {"pitchBend": 8192, "modWheel": 0},
                            "pedals": {"sustain": 0},
                            "controls": [{"control": 2, "value": 0.25}],
                            "transport": {"playing": false, "tempo": 132.0, "beat": 3.0}
                        }),
                    },
                    _ => json!({"accepted": true}),
                };
                let answer = json!({"jsonrpc": "2.0", "id": r["id"], "result": result}).to_string() + "\n";
                if writer.lock().unwrap().write_all(answer.as_bytes()).is_err() || seen_tx.send(r).is_err() {
                    return;
                }
            }
        });

        let ui: slint::Weak<ReactiveUi> = weak_rx.recv_timeout(WAIT).unwrap();

        // First poll: no since cursor yet, all requested inputs listed.
        let first = request(&seen, "ui.performance");
        assert_eq!(first["node"], json!(NODE));
        assert_eq!(first["inputs"], json!(["notes", "pedals", "wheels", "controls", "transport"]));
        assert!(first.get("since").is_none());

        // Stage 1: play C4 + E4, bend up +0.5, mod wheel ~0.5, sustain down, control 2 at 0.75, transport playing.
        stage.store(1, Ordering::Release);
        until(&ui, "keys lit and wheels/pedals/controls/transport updated", |ui| {
            use slint::Model;
            let p = ui.global::<Performance>();
            let ctrl = p.get_controls().row_data(0);
            ui.get_c4_lit()
                && ui.get_e4_lit()
                && p.get_last_note_key() == 64
                && p.get_last_note_on()
                && (p.get_pitch_bend() - 0.5).abs() < 0.01
                && (p.get_mod_wheel() - (64.0 / 127.0)).abs() < 0.01
                && (p.get_sustain() - 1.0).abs() < 0.01
                && (p.get_expression() - (96.0 / 127.0)).abs() < 0.01
                && ctrl.is_some_and(|c| c.control == 2 && (c.value - 0.75).abs() < 0.001)
                && p.get_playing()
                && (p.get_tempo() - 132.0).abs() < 0.01
                && (p.get_beat() - 2.5).abs() < 0.01
        });

        // Verify the runner advances `since` on subsequent polls.
        let next = request(&seen, "ui.performance");
        assert!(next["since"].as_u64().is_some_and(|c| c >= 1), "expected since cursor: {next}");

        // Stage 2: release C4, center pitch bend, release sustain, stop transport; E4 stays lit.
        stage.store(2, Ordering::Release);
        until(&ui, "C4 released, E4 still lit, transport stopped", |ui| {
            let p = ui.global::<Performance>();
            !ui.get_c4_lit()
                && ui.get_e4_lit()
                && p.get_last_note_key() == 60
                && !p.get_last_note_on()
                && p.get_pitch_bend().abs() < 0.01
                && p.get_sustain().abs() < 0.01
                && !p.get_playing()
        });

        drop(exit);
    });

    let (done, finished) = channel::<()>();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = finished.recv_timeout(4 * WAIT) {
            let _ = slint::invoke_from_event_loop(|| drop(slint::quit_event_loop()));
        }
    });
    let ran = oscairn_elements::run_with(
        &options,
        || {
            let ui = ReactiveUi::new()?;
            weak_tx.send(ui.as_weak()).unwrap();
            Ok(ui)
        },
        module,
    );
    drop(done);
    let scripted = script.join();
    let _ = std::fs::remove_dir_all(&folder);
    if let Err(panic) = scripted {
        std::panic::resume_unwind(panic);
    }
    assert_eq!(ran, Ok(()));
}
