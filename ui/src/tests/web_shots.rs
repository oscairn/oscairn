// SPDX-License-Identifier: AGPL-3.0-or-later
//! The website's screenshots (oscairn.org, #288): the shell through a fake engine that answers as the real one would for
//! one Performance, "B3 Gospel Organ" (a drawbar organ through a rotary speaker, a Concert Grand, a bass and a hall reverb),
//! a Library and a Setlist of real names, and the Settings app; every screen in the default theme at the FANTOM-07's size
//! (1280x720 at 1.55) and in a desktop window (1280x720 at 1), both drawn at twice the pixels so they stay sharp on a
//! high-density screen. Ignored in the normal run; `ui/web-shots.sh` runs it and writes WEB_SHOTS/SIZE-SCREEN.png.

use super::drawbars::organ;
use super::library_fake::{stored, Library};
use super::settings_fake::{port, Settings};
use super::*;
use std::time::Duration;

const INPUT: u64 = 0xFFFF_FFFE;
const OUTPUT: u64 = 0xFFFF_FFFF;

/// Each window: its name in the pictures, the profile, the window in physical pixels and the scale (the real one, twice).
const SIZES: [(&str, Option<&str>, usize, usize, f32); 2] = [("fantom-07", Some("fantom-07"), 2560, 1440, 3.1), ("desktop", None, 2560, 1440, 2.0)];

/// The organ's registration, 88 8800 008, its percussion on (third, fast), vibrato C3.
fn organ_value(param: u64) -> f64 {
    match param {
        0..=8 => [8., 8., 8., 8., 0., 0., 0., 0., 8.][param as usize],
        9..=11 => 1.,
        14 => 6.,
        15 => 0.78,
        17 => 4.,
        21 => -9.,
        23 => -3.,
        _ => 0.,
    }
}

fn organ_text(param: u64, v: f64) -> String {
    match param {
        0..=8 | 17 | 24 => format!("{v:.0}"),
        9 => ["Off", "On"][(v as usize).min(1)].into(),
        10 => ["Second", "Third"][(v as usize).min(1)].into(),
        11 => ["Normal", "Fast"][(v as usize).min(1)].into(),
        12 => ["Normal", "Soft"][(v as usize).min(1)].into(),
        13 => ["Single", "Multi"][(v as usize).min(1)].into(),
        14 => ["V1", "V2", "V3", "C0", "C1", "C2", "C3", "Off"][(v as usize).min(7)].into(),
        15 => format!("{:.1} dB", 20. * v.max(1e-4).log10()),
        16 => ["Post", "Pre"][(v as usize).min(1)].into(),
        18 => ["Tonewheel", "Transistor"][(v as usize).min(1)].into(),
        21 | 23 => format!("{v:.1} dB"),
        _ => format!("{v:.0}"),
    }
}

fn node(id: u64, name: &str, plugin: &str, inputs: u64, outputs: u64, notes: u64, path: &str) -> serde_json::Value {
    let ports = |n: u64| if n > 0 { json!([{"id": 0, "name": "Main", "channels": n}]) } else { json!([]) };
    json!({"id": id, "name": name, "plugin": {"id": plugin, "name": name, "version": "1.0.0", "path": path, "lanes": []}, "audioInputs": ports(inputs), "audioOutputs": ports(outputs),
           "noteInputs": notes, "noteOutputs": 0, "enabled": true, "ringing": false, "parameterRevision": 1})
}

fn wire(id: u64, notes: bool, part: Option<u64>, from: u64, to: u64, level: f64) -> serde_json::Value {
    json!({"id": id, "kind": if notes { "notes" } else { "audio" }, "owner": if part.is_some() { "part" } else { "user" }, "part": part, "from": from, "to": to, "fromPort": 0, "toPort": 0,
           "channels": [], "level": level, "pan": 0.0, "mute": false, "solo": false, "zones": [], "send": 0, "split": 0, "lane": 0, "fader": false, "connected": true, "enabled": true})
}

fn part(id: u64, name: &str, level: f64, chain: &[u64], keys: Option<(u32, u32)>) -> serde_json::Value {
    let input = match keys {
        Some((lo, hi)) => json!({"kind": "notes", "devices": [], "zones": [{"keys": [lo, hi], "transpose": 0}]}),
        None => json!({"kind": "bus"}),
    };
    json!({"id": id, "name": name, "level": level, "mute": false, "solo": false, "chain": chain, "bus": 0, "sends": [], "input": input})
}

