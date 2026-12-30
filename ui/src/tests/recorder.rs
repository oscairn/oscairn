// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Recorder app on the shell, through a socket to a fake engine that keeps takes the way the engine's `record.*`
//! requests do: the tile, the list, and a walk of every action (record, stop, play, rename, delete, export, capture, the
//! storage line), each checked against the request the engine got. Pictures at the FANTOM-0's window go to
//! target/screens (and to OSCAIRN_RECORDER_SHOTS when it is set).

use super::library::{footer, info, labels, rows, value_of};
use super::*;
use crate::{Bar, KeyboardState, MenuState, NoticeState, PartState};
use serde_json::{json, Value};
use slint::Model;
use std::time::Duration;

struct Fake {
    takes: Vec<Value>,
    calls: Vec<(String, Value)>,
    /// The folders a drive has (where an export may go).
    drives: Vec<String>,
    free: u64,
    next: u64,
    notes: Vec<(String, Value)>,
    /// The exports: where each goes, how often it was asked after, whether it was canceled.
    jobs: Vec<(String, u64, bool)>,
}

fn take(id: u64, folder: &str, state: &str, frames: u64, bytes: u64) -> Value {
    json!({"take": id, "state": state, "folder": format!("/r/{folder}"), "files": ["Main.wav", "Notes.mid"], "start": 0, "frames": frames, "sampleRate": 48000,
           "overruns": [], "droppedNotes": 0, "behind": false, "playing": false, "error": "", "bytes": bytes})
}

impl Fake {
    fn new() -> Fake {
        Fake {
            takes: vec![
                take(1, "2026-11-01 21-04-17 Open Road", "done", 48000 * 187, 71_000_000),
                take(2, "2026-11-02 09-30-00 Rehearsal", "done", 48000 * 3000, 1_100_000_000),
                take(3, "2026-11-03 18-00-05 Open Road capture", "done", 48000 * 30, 11_500_000),
            ],
            calls: vec![],
            drives: vec![],
            free: 12_300_000_000,
            next: 4,
            notes: vec![],
            jobs: vec![],
        }
    }

    fn named(&self, id: u64) -> Result<usize, (i64, String)> {
        self.takes.iter().position(|t| t["take"] == id).ok_or((-32602, "no such take".into()))
    }

