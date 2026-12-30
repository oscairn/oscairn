//! The runner end to end, against a fake engine on a real socket: the window reads the node's parameter and its text,
//! edits it with a gesture, follows the engine's changes and a channel, follows the theme file as it changes (and keeps
//! it when the new one is bad), and its event loop ends when the engine closes the socket.
mod common;

use oscairn_elements::{Module, Options};
use serde_json::{json, Value};
use slint::ComponentHandle;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

slint::slint! {
    import { Knob, Meter, Tokens, Params } from "slint/elements.slint";
    export { Tokens, Params }
    export component Runner inherits Window {
        Knob { param: 0; }
        Meter { channel: 0; }
    }
}
oscairn_elements::bind!(Runner);

const NODE: u32 = 7;
const WAIT: Duration = Duration::from_secs(5);

/// The engine's side: answers each request as the control layer does for one gain parameter, and passes it on.
fn engine(stream: UnixStream, seen: Sender<Value>) {
    let writer = Arc::new(Mutex::new(stream.try_clone().unwrap()));
    let mut value = -6.0;
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let r: Value = serde_json::from_str(&line).unwrap();
        let p = &r["params"];
        let result = match r["method"].as_str().unwrap() {
            "params.list" => {
                json!({"node": NODE, "parameters": [{"id": 1, "name": "Gain", "minimum": -60, "maximum": 12, "defaultValue": -6, "stepped": false}]})
            }
            "params.get" => json!({"values": [{"node": NODE, "param": 1, "value": value}]}),
            "params.set" => {
                value = p["values"][0]["value"].as_f64().unwrap();
                json!({"values": [{"node": NODE, "param": 1, "value": value}]})
            }
            "params.text" => json!({"text": format!("{:.1} dB", p["value"].as_f64().unwrap())}),
            "ui.read" => json!({"channels": [{"name": "level", "messages": [[0.25], [0.5, 9]]}]}),
            _ => json!({"accepted": true}),
        };
        let answer = json!({"jsonrpc": "2.0", "id": r["id"], "result": result}).to_string() + "\n";
        if writer.lock().unwrap().write_all(answer.as_bytes()).is_err() || seen.send(r).is_err() {
            return;
        }
    }
}

/// Closes the engine's socket when the script ends, a failed one too, so the runner's loop always ends.
struct Exit(UnixStream);