/// B3 Gospel Organ: the organ through its rotary speaker on the upper keys, a Concert Grand over it, a bass on the left hand,
/// a hall reverb bus fed by the organ and the piano, a master compressor; two controls (the rotary's speed, the reverb's mix).
fn graph(organ_path: &str) -> serde_json::Value {
    let control = |id: u64, name: &str, value: f64, node: u64, param: u64| {
        json!({"id": id, "part": 0, "name": name, "value": value,
               "targets": [{"kind": "parameter", "node": node, "param": param, "start": 0.0, "end": 1.0, "curve": "linear", "relative": false, "base": 0.0, "offIn": []}]})
    };
    json!({
        "audioInputs": [], "audioOutputs": [{"id": 0, "name": "Main out", "channels": 2}],
        "nodes": [
            node(1, "Tonewheel Organ", "org.oscairn.organ", 0, 2, 1, organ_path),
            node(2, "Rotary Speaker", "org.oscairn.effects.rotary", 2, 2, 0, ""),
            node(3, "Concert Grand", "org.oscairn.sampler", 0, 2, 1, ""),
            node(4, "Fingered Bass", "org.oscairn.sampler", 0, 2, 1, ""),
            node(5, "Hall Reverb", "org.oscairn.effects.reverb", 2, 2, 0, ""),
            node(8, "Bus Compressor", "org.oscairn.effects.compressor", 2, 2, 0, ""),
        ],
        "parts": [
            part(10, "Organ", 0.82, &[1, 2], Some((48, 96))),
            part(11, "Piano", 0.55, &[3], Some((36, 96))),
            part(12, "Bass", 0.74, &[4], Some((21, 47))),
            part(13, "Reverb", 0.6, &[5], None),
        ],
        "wires": [
            wire(1, true, Some(10), INPUT, 1, 1.0), wire(2, false, Some(10), 1, 2, 1.0), wire(3, false, Some(10), 2, 8, 1.0),
            wire(4, true, Some(11), INPUT, 3, 1.0), wire(5, false, Some(11), 3, 8, 1.0),
            wire(6, true, Some(12), INPUT, 4, 1.0), wire(7, false, Some(12), 4, 8, 1.0),
            wire(8, false, Some(10), 2, 5, 0.3), wire(9, false, Some(11), 3, 5, 0.45), wire(10, false, Some(13), 5, 8, 1.0),
            wire(11, false, None, 8, OUTPUT, 1.0),
        ],
        "connections": [], "mappings": [],
        "controls": [control(20, "Rotary Speed", 1.0, 2, 0), control(21, "Drive", 0.4, 2, 1), control(22, "Reverb Mix", 0.35, 5, 0),
                     control(23, "Organ Volume", 0.78, 1, 15), control(24, "Piano Level", 0.55, 3, 0), control(25, "Bass Tone", 0.62, 4, 0)],
        "scenes": [{"id": 1, "name": "Intro"}, {"id": 2, "name": "Verse"}, {"id": 3, "name": "Chorus"}, {"id": 4, "name": "Shout"}, {"id": 5, "name": "Ballad"}],
        "scene": 3,
        "master": {"level": 1.0, "pan": 0.0},
    })
}

/// The panel's controls: the faders on the drawbars, the knobs on the rotary, the reverb, the percussion, the key click,
/// the vibrato and the bass's level, the pedal on the organ's level, a button on the scene.
fn assignments() -> serde_json::Value {
    let plays = |control: &str, target: serde_json::Value| {
        let mut a = json!({"control": control, "part": 0});
        a.as_object_mut().unwrap().extend(target.as_object().unwrap().clone());
        a
    };
    let param = |p: u64| json!({"kind": "parameter", "node": 1, "param": p});
    let mut all: Vec<_> = (0..9).map(|i| plays(&format!("fader:{}", i + 1), param(i))).collect();
    all.extend([
        plays("knob:1", json!({"kind": "control", "id": 20})),
        plays("knob:2", param(9)),
        plays("knob:3", param(14)),
        plays("knob:4", param(17)),
        plays("knob:5", json!({"kind": "control", "id": 22})),
        plays("knob:6", json!({"kind": "partLevel", "id": 12})),
        plays("pedal:1", json!({"kind": "partLevel", "id": 10})),
        plays("button:1", json!({"kind": "scene", "id": 0})),
    ]);
    json!(all)
}