    fn handle(&mut self, method: &str, p: &Value) -> Result<Value, (i64, String)> {
        if method.starts_with("record.") {
            self.calls.push((method.into(), p.clone()));
        }
        match method {
            "record.takes" => Ok(json!({"takes": self.takes})),
            "record.get" => {
                let rec = self.takes.iter().find(|t| t["state"] == "recording").map_or(0, |t| t["take"].as_u64().unwrap());
                Ok(json!({"recording": rec, "retro": {"seconds": 30.0}, "takes": self.takes}))
            }
            "record.storage" => Ok(json!({"free": self.free, "capacity": 64_000_000_000u64})),
            "record.start" => {
                let id = self.next;
                self.next += 1;
                let name = p["name"].as_str().unwrap_or("Untitled");
                let mut t = take(id, &format!("2026-11-29 10-00-0{id} {name}"), "recording", 48000 * 2, 0);
                if p["from"]["secondsAgo"].is_number() {
                    t["state"] = json!("done");
                    t["bytes"] = json!(5_000_000);
                }
                self.takes.push(t.clone());
                self.notes.push(("record".into(), json!({"takes": [t]})));
                Ok(json!({"take": id}))
            }
            "record.stop" => {
                let i = self.named(p["take"].as_u64().unwrap_or(0))?;
                self.takes[i]["state"] = json!("done");
                self.takes[i]["bytes"] = json!(9_000_000);
                self.notes.push(("record".into(), json!({"takes": [self.takes[i].clone()]})));
                Ok(json!({"accepted": true}))
            }
            "record.play" => {
                let id = p["take"].as_u64().unwrap_or(0);
                for t in &mut self.takes {
                    t["playing"] = json!(t["take"] == id);
                }
                Ok(json!({"accepted": true}))
            }
            "record.delete" => {
                let i = self.named(p["take"].as_u64().unwrap_or(0))?;
                self.takes.remove(i);
                Ok(json!({"accepted": true}))
            }
            "record.rename" => {
                let i = self.named(p["take"].as_u64().unwrap_or(0))?;
                let old = self.takes[i]["folder"].as_str().unwrap().to_string();
                self.takes[i]["folder"] = json!(format!("{} {}", &old[..old.find("20").unwrap() + 19], p["name"].as_str().unwrap_or_default()));
                Ok(json!({"accepted": true}))
            }
            "record.export" => {
                let i = self.named(p["take"].as_u64().unwrap_or(0))?;
                let folder = p["folder"].as_str().unwrap_or_default();
                if !self.drives.iter().any(|d| d == folder) {
                    return Err((-32602, "folder is not a folder that is there".into()));
                }
                let to = format!("{folder}/{}", self.takes[i]["folder"].as_str().unwrap().rsplit('/').next().unwrap());
                self.jobs.push((to, 0, false));
                Ok(json!({"job": self.jobs.len()}))
            }
            "record.exportJob" => {
                let at = p["job"].as_u64().unwrap_or(0) as usize;
                let job = self.jobs.get_mut(at.wrapping_sub(1)).ok_or((-32602, "no such export".to_string()))?;
                job.1 += 1;
                let state = if job.2 { "canceled" } else if job.1 < 3 { "running" } else { "done" };
                Ok(json!({"job": at, "state": state, "copied": job.1 * 50, "total": 200, "error": "", "folder": if state == "done" { job.0.clone() } else { String::new() }}))
            }
            "record.exportCancel" => {
                let at = p["job"].as_u64().unwrap_or(0) as usize;
                self.jobs.get_mut(at.wrapping_sub(1)).ok_or((-32602, "no such export".to_string()))?.2 = true;
                Ok(json!({"accepted": true}))
            }
            "graph.get" => Ok(json!({"scene": 0, "scenes": [], "nodes": [], "audioOutputs": [{"channels": 2}, {"channels": 2}],
                "parts": [{"id": 1, "name": "Lead", "input": {"kind": "wave"}}, {"id": 101, "name": "Reverb", "input": {"kind": "bus"}}]})),
            "edit.history" => Ok(json!({"undo": "", "redo": ""})),
            "performance.reopen" => Ok(json!({"notice": ""})),
            "library.query" => Ok(json!({"items": [], "total": 0})),
            "packages.installed" => Ok(json!({"packages": []})),
            "transport.get" => Ok(json!({"playing": false, "tempo": 120.0, "beat": 0})),
            "memory.state" => Ok(json!({})),
            _ => Ok(json!({"accepted": true})),
        }
    }

    fn calls(&self, method: &str) -> Vec<Value> {
        self.calls.iter().filter(|c| c.0 == method).map(|c| c.1.clone()).collect()
    }
}

struct Rig {
    f: Fixture,
    e: Fake,
}

impl Rig {
    fn new(name: &str) -> Rig {
        Rig::on(name, None)
    }

    fn on(name: &str, profile: Option<&str>) -> Rig {
        let mut f = Fixture::on(name, profile);
        f.engine.answer(); // session.hello
        f.pump();
        let mut r = Rig { f, e: Fake::new() };
        r.serve();
        r
    }

    /// Answers every request the shell makes until it is quiet for a moment, as a real engine would.
    fn serve(&mut self) {
        let mut quiet = 0;
        while quiet < 3 {
            slint::platform::update_timers_and_animations(); // a step asked again later is a timer
            let Some(request) = self.f.engine.try_request(Duration::from_millis(60)) else {
                quiet += 1;
                continue;
            };
            quiet = 0;
            let method = request["method"].as_str().unwrap_or_default().to_string();
            let reply = match self.e.handle(&method, &request["params"]) {
                Ok(result) => json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
                Err((code, message)) => json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": code, "message": message}}),
            };
            self.f.engine.send(&format!("{reply}\n"));
            self.f.pump();
            for (method, params) in std::mem::take(&mut self.e.notes) {
                self.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": method, "params": params})));
                self.f.pump();
            }
        }
    }

