// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's own screen on the shell (RFC 0048 steps 6 and 7, shell/own_glue.rs): started when its page opens and picks
//! it, its surface shown by the compositor, driven by the panel's buttons, dial and steps alone, and the way out to the
//! generated editor always there. The test holds the compositor's end of the socket and answers for the apps' host.

use super::*;
use std::os::unix::net::UnixDatagram;
use std::time::{Duration, Instant};

/// A package with its UI module, the graph with its plugin on node 2, and its `ui` block preferring its own screen.
struct Plugin {
    root: std::path::PathBuf,
    graph: serde_json::Value,
    block: serde_json::Value,
}

impl Plugin {
    fn new(name: &str, module: bool) -> Plugin {
        let root = std::env::temp_dir().join(format!("oscairn-ui-plugin-screen-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ui = root.join("package/ui").join(crate::apps::platform());
        std::fs::create_dir_all(&ui).unwrap();
        if module {
            std::fs::write(ui.join("screen"), "#!/bin/sh\nexec sleep 60\n").unwrap();
        }
        let bundle = root.join("package/Juno.clap");
        let graph = json!({"nodes": [{"id": 2, "name": "Juno", "plugin": {"id": "org.example.juno", "version": "1.0.0", "path": bundle}}]});
        let block = json!({"modules": [{"platforms": [oscairn_package::rules::platform()], "path": "ui/{platform}/screen"}], "modes": [{"id": "full", "min": [100, 100], "focusMap": true}], "prefer": "custom"});
        Plugin { root, graph, block }
    }

    /// Answers the engine until it asks nothing more: the graph, the plugin's parameters and its own UI.
    fn serve(&self, f: &mut Fixture) {
        f.drain();
        while let Some(r) = f.engine.try_request(Duration::from_millis(100)) {
            let result = match r["method"].as_str().unwrap() {
                "graph.get" => self.graph.clone(),
                "window.info" => json!({"available": false, "ui": self.block, "uiModule": true}),
                "params.list" => super::pages::param_list(),
                "params.get" => json!({"values": []}),
                "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
                "edit.history" => json!({"undo": "", "redo": ""}),
                _ => json!({}),
            };
            f.reply(&r, json!({"result": result}));
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The shell on `profile` with the compositor attached, the plugin's page open: what the compositor heard is read with
/// `said`.
fn page(name: &str, profile: Option<&str>, plugin: &Plugin) -> (Fixture, UnixDatagram) {
    let mut f = Fixture::on(name, profile);
    f.engine.answer(); // session.hello
    f.pump();
    f.reopened();
    f.screen.frame();
    let (ours, theirs) = UnixDatagram::pair().unwrap();
    theirs.set_nonblocking(true).unwrap();
    shell::attach_compositor(ours, 30).unwrap();
    while said(&theirs).is_some() {} // the frame rate and the bar
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
    f.pump();
    plugin.serve(&mut f);
    shell::open_plugin(2, "Juno");
    plugin.serve(&mut f);
    f.screen.frame();
    plugin.serve(&mut f);
    (f, theirs)
}

fn said(theirs: &UnixDatagram) -> Option<serde_json::Value> {
    let mut message = [0; 1024];
    let n = theirs.recv(&mut message).ok()?;
    Some(serde_json::from_slice(&message[..n]).unwrap())
}

fn tell(method: &str, params: serde_json::Value) {
    shell::dispatch(Event::Notification { method: method.into(), params });
}

/// The host started the module (`token` its OPEN's) as this test's process group, and then its surface 9 came: the shell
/// puts it in front, and the compositor says so, as it does.
fn started(theirs: &UnixDatagram, token: u64) {
    let surface = json!([{"id": 9, "title": "Juno", "pid": std::process::id()}]);
    tell("oscairn.app.surfaces", json!({"front": 0, "apps": []}));
    // SAFETY: getpgrp only reads.
    let group = unsafe { libc::getpgrp() };
    tell("oscairn.app.answered", json!({"token": token, "result": group.to_string()}));
    assert_eq!(said(theirs), None, "no surface yet");
    tell("oscairn.app.surfaces", json!({"front": 0, "apps": surface}));
    assert_eq!(said(theirs), Some(json!({"front": 9})), "its surface in front");
    tell("oscairn.app.surfaces", json!({"front": 9, "apps": surface}));
}

fn opened() -> u64 {
    match shell::own_asked().as_slice() {
        [(app, Some(token))] if app == "plugin-ui.2" => *token,
        asked => panic!("not opened once: {asked:?}"),
    }
}

fn own_toggle(ui: &Shell) -> Option<bool> {
    ui.global::<crate::Bar>().get_actions().iter().find(|t| t.label == "Plugin's screen").map(|t| t.on)
}

const MAP: &str = r#"{"targets": [
    {"id": "cutoff", "kind": "value", "param": 0, "step": 0.01, "at": [100, 100], "section": "filter"},
    {"id": "resonance", "kind": "value", "param": 1, "step": 0.01, "at": [200, 100], "section": "filter"},
    {"id": "randomize", "kind": "button", "at": [100, 300]}
]}"#;

// The step's done-when on the shell: the module runs while its page picks it, the panel's buttons, dial and steps alone
// operate it through the focus handling (never as keys to the module), and Back held on the keyboard gives the generated
// editor on the same page, the module stopped and its surface gone.
#[test]
fn a_plugins_own_screen_is_driven_by_the_panel_alone_and_back_held_opens_the_generated_editor() {
    let plugin = Plugin::new("panel", true);
    let (mut f, theirs) = page("own-panel", Some("fantom-07"), &plugin);
    let ui = f.screen.ui.clone_strong();
    assert_eq!(ui.get_screen(), 7, "the plugin's page");
    assert_eq!(own_toggle(&ui), Some(true));
    started(&theirs, opened());
    // No map yet: touch-only, so the keys reach nothing, neither the module's calls nor the compositor's keys.
    for a in [Action::Move { pane: None, by: 1 }, Action::Confirm(None), Action::Page(1), Action::Arrow { dx: 1, dy: 0 }] {
        shell::act(a);
    }
    assert_eq!((said(&theirs), shell::own_sent()), (None, vec![]));
    // With its map: the dial, the cursor keys, DEC and INC, OK.
    shell::own_map(MAP.as_bytes());
    shell::act(Action::Move { pane: None, by: 1 });
    f.navigation(json!({"step": 0}));
    f.navigation(json!({"step": 3}));
    shell::act(Action::Arrow { dx: 1, dy: 0 });
    f.navigation(json!({"step": 1}));
    shell::act(Action::Page(1));
    shell::act(Action::Confirm(None));
    assert_eq!(
        shell::own_sent(),
        [
            r#"{"call":"focus","target":"cutoff"}"#,
            r#"{"call":"adjust","delta":3,"target":"cutoff"}"#,
            r#"{"call":"focus","target":"resonance"}"#,
            r#"{"call":"adjust","delta":-2,"target":"resonance"}"#,
            r#"{"call":"focus","target":"randomize"}"#,
            r#"{"call":"activate","target":"randomize"}"#,
        ]
    );
    assert_eq!(said(&theirs), None, "nothing reached the module as a key");
    // A short Back drops the cursor and stays.
    shell::key("\u{1b}");
    f.screen.ui.invoke_key_released("\u{1b}".into());
    assert_eq!(shell::own_sent(), [r#"{"call":"blur"}"#]);
    assert_eq!(ui.get_screen(), 7);
    // Back held: the generated editor, the module closed, the shell's screen whole again.
    shell::key("\u{1b}");
    shell::key("\u{1b}"); // the key's repeat while held
    let deadline = Instant::now() + Duration::from_secs(5);
    while shell::own_asked().is_empty() {
        assert!(Instant::now() < deadline, "Back held did nothing");
        slint::platform::update_timers_and_animations();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(said(&theirs), Some(json!({"front": 0})));
    assert_eq!((ui.get_screen(), own_toggle(&ui)), (7, Some(false)), "the generated editor on the same page");
    f.screen.ui.invoke_key_released("\u{1b}".into());
    assert_eq!(shell::own_asked(), [], "nothing more");
}

// Whatever the module does, the person gets out: one that crashes or hangs (the host's report) gives the generated
// editor, and it is started again when its page next opens; the top bar takes the cursor from it by the panel's pane move, and Back there leaves the page and stops it; one
// that cannot start never runs.
#[test]
fn the_way_out_of_a_plugins_own_screen_is_always_there() {
    let plugin = Plugin::new("out", true);
    let (mut f, theirs) = page("own-out", Some("fantom-07"), &plugin);
    let ui = f.screen.ui.clone_strong();
    started(&theirs, opened());
    tell("oscairn.app.stopped", json!({"app": "plugin-ui.2", "text": "The Juno screen was not responding and was stopped.", "details": ""}));
    assert_eq!(said(&theirs), Some(json!({"front": 0})));
    assert_eq!(shell::own_asked(), [("plugin-ui.2".to_string(), None)]);
    assert_eq!((ui.get_screen(), own_toggle(&ui)), (7, Some(false)));
    assert_eq!(ui.global::<crate::Bar>().get_notice(), "The Juno screen was not responding and was stopped.");
    // Back leaves the page; opened again, the module is started again.
    shell::act(Action::Cancel(None));
    assert_ne!(ui.get_screen(), 7);
    shell::open_plugin(2, "Juno");
    plugin.serve(&mut f);
    started(&theirs, opened());
    // An answer for an OPEN since closed is no one's.
    tell("oscairn.app.answered", json!({"token": (1u64 << 62) + 99, "result": "1"}));
    assert_eq!(said(&theirs), None);
    // The bar's pane: the cursor leaves the module for the bar, and Back there leaves the page.
    shell::act(Action::Move { pane: Some(2), by: 1 });
    shell::act(Action::Cancel(None));
    assert_ne!(ui.get_screen(), 7, "the page left");
    assert_eq!(said(&theirs), Some(json!({"front": 0})));
    assert_eq!(shell::own_asked(), [("plugin-ui.2".to_string(), None)]);
    drop(f);
    // A module that is not in its package: never started, the generated editor and why in the bar.
    let plugin = Plugin::new("missing", false);
    let (f, _theirs) = page("own-missing", Some("fantom-07"), &plugin);
    let ui = f.screen.ui.clone_strong();
    assert_eq!(shell::own_asked(), []);
    assert_eq!((ui.get_screen(), own_toggle(&ui)), (7, Some(false)));
    assert_eq!(ui.global::<crate::Bar>().get_notice(), "the Juno screen's program is not a file within its package");
}