/// The Library: the Performances a keyboard player keeps, tagged, a few starred or colored, one described.
fn library() -> Library {
    let items = [
        ("B3 Gospel Organ", &["organ", "gospel"][..]),
        ("Concert Grand", &["piano", "acoustic"]),
        ("Suitcase Rhodes", &["electric piano", "soul"]),
        ("Wurly Ballad", &["electric piano", "ballad"]),
        ("Jazz Trio Organ", &["organ", "jazz"]),
        ("Cathedral Pipes", &["organ", "church"]),
        ("Grand + Strings", &["piano", "layer"]),
        ("Funk Clav", &["clavinet", "funk"]),
        ("Split: Bass | Rhodes", &["split", "soul"]),
        ("Warm Analog Pad", &["pad", "synth"]),
        ("Brass Section", &["brass", "horns"]),
        ("Vintage Strings", &["strings", "pad"]),
        ("Saw Lead", &["lead", "synth"]),
        ("Choir Aahs", &["choir", "pad"]),
        ("Vibraphone", &["mallets", "jazz"]),
        ("Upright Piano", &["piano", "acoustic"]),
        ("Rock Organ Overdrive", &["organ", "rock"]),
        ("Harpsichord", &["baroque", "keys"]),
        ("Bell Pad", &["pad", "bells"]),
        ("Synth Bass", &["bass", "synth"]),
    ];
    let mut lib = Library::new(
        items
            .iter()
            .enumerate()
            .map(|(i, (name, tags))| {
                let s = stored("performance", &format!("p{i}"), name).tags(tags);
                match i {
                    0 => s.starred().colored("#e8833a").described("Full drawbars, fast Leslie, third percussion; piano and bass under it"),
                    1 | 2 | 8 => s.starred(),
                    5 => s.colored("#3e63dd"),
                    _ => s,
                }
            })
            .collect(),
    );
    lib.open = ("p0".into(), "B3 Gospel Organ".into(), false);
    // The Setlist: one Sunday's Performances, a bank for each part of the service, a few colored.
    let colors = ["", "", "#3e63dd", "", "", "#e8833a", "", "", "", "#2e7d32", "", ""];
    let bank = |name: &str, ids: [usize; 12]| {
        let slots: Vec<_> = ids.iter().zip(colors).map(|(p, color)| json!({"id": format!("p{p}"), "name": items[*p].0, "color": color, "label": ""})).collect();
        json!({"name": name, "slots": slots})
    };
    lib.items.push(stored("setlist", "sunday", "Sunday Service"));
    lib.items.push(stored("setlist", "wedding", "Wedding Set"));
    lib.docs = vec![
        json!({"format": "oscairn.setlist", "version": 2, "info": {"id": "sunday", "name": "Sunday Service"}, "display": {"mode": "grid", "columns": 4, "rows": 3},
               "pages": [bank("Opening", [0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 13]), bank("Worship", [5, 13, 11, 1, 9, 0, 14, 15, 2, 6, 18, 12]), bank("Offering", [3, 2, 15, 9, 14, 6, 1, 11, 0, 13, 18, 7])]}),
        json!({"format": "oscairn.setlist", "version": 2, "info": {"id": "wedding", "name": "Wedding Set"}, "display": {"mode": "list", "columns": 4, "rows": 3}, "pages": [bank("Ceremony", [1, 6, 11, 13, 9, 15, 2, 3, 14, 18, 0, 5])]}),
    ];
    lib
}

struct Stage {
    f: Fixture,
    graph: serde_json::Value,
    lib: Library,
    set: Settings,
}

impl Stage {
    fn new(name: &str, profile: Option<&str>, organ_path: &str) -> Stage {
        let mut f = Fixture::on(name, profile);
        f.engine.answer(); // session.hello
        f.pump();
        let config = super::settings::folder(name);
        shell::settings_folders(Some(config.clone()), crate::theme::Places { built_in: None, installed: Some(config.join("themes")) });
        let mut set = Settings::new();
        set.ports = vec![port("Roland FANTOM-07", &[("fantom-07", "Roland FANTOM-07")]), port("USB MIDI Interface", &[]), port("Bass Pedalboard", &[])];
        let mut s = Stage { f, graph: graph(organ_path), lib: library(), set };
        s.serve();
        s
    }