    fn ui(&self) -> Shell {
        self.f.screen.ui.clone_strong()
    }

    /// The Recorder, opened by Home's tile.
    fn open(&mut self) {
        let ui = self.ui();
        let tiles: Vec<String> = ui.global::<crate::HomeState>().get_tiles().iter().map(|t| t.name.to_string()).collect();
        let at = tiles.iter().position(|n| n == "Recordings").expect("a computer's Home has the Recordings tile");
        ui.global::<crate::HomeState>().invoke_tapped(at as i32);
        self.serve();
        tall(&ui);
        ui.global::<MenuState>().set_rows_per_view(20);
        ui.global::<MenuState>().set_rows_view(20000);
        shell::goto(shell::Screen::Recorder); // the same screen again: the list is laid out for the tests' window
        self.serve();
    }

    /// A bar action by its label.
    fn bar(&mut self, label: &str) {
        self.f.screen.frame();
        let ui = self.ui();
        let actions: Vec<(String, bool)> = ui.global::<Bar>().get_actions().iter().map(|a| (a.label.to_string(), a.enabled)).collect();
        if ui.global::<Bar>().get_more() {
            ui.global::<Bar>().invoke_more_tapped();
            self.f.screen.frame();
            let menu: Vec<String> = ui.global::<MenuState>().get_rows().iter().map(|r| r.label.to_string()).collect();
            let at = menu.iter().position(|l| l.starts_with(label)).unwrap_or_else(|| panic!("{label} in {menu:?}"));
            ui.global::<MenuState>().invoke_tapped(at as i32);
        } else {
            let at = actions.iter().position(|(l, _)| l.starts_with(label)).unwrap_or_else(|| panic!("{label} in {actions:?}"));
            assert!(actions[at].1, "{label} is enabled");
            ui.global::<Bar>().invoke_action(at as i32);
        }
        self.serve();
    }

    fn enabled(&mut self, label: &str) -> bool {
        self.f.screen.frame();
        let ui = self.ui();
        let actions: Vec<(String, bool)> = ui.global::<Bar>().get_actions().iter().map(|a| (a.label.to_string(), a.enabled)).collect();
        if ui.global::<Bar>().get_more() {
            return true; // folded into More: the menu lists it, enabled or not, as the bar's tests check
        }
        actions.iter().find(|(l, _)| l.starts_with(label)).is_some_and(|a| a.1)
    }