impl Drop for Exit {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

/// Waits for what the window shows to pass `check`, asking on the UI thread.
fn until(ui: &slint::Weak<Runner>, what: &str, check: impl Fn(&Runner) -> bool + Send + Sync + 'static) {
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

/// The next request with `method`, those before it passed over.
fn request(seen: &Receiver<Value>, method: &str) -> Value {
    let since = Instant::now();
    loop {
        let r = seen.recv_timeout(WAIT.saturating_sub(since.elapsed())).unwrap_or_else(|_| panic!("no {method}"));
        if r["method"] == method {
            return r["params"].clone();
        }
    }
}

fn slot(ui: &Runner) -> Slot {
    use slint::Model;
    ui.global::<Params>().get_slots().row_data(0).unwrap()
}

fn theme(accent: &str) -> String {
    let dark = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../hosts/common/themes/oscairn-dark/theme.json")).unwrap();
    dark.replace("#FF9A45", accent)
}

#[test]
fn the_runner_edits_follows_and_ends_with_the_engine() {
    common::headless();
    let folder = std::env::temp_dir().join(format!("oscairn-elements-runner-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (socket, theme_file) = (folder.join("engine.sock"), folder.join("theme.json"));
    std::fs::write(&theme_file, theme("#FF9A45")).unwrap();
    let module = Module { params: &[1], channels: &["level"], inputs: &[] };

    // No engine yet: the runner says so and opens nothing.
    let options = Options { socket: Some(socket.clone()), node: NODE, theme: Some(theme_file.clone()), title: Some("Gain — Track 1".into()) };
    let refused = oscairn_elements::run_with(&options, Runner::new, module).unwrap_err();
    assert!(refused.contains("cannot reach the engine"), "{refused}");

    let listener = UnixListener::bind(&socket).unwrap();
    let (seen_tx, seen) = channel();
    let (weak_tx, weak_rx) = channel();
    let script = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let exit = Exit(stream.try_clone().unwrap());
        let mut notify = stream.try_clone().unwrap();
        std::thread::spawn(move || engine(stream, seen_tx));
        let ui: slint::Weak<Runner> = weak_rx.recv_timeout(WAIT).unwrap();

        // The parameter, its value (-6 of -60 to 12), the plugin's text for it, and the window title override.
        until(&ui, "the gain at -6 dB", |ui| {
            let s = slot(ui);
            s.known && s.name == "Gain" && s.value == 0.75 && s.text == "-6.0 dB" && ui.global::<Params>().get_title() == "Gain — Track 1"
        });
        assert_eq!(request(&seen, "subscribe"), json!({"topics": ["params.changed"]}));

        // An edit: a gesture around a plain value.
        ui.upgrade_in_event_loop(|ui| {
            let p = ui.global::<Params>();
            p.invoke_gesture(0, true);
            p.invoke_set(0, 0.5);
            p.invoke_gesture(0, false);
        })
        .unwrap();
        assert_eq!(request(&seen, "params.gesture"), json!({"node": NODE, "param": 1, "begin": true}));
        assert_eq!(request(&seen, "params.set"), json!({"values": [{"node": NODE, "param": 1, "value": -24.0}]}));
        assert_eq!(request(&seen, "params.gesture"), json!({"node": NODE, "param": 1, "begin": false}));
        until(&ui, "the edit's text", |ui| slot(ui).text == "-24.0 dB");

        // The engine's change of this node's parameter is shown; the same parameter of another node is not.
        let changed = json!({"jsonrpc": "2.0", "method": "params.changed", "params": {"changes": [
            {"sequence": 9, "node": NODE, "param": 1, "kind": "value", "source": "plugin", "value": 12},
            {"sequence": 10, "node": NODE + 1, "param": 1, "kind": "value", "source": "plugin", "value": -60},
            {"sequence": 11, "node": NODE, "param": 1, "kind": "end", "source": "plugin"}]}});
        notify.write_all((changed.to_string() + "\n").as_bytes()).unwrap();
        until(&ui, "the engine's change", |ui| slot(ui).value == 1. && slot(ui).text == "12.0 dB");

        // The channel's latest message, its first number.
        until(&ui, "the level", |ui| {
            use slint::Model;
            ui.global::<Params>().get_levels().row_data(0) == Some(0.5)
        });

        // The theme file changes: the window follows; a bad one is not taken.
        std::fs::write(&theme_file, theme("#123456")).unwrap();
        until(&ui, "the new accent", |ui| ui.global::<Tokens>().get_accent() == slint::Color::from_rgb_u8(0x12, 0x34, 0x56));
        std::fs::write(&theme_file, theme("#12345")).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        until(&ui, "the accent kept", |ui| ui.global::<Tokens>().get_accent() == slint::Color::from_rgb_u8(0x12, 0x34, 0x56));
        drop(exit); // the engine exits
    });

    // A loop that does not end with the engine fails here rather than hanging the test: it is ended late, and late fails.
    let (done, finished) = channel::<()>();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = finished.recv_timeout(4 * WAIT) {
            let _ = slint::invoke_from_event_loop(|| drop(slint::quit_event_loop()));
        }
    });
    let started = Instant::now();
    let ran = oscairn_elements::run_with(
        &options,
        || {
            let ui = Runner::new()?;
            weak_tx.send(ui.as_weak()).unwrap();
            Ok(ui)
        },
        module,
    );
    drop(done);
    let scripted = script.join();
    std::fs::remove_dir_all(&folder).unwrap();
    if let Err(panic) = scripted {
        std::panic::resume_unwind(panic);
    }
    assert_eq!(ran, Ok(()));
    assert!(started.elapsed() < 3 * WAIT);
}