    /// Answers every request as the engine would until nothing but the meters is asked for a moment.
    fn serve(&mut self) {
        let mut quiet = 0;
        while quiet < 4 {
            slint::platform::update_timers_and_animations();
            let Some(r) = self.f.engine.try_request(Duration::from_millis(60)) else {
                quiet += 1;
                continue;
            };
            let method = r["method"].as_str().unwrap_or_default().to_string();
            quiet = if method == "parts.meters" || method == "graph.meters" { quiet + 1 } else { 0 };
            let p = &r["params"];
            let result = match method.as_str() {
                "graph.get" => self.graph.clone(),
                "performance.info" => json!({"id": "p0", "name": "B3 Gospel Organ", "description": "", "tags": ["organ", "gospel"], "color": "", "unsaved": false}),
                "performance.reopen" => json!({"notice": ""}),
                "edit.history" => json!({"undo": "Drawbar 4'", "redo": ""}),
                "subscribe" | "unsubscribe" | "controllers.view" | "memory.shell" | "controllers.sceneSelect" => json!({"accepted": true}),
                "assignments.get" => json!({"assignments": assignments()}),
                "play.get" => json!({"view": "both", "labels": {}}),
                "record.get" => json!({"recording": 0, "retro": {"seconds": 30}, "takes": []}),
                "memory.state" => json!({"systemAvailable": 610u64 << 20, "device": 1u64 << 30}),
                "transport.get" => json!({"playing": false, "tempo": 92.0, "beat": 0, "clockSource": "internal", "clockOutputs": []}),
                "parts.meters" => json!({"meters": [
                    {"part": 10, "peak": 0.62, "channels": [0.58, 0.62], "stolen": 0, "hardChokes": 0},
                    {"part": 11, "peak": 0.34, "channels": [0.31, 0.34], "stolen": 0, "hardChokes": 0},
                    {"part": 12, "peak": 0.47, "channels": [0.47, 0.45], "stolen": 0, "hardChokes": 0},
                    {"part": 13, "peak": 0.18, "channels": [0.16, 0.18], "stolen": 0, "hardChokes": 0}]}),
                "graph.meters" => json!({"meters": [{"wire": 3, "peak": 0.6}, {"wire": 5, "peak": 0.3}, {"wire": 7, "peak": 0.45}, {"wire": 11, "peak": 0.7}, {"wire": 10, "peak": 0.15}]}),
                "params.list" if p["node"] == 1 => organ(),
                "params.list" => {
                    let names: &[&str] = match p["node"].as_u64() { Some(2) => &["Speed", "Drive"], Some(5) => &["Mix"], Some(3) => &["Level"], Some(4) => &["Tone"], _ => &["Level"] };
                    json!({"parameters": names.iter().enumerate().map(|(i, n)| json!({"id": i, "name": n, "module": "", "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.5, "stepped": false, "flags": 0})).collect::<Vec<_>>()})
                }
                "params.get" => json!({"values": p["values"].as_array().into_iter().flatten().map(|v| {
                    let (node, param) = (v["node"].as_u64().unwrap_or(0), v["param"].as_u64().unwrap_or(0));
                    json!({"node": node, "param": param, "value": if node == 1 { organ_value(param) } else { self.control_value(node, param) }})
                }).collect::<Vec<_>>()}),
                "params.text" if p["node"] == 1 => json!({"text": organ_text(p["param"].as_u64().unwrap_or(0), p["value"].as_f64().unwrap_or(0.))}),
                "params.text" if p["node"] == 2 && p["param"] == 0 => json!({"text": if p["value"].as_f64().unwrap_or(0.) >= 0.5 { "Fast" } else { "Slow" }}),
                "params.text" => json!({"text": format!("{:.0}%", p["value"].as_f64().unwrap_or(0.) * 100.)}),
                _ => match self.lib.handle(&method, p).or_else(|e| if e.code == -32601 { self.set.handle(&method, p) } else { Err(e) }) {
                    Ok(v) => v,
                    Err(_) => json!({}), // what neither fake knows is answered empty, as an idle engine
                },
            };
            self.f.reply(&r, json!({ "result": result }));
        }
        for _ in 0..3 {
            self.f.screen.frame();
        }
    }

    fn status(&mut self) {
        self.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.23, "audioDevice": "Built-in Output", "sampleRate": 48000}})));
        self.f.pump();
        // The controls where the player left them (graph.get's values are the stored ones).
        let controls: Vec<_> = self.graph["controls"].as_array().unwrap().iter().map(|c| json!({"control": c["id"], "value": c["value"]})).collect();
        self.f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controls.changed", "params": {"controls": controls}})));
        self.f.pump();
        self.serve();
    }