    /// Serves until the line under the list starts with `text` (a job is asked after on a timer).
    fn wait_note(&mut self, text: &str) {
        for _ in 0..60 {
            self.serve();
            if footer(&self.ui()).0.starts_with(text) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the line never said {text}: {}", footer(&self.ui()).0);
    }

    fn down(&mut self, n: i32) {
        for _ in 0..n {
            shell::act(Action::Move { pane: None, by: 1 });
        }
        self.serve();
    }

    fn confirm(&mut self) {
        shell::act(Action::Confirm(None));
        self.serve();
    }
}

// Home's tile opens the Rust app: the takes newest first, each with its name, length, date and size, and the storage left.
#[test]
fn the_tile_opens_the_recorder_with_the_takes_and_the_storage() {
    let mut r = Rig::new("recorder-tile");
    let ui = r.ui();
    r.open();
    assert_eq!(ui.get_screen(), 16, "the tile opens the Rust Recorder");
    assert_eq!(title(&ui), "Recordings");
    assert_eq!(labels(&ui), ["Open Road capture", "Rehearsal", "Open Road"], "newest first");
    assert_eq!(value_of(&ui, "Open Road"), "3:07 · Nov 1, 2026, 21:04 · 67.7 MB");
    assert_eq!(value_of(&ui, "Rehearsal"), "50:00 · Nov 2, 2026, 09:30 · 1.0 GB");
    assert_eq!(footer(&ui).0, "11.5 GB free of 59.6 GB", "the storage left");
    assert!(info(&ui).iter().any(|l| l.contains("3 takes")), "{:?}", info(&ui));
    assert_eq!(r.e.calls("record.storage").len(), 1);
}

// Play: a press or the bar's Play asks for the take; the take shows it is playing; Stop ends it.
#[test]
fn play_and_stop_a_take() {
    let mut r = Rig::new("recorder-play");
    let ui = r.ui();
    r.open();
    assert!(!r.enabled("Play"), "nothing under the cursor, nothing to play");
    r.down(1); // Open Road capture
    r.down(1); // Rehearsal
    r.confirm(); // a press plays
    assert_eq!(r.e.calls("record.play"), [json!({"take": 2})]);
    assert!(value_of(&ui, "Rehearsal").starts_with("Playing · "), "{}", value_of(&ui, "Rehearsal"));
    assert_eq!(footer(&ui).0, "Playing Rehearsal.");
    r.bar("Stop");
    assert_eq!(r.e.calls("record.play").last().unwrap(), &json!({"take": 0}), "Stop is take 0");
    assert!(!value_of(&ui, "Rehearsal").starts_with("Playing"));
}

// Rename: the keyboard asks for the name, the engine renames, the list shows it, the cursor stays on the take.
#[test]
fn rename_a_take() {
    let mut r = Rig::new("recorder-rename");
    let ui = r.ui();
    shell::set_text_on_screen(false);
    r.open();
    r.down(1);
    r.down(1); // Rehearsal
    r.bar("Rename");
    assert!(ui.global::<KeyboardState>().get_open());
    assert_eq!(ui.global::<KeyboardState>().get_title().as_str(), "Rename Rehearsal");
    for _ in 0.."Rehearsal".len() {
        assert!(shell::key(&slint::SharedString::from(slint::platform::Key::Backspace)));
    }
    for ch in "Soundcheck".chars() {
        assert!(shell::key(&ch.to_string()));
    }
    assert!(shell::key(&slint::SharedString::from(slint::platform::Key::Return)));
    r.serve();
    assert_eq!(r.e.calls("record.rename"), [json!({"take": 2, "name": "Soundcheck"})]);
    assert_eq!(labels(&ui), ["Open Road capture", "Soundcheck", "Open Road"]);
    assert!(rows(&ui)[1].cursor, "the cursor stays on the take");
    assert_eq!(footer(&ui).0, "Renamed to Soundcheck.");
}

// Delete asks first; Cancel keeps the take, Delete removes it and the storage is read again.
#[test]
fn delete_a_take_after_asking() {
    let mut r = Rig::new("recorder-delete");
    let ui = r.ui();
    r.open();
    r.down(1);
    r.bar("Delete");
    assert!(ui.global::<NoticeState>().get_open());
    assert_eq!(ui.global::<NoticeState>().get_title().as_str(), "Delete Open Road capture?");
    shell::act(Action::Cancel(None));
    r.serve();
    assert!(r.e.calls("record.delete").is_empty() && labels(&ui).len() == 3, "Cancel deletes nothing");
    r.bar("Delete");
    shell::act(Action::Move { pane: None, by: 1 }); // the first answer: Delete
    shell::act(Action::Confirm(None));
    r.serve();
    assert_eq!(r.e.calls("record.delete"), [json!({"take": 3})]);
    assert_eq!(labels(&ui), ["Rehearsal", "Open Road"]);
    assert_eq!(footer(&ui).0, "Open Road capture deleted.");
    assert_eq!(r.e.calls("record.storage").len(), 2, "the storage was read again after it");
}

// An overwritten or closed confirmation notice must never later fire its destructive action.
#[test]
fn overwritten_delete_confirmation_does_not_fire() {
    let mut r = Rig::new("rec-ovw");
    let ui = r.ui();
    r.open();
    r.down(1);
    r.bar("Delete");
    assert!(ui.global::<NoticeState>().get_open());
    assert_eq!(ui.global::<NoticeState>().get_title().as_str(), "Delete Open Road capture?");
    // Overwrite the open confirmation with a new notice on the same screen, then accept choice 0 ("OK").
    shell::ask("Info", "Something else happened.", &["OK"]);
    assert_eq!(ui.global::<NoticeState>().get_title().as_str(), "Info");
    ui.global::<NoticeState>().invoke_tapped(0);
    r.serve();
    assert!(r.e.calls("record.delete").is_empty(), "overwritten delete confirmation must not fire");
    assert_eq!(labels(&ui).len(), 3, "all takes remain intact");
}

// The bar's actions on a take that is not the first, with only what the FANTOM's panel can send (#856).
#[test]
fn the_panel_alone_renames_deletes_and_exports_any_take() {
    for action in ["Rename", "Delete", "Export"] {
        let mut r = Rig::on(&format!("recorder-panel-{action}"), Some("fantom-07"));
        let ui = r.ui();
        let drive = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("oscairn-recorder-panel-{}", std::process::id()));
        std::fs::create_dir_all(&drive).unwrap();
        r.e.drives = vec![drive.display().to_string()];
        shell::recorder_start_dir(drive.clone());
        let mut keys = super::panel_keys::Keys::new(|totals| {
            r.f.navigation(totals);
            r.serve();
        });
        keys.open(&ui, "Recordings");
        keys.dial(1, || rows(&ui).iter().any(|r| r.cursor && r.label == "Rehearsal"));
        assert_ne!(labels(&ui)[0], "Rehearsal");
        keys.action(&ui, action);
        match action {
            "Rename" => assert_eq!(ui.global::<KeyboardState>().get_title().as_str(), "Rename Rehearsal"),
            "Delete" => {
                keys.dial(1, || ui.global::<NoticeState>().get_cursor() == 0);
                keys.press("enter");
                drop(keys);
                assert_eq!(r.e.calls("record.delete"), [json!({"take": 2})]);
            }
            _ => {
                keys.dial(1, || rows(&ui).iter().any(|r| r.cursor && r.label == "Choose this folder"));
                keys.press("enter");
                drop(keys);
                assert_eq!(r.e.calls("record.export"), [json!({"take": 2, "folder": drive.display().to_string()})]);
            }
        }
        let _ = std::fs::remove_dir_all(&drive);
    }
}

// Export: the file chooser picks a folder (a drive's), the engine copies the take there; a refusal is the line.
#[test]
fn export_a_take_to_a_folder() {
    let mut r = Rig::new("recorder-export");
    let ui = r.ui();
    let drive = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("oscairn-recorder-drive-{}", std::process::id())); // no symlink: the chooser lists real folders
    std::fs::create_dir_all(drive.join("Stick")).unwrap();
    r.e.drives = vec![drive.join("Stick").display().to_string()];
    shell::recorder_start_dir(drive.clone());
    r.open();
    r.down(3); // Open Road
    r.bar("Export");
    assert_eq!(title(&ui), "Recordings › Export to");
    assert!(labels(&ui).contains(&"Choose this folder".to_string()), "{:?}", labels(&ui));
    // Back out: nothing was exported.
    shell::act(Action::Cancel(None)); // closes the chooser
    r.serve();
    assert_eq!(title(&ui), "Recordings");
    assert!(r.e.calls("record.export").is_empty());
    // The chooser, started where the drive is, chooses the folder shown.
    r.down(3);
    r.bar("Export");
    export_chooser_to(&mut r, &drive.join("Stick"));
    assert_eq!(r.e.calls("record.export"), [json!({"take": 1, "folder": drive.join("Stick").display().to_string()})]);
    assert!(footer(&ui).0.starts_with("Exporting Open Road..."), "it runs as a job, shown as it goes: {}", footer(&ui).0);
    assert!(r.enabled("Cancel export"), "the Export action is Cancel export while it runs");
    r.wait_note("Open Road exported to ");
    assert_eq!(footer(&ui).0, format!("Open Road exported to {}/2026-11-01 21-04-17 Open Road.", drive.join("Stick").display()));
    assert!(!r.e.calls("record.exportJob").is_empty() && r.e.calls("record.exportCancel").is_empty());
    r.down(3);
    assert!(r.enabled("Export"), "the Export action is back");
    assert_eq!(title(&ui), "Recordings");
    // A second export, canceled while it runs.
    r.bar("Export");
    export_chooser_to(&mut r, &drive.join("Stick"));
    r.bar("Cancel export");
    assert_eq!(r.e.calls("record.exportCancel"), [json!({"job": 2})]);
    r.wait_note("Export of Open Road canceled");
    // A folder the engine does not have: its refusal is the line, the list is still there.
    r.e.drives.clear();
    r.down(3);
    r.bar("Export");
    export_chooser_to(&mut r, &drive.join("Stick"));
    assert_eq!(footer(&ui).0, "folder is not a folder that is there");
    assert_eq!(labels(&ui).len(), 3);
    let _ = std::fs::remove_dir_all(&drive);
}