    /// The value of the control that alone drives a plugin's parameter (the rotary's speed, the reverb's mix...).
    fn control_value(&self, node: u64, param: u64) -> f64 {
        let drives = |c: &&serde_json::Value| c["targets"][0]["node"] == node && c["targets"][0]["param"] == param;
        self.graph["controls"].as_array().unwrap().iter().find(drives).and_then(|c| c["value"].as_f64()).unwrap_or(0.5)
    }

    fn shoot(&mut self, dir: &str, name: &str) {
        self.serve();
        // The whole window drawn afresh: after a resize the renderer repaints only what changed, which leaves the rest black.
        let s = &mut self.f.screen;
        let (window, pixels, w) = (&s.window, &mut s.pixels, s.w);
        window.request_redraw();
        window.draw_if_needed(|r| {
            r.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            r.render(pixels, w);
            r.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
        });
        let s = &self.f.screen;
        assert!(s.pixels.iter().any(|p| p.r > 200 || p.g > 200), "{name}: something drawn");
        png_of(dir, &s.pixels, s.w, s.h, name);
    }
}

// Run by ui/web-shots.sh (ignored otherwise): the pictures go to WEB_SHOTS (or target/web-shots).
#[test]
#[ignore = "writes the website's screenshots; run by ui/web-shots.sh"]
fn website_screenshots() {
    fit_to_window();
    let out = std::env::var("WEB_SHOTS").unwrap_or_else(|_| "target/web-shots".into());
    // The organ's layouts (the full one and the compact one oscairn/organ ships) beside its build, as a plugin installs it (Layouts/), so its editor draws the drawbars.
    let bundle = std::env::temp_dir().join(format!("oscairn-web-shots-organ-{}", std::process::id()));
    std::fs::create_dir_all(bundle.join("Layouts")).unwrap();
    for layout in ["organ-layout.json", "organ-layout-compact.json"] {
        std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(layout), bundle.join("Layouts").join(layout)).unwrap();
    }
    for (size, profile, w, h, scale) in SIZES {
        let mut s = Stage::new(&format!("web-{size}"), profile, bundle.to_str().unwrap());
        s.f.screen.resize(w, h);
        s.f.screen.set_scale(scale);
        s.status();
        let ui = s.f.screen.ui.clone_strong();
        let shot = |s: &mut Stage, what: &str| s.shoot(&out, &format!("{size}-{what}"));
        ui.global::<HomeState>().invoke_tapped(tile_of(&ui, "Performance"));
        s.serve();
        assert_eq!(ui.get_screen(), 3, "{size}: Play");
        shot(&mut s, "play");
        shell::goto(shell::Screen::Routing);
        s.serve();
        ui.global::<crate::RoutingState>().invoke_zoom_press(2); // Fit: the whole graph in view
        shot(&mut s, "routing");
        shell::probe_edit("org.oscairn.organ", None); // opens Part Edit on it; the second call finds it open
        s.serve();
        assert!(shell::probe_edit("org.oscairn.organ", Some(0)).is_some(), "{size}: the organ's editor opens");
        s.serve();
        shot(&mut s, "plugin-editor");
        shell::goto(shell::Screen::Home);
        shell::goto(shell::Screen::Library);
        s.serve();
        shot(&mut s, "library");
        shell::goto(shell::Screen::Home);
        shell::goto(shell::Screen::Setlist);
        s.serve();
        shot(&mut s, "setlist");
        shell::goto(shell::Screen::Home);
        shell::goto(shell::Screen::Settings);
        s.serve();
        let pages = super::settings::tabs(&ui);
        for page in ["MIDI controllers", "Appearance"] {
            let i = pages.iter().position(|p| p == page).unwrap_or_else(|| panic!("{page} in {pages:?}"));
            ui.global::<crate::SettingsState>().invoke_show_page(i as i32);
            s.serve();
            shot(&mut s, &format!("settings-{}", page.to_lowercase().replace(' ', "-")));
        }
    }
    let _ = std::fs::remove_dir_all(&bundle);
}