/// With the folder chooser open, goes to `dir` (up to the root, then down its parts) and chooses it.
fn export_chooser_to(r: &mut Rig, dir: &std::path::Path) {
    let ui = r.ui();
    // The chooser starts in the drive's folder: into the stick.
    let name = dir.file_name().unwrap().to_string_lossy().to_string();
    let at = labels(&ui).iter().position(|l| *l == name).unwrap_or_else(|| panic!("{name} in {:?}", labels(&ui)));
    r.f.screen.ui.global::<PartState>().invoke_tapped(at as i32);
    r.serve();
    let at = labels(&ui).iter().position(|l| l == "Choose this folder").unwrap();
    r.f.screen.ui.global::<PartState>().invoke_tapped(at as i32);
    r.serve();
}

// Record...: what is recorded is chosen from a menu (Main and the notes, every output, each part and bus) and the take
// starts; the top bar's Record stops it; Capture saves the buffer; the new takes are on the list.
#[test]
fn record_a_choice_stop_and_capture() {
    let mut r = Rig::new("recorder-record");
    let ui = r.ui();
    r.open();
    r.bar("Record...");
    assert!(ui.global::<MenuState>().get_open());
    let items: Vec<String> = ui.global::<MenuState>().get_rows().iter().map(|r| r.label.to_string()).collect();
    assert_eq!(items, ["Main and the notes played", "Every device output", "Part: Lead", "Bus: Reverb"]);
    ui.global::<MenuState>().invoke_tapped(3);
    r.serve();
    assert_eq!(r.e.calls("record.start"), [json!({"taps": [{"kind": "part", "part": 101}]})]);
    assert_eq!(labels(&ui)[0], "Untitled", "the take being recorded is first");
    assert!(value_of(&ui, "Untitled").starts_with("Recording · "), "{}", value_of(&ui, "Untitled"));
    // The bar's Record is now Stop recording.
    r.bar("Stop recording");
    assert_eq!(r.e.calls("record.stop"), [json!({"take": 4})]);
    assert!(!value_of(&ui, "Untitled").starts_with("Recording"), "{}", value_of(&ui, "Untitled"));
    assert_eq!(r.e.calls("record.start").len(), 1);
    // Every device output.
    r.bar("Record...");
    ui.global::<MenuState>().invoke_tapped(1);
    r.serve();
    assert_eq!(r.e.calls("record.start")[1], json!({"taps": [{"kind": "output", "port": 0}, {"kind": "output", "port": 1}]}));
    r.bar("Stop recording");
    // The default: Main and the notes, no taps.
    r.bar("Record...");
    ui.global::<MenuState>().invoke_tapped(0);
    r.serve();
    assert_eq!(r.e.calls("record.start")[2], json!({}));
    r.bar("Stop recording");
    // Capture: "save what I just played".
    let before = labels(&ui).len();
    r.bar("Capture");
    assert_eq!(r.e.calls("record.start").len(), 4);
    assert_eq!(r.e.calls("record.start")[3]["from"], json!({"secondsAgo": 30.0}), "its length is the capture buffer's");
    assert_eq!(labels(&ui).len(), before + 1, "the capture is on the list");
}

// A take being written cannot be changed; the bar says so by not offering it.
#[test]
fn a_take_being_recorded_is_not_played_renamed_deleted_or_exported() {
    let mut r = Rig::new("recorder-live");
    let ui = r.ui();
    r.open();
    r.bar("Record...");
    ui.global::<MenuState>().invoke_tapped(0);
    r.serve();
    r.down(1); // the take recording
    assert!(rows(&ui)[0].cursor);
    for tool in ["Play", "Rename", "Delete", "Export"] {
        assert!(!r.enabled(tool), "{tool} on a take being written");
    }
    // Play, Rename and Delete are icons on the bar (#962); Export and Record... keep their words.
    let icons: Vec<(String, i32)> = ui.global::<Bar>().get_actions().iter().map(|a| (a.label.to_string(), a.icon)).collect();
    let of = |l: &str| icons.iter().find(|a| a.0 == l).map(|a| a.1);
    use crate::topbar::icon;
    assert_eq!([of("Play"), of("Rename"), of("Delete"), of("Export"), of("Record...")], [Some(icon::PLAY), Some(icon::RENAME), Some(icon::DELETE), Some(0), Some(0)], "{icons:?}");
    r.confirm();
    assert!(r.e.calls("record.play").is_empty(), "a press on it plays nothing");
}

// Back goes Home.
#[test]
fn back_goes_home() {
    let mut r = Rig::new("recorder-back");
    let ui = r.ui();
    r.open();
    shell::act(Action::Cancel(None));
    assert_eq!(ui.get_screen(), 0);
}

// An empty drive: no takes says what to do, the storage line is still there.
#[test]
fn no_takes_says_how_to_make_one() {
    let mut e = Fake::new();
    e.takes.clear();
    let mut f = Fixture::on("recorder-empty", None);
    f.engine.answer();
    f.pump();
    let mut r = Rig { f, e };
    r.serve();
    r.open();
    assert!(labels(&r.ui()).is_empty());
    assert!(info(&r.ui()).iter().any(|l| l.contains("No recordings yet")), "{:?}", info(&r.ui()));
    assert_eq!(footer(&r.ui()).0, "11.5 GB free of 59.6 GB");
    // The dial moving up reaches the top bar, where Record is.
    shell::act(Action::Move { pane: None, by: -1 });
    assert!(super::bar::on_the_bar(&r.ui()));
}

// Pictures: the take list and the recording state, at the FANTOM-0's window (1280x720, the keyboard's 1.55 scale).
#[test]
fn pictures_of_the_recorder() {
    fit_to_window();
    let mut r = Rig::on("recorder-shots", Some("fantom-07"));
    let ui = r.ui();
    r.f.screen.resize(1280, 720);
    r.f.screen.set_scale(1.55);
    shell::goto(shell::Screen::Recorder);
    r.serve();
    r.down(1);
    r.down(1);
    let shoot = |r: &mut Rig, name: &str| {
        r.serve();
        r.f.screen.frame();
        r.f.screen.frame();
        png(&r.f.screen, name);
        if let Some(dir) = std::env::var_os("OSCAIRN_RECORDER_SHOTS") {
            png_of(&dir.to_string_lossy(), &r.f.screen.pixels, r.f.screen.w, r.f.screen.h, name);
        }
    };
    shoot(&mut r, "recorder-takes");
    r.bar("Record...");
    ui.global::<MenuState>().invoke_tapped(2);
    r.serve();
    shoot(&mut r, "recorder-recording");
    assert!(labels(&ui).iter().any(|l| l == "Untitled"));
}
