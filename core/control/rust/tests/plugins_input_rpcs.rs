// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! Integration tests for `plugins.*`, `pads.play`/`pads.pressure`, `panel.lamps`, `midi.ignore`,
//! `graph.replace`, `instruments.share`, `notes.controller` with `input`, and `transport.set`/`get`
//! `clockOutputs` (#23).

use oscairn_control::json::{self, Value};
use oscairn_control::session::{EndpointKind, Lamp, Lamps, MidiEndpoint};
use oscairn_control::{JsonRpc, Session};
use oscairn_package::rules::platform;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempHome {
    path: PathBuf,
    prev: Option<std::ffi::OsString>,
}

impl TempHome {
    fn new(label: &str) -> Result<Self, String> {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("oscairn-pluginput-{label}-{}-{n}", std::process::id()));
        if path.exists() {
            fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
        }
        fs::create_dir_all(&path).map_err(|e| e.to_string())?;
        let prev = std::env::var_os("OSCAIRN_DATA_HOME");
        std::env::set_var("OSCAIRN_DATA_HOME", &path);
        Ok(Self { path, prev })
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("OSCAIRN_DATA_HOME", v),
            None => std::env::remove_var("OSCAIRN_DATA_HOME"),
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn call(session: &mut Session, rpc: &mut JsonRpc, method: &str, params: &str) -> Result<Value, String> {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    let raw = rpc.dispatch(session, req.as_bytes()).ok_or_else(|| "no response".to_owned())?;
    json::parse(raw.as_bytes()).ok_or_else(|| format!("invalid json: {raw}"))
}

fn error_code(v: &Value) -> Option<i64> {
    match v.member("error").and_then(|e| e.member("code")) {
        Some(Value::Number(n)) => n.parse().ok(),
        _ => None,
    }
}

fn other_platform() -> &'static str {
    if platform() == "linux-arm64" {
        "linux-x86_64"
    } else {
        "linux-arm64"
    }
}

#[test]
fn plugins_store_lifecycle() -> Result<(), String> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = TempHome::new("store")?;
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // Empty store.
    let empty = call(&mut session, &mut rpc, "plugins.list", "{}")?;
    assert_eq!(empty.member("result").and_then(|r| r.member("plugins")), Some(&Value::Array(Vec::new())));

    // Create two fake CLAP builds to add for a foreign platform.
    let stage = home.path.join("staging");
    let build1 = stage.join("demo1.clap");
    fs::create_dir_all(&build1).map_err(|e| e.to_string())?;
    fs::write(build1.join("bin"), b"12345").map_err(|e| e.to_string())?;
    let build2 = stage.join("demo2.clap");
    fs::write(&build2, b"1234567890").map_err(|e| e.to_string())?;

    let foreign = other_platform();
    let here = platform();
    let b1 = json::quote(&build1.to_string_lossy());
    let b2 = json::quote(&build2.to_string_lossy());

    // Reject same platform, unknown platform, non-clap, bad extension.
    let bad_same = call(
        &mut session,
        &mut rpc,
        "plugins.addBuild",
        &format!(r#"{{"format":"clap","id":"org.test.demo","version":"1.0.0","platform":"{here}","path":{b1}}}"#),
    )?;
    assert_eq!(error_code(&bad_same), Some(-32005));

    let bad_fmt = call(
        &mut session,
        &mut rpc,
        "plugins.addBuild",
        &format!(r#"{{"format":"lv2","id":"org.test.demo","version":"1.0.0","platform":"{foreign}","path":{b1}}}"#),
    )?;
    assert_eq!(error_code(&bad_fmt), Some(-32005));

    let bad_plat = call(
        &mut session,
        &mut rpc,
        "plugins.addBuild",
        &format!(r#"{{"format":"clap","id":"org.test.demo","version":"1.0.0","platform":"nope-1","path":{b1}}}"#),
    )?;
    assert_eq!(error_code(&bad_plat), Some(-32005));

    // Add 1.0.0 and 2.0.0.
    let ok1 = call(
        &mut session,
        &mut rpc,
        "plugins.addBuild",
        &format!(r#"{{"format":"clap","id":"org.test.demo","version":"1.0.0","platform":"{foreign}","path":{b1}}}"#),
    )?;
    assert!(ok1.member("result").is_some(), "{ok1:?}");
    let ok2 = call(
        &mut session,
        &mut rpc,
        "plugins.addBuild",
        &format!(r#"{{"format":"clap","id":"org.test.demo","version":"2.0.0","platform":"{foreign}","path":{b2}}}"#),
    )?;
    assert!(ok2.member("result").is_some(), "{ok2:?}");

    // Add a leftover .removing folder and verify plugins.list cleans it up.
    let leftover = home.path.join("Plugins/clap/.stale.removing");
    fs::create_dir_all(&leftover).map_err(|e| e.to_string())?;

    let listed = call(&mut session, &mut rpc, "plugins.list", "{}")?;
    assert!(!leftover.exists());
    let Some(Value::Array(items)) = listed.member("result").and_then(|r| r.member("plugins")) else {
        return Err(format!("expected plugins array: {listed:?}"));
    };
    assert_eq!(items.len(), 2);
    let p1 = items.first().ok_or("missing item 0")?;
    let p2 = items.get(1).ok_or("missing item 1")?;
    assert_eq!(p1.member("version"), Some(&Value::String("1.0.0".into())));
    assert_eq!(p1.member("newest"), Some(&Value::Bool(false)));
    assert_eq!(p1.member("bytes"), Some(&Value::Number("5".into())));
    assert_eq!(p2.member("version"), Some(&Value::String("2.0.0".into())));
    assert_eq!(p2.member("newest"), Some(&Value::Bool(true)));
    assert_eq!(p2.member("bytes"), Some(&Value::Number("10".into())));

    // Dry-run removeUnused lists only 1.0.0 (2.0.0 is newest).
    let dry = call(&mut session, &mut rpc, "plugins.removeUnused", "{}")?;
    let Some(Value::Array(candidates)) = dry.member("result").and_then(|r| r.member("plugins")) else {
        return Err(format!("expected candidates: {dry:?}"));
    };
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates.first().and_then(|c| c.member("version")), Some(&Value::String("1.0.0".into())));

    // Keep 1.0.0 -> dry-run becomes empty.
    let kept = call(
        &mut session,
        &mut rpc,
        "plugins.keep",
        r#"{"format":"clap","id":"org.test.demo","version":"1.0.0","keep":true}"#,
    )?;
    assert!(kept.member("result").is_some());
    let dry_kept = call(&mut session, &mut rpc, "plugins.removeUnused", "{}")?;
    assert_eq!(dry_kept.member("result").and_then(|r| r.member("plugins")), Some(&Value::Array(Vec::new())));

    // Trying to removeUnused while kept returns removed:false with keptBy.
    let tried = call(
        &mut session,
        &mut rpc,
        "plugins.removeUnused",
        r#"{"remove":[{"format":"clap","id":"org.test.demo","version":"1.0.0"}]}"#,
    )?;
    let Some(Value::Array(tried_list)) = tried.member("result").and_then(|r| r.member("plugins")) else {
        return Err(format!("expected tried list: {tried:?}"));
    };
    assert_eq!(tried_list.first().and_then(|u| u.member("removed")), Some(&Value::Bool(false)));

    // Unkeep and removeUnused deletes 1.0.0, skips 2.0.0 (newest).
    let _ = call(
        &mut session,
        &mut rpc,
        "plugins.keep",
        r#"{"format":"clap","id":"org.test.demo","version":"1.0.0","keep":false}"#,
    )?;
    let removed = call(
        &mut session,
        &mut rpc,
        "plugins.removeUnused",
        r#"{"remove":[{"format":"clap","id":"org.test.demo","version":"1.0.0"},{"format":"clap","id":"org.test.demo","version":"2.0.0"}]}"#,
    )?;
    let Some(Value::Array(rem_list)) = removed.member("result").and_then(|r| r.member("plugins")) else {
        return Err(format!("expected rem list: {removed:?}"));
    };
    assert_eq!(rem_list.first().and_then(|u| u.member("removed")), Some(&Value::Bool(true)));
    assert_eq!(rem_list.get(1).and_then(|u| u.member("removed")), Some(&Value::Bool(false)));

    // Remove 2.0.0 directly.
    let rem_direct = call(
        &mut session,
        &mut rpc,
        "plugins.remove",
        &format!(r#"{{"format":"clap","id":"org.test.demo","version":"2.0.0","platform":"{foreign}"}}"#),
    )?;
    assert!(rem_direct.member("result").is_some());
    let after = call(&mut session, &mut rpc, "plugins.list", "{}")?;
    assert_eq!(after.member("result").and_then(|r| r.member("plugins")), Some(&Value::Array(Vec::new())));

    // Keeping an uninstalled plugin fails with -32005.
    let missing_keep = call(
        &mut session,
        &mut rpc,
        "plugins.keep",
        r#"{"format":"clap","id":"org.test.demo","version":"2.0.0","keep":true}"#,
    )?;
    assert_eq!(error_code(&missing_keep), Some(-32005));

    Ok(())
}

#[test]
fn pads_panel_lamps_and_midi_ignore() -> Result<(), String> {
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // pads.play and pads.pressure validation and happy path.
    assert!(call(&mut session, &mut rpc, "pads.play", r#"{"pad":0,"on":true,"velocity":0.8,"channel":2}"#)?.member("result").is_some());
    assert!(call(&mut session, &mut rpc, "pads.pressure", r#"{"pad":0,"pressure":0.5}"#)?.member("result").is_some());
    assert!(call(&mut session, &mut rpc, "pads.play", r#"{"pad":0,"on":false}"#)?.member("result").is_some());
    // Pressure on released pad is a no-op accepted.
    assert!(call(&mut session, &mut rpc, "pads.pressure", r#"{"pad":0,"pressure":0.5}"#)?.member("result").is_some());
    assert_eq!(error_code(&call(&mut session, &mut rpc, "pads.play", r#"{"pad":16,"on":true}"#)?), Some(-32602));
    assert_eq!(error_code(&call(&mut session, &mut rpc, "pads.play", r#"{"pad":0,"on":true,"velocity":1.5}"#)?), Some(-32602));
    assert_eq!(error_code(&call(&mut session, &mut rpc, "pads.pressure", r#"{"pad":0,"pressure":-0.1}"#)?), Some(-32602));

    // panel.lamps without host.
    let no_host = call(&mut session, &mut rpc, "panel.lamps", r#"{"set":[{"control":"play","on":true}]}"#)?;
    assert_eq!(no_host.member("result").and_then(|r| r.member("supported")), Some(&Value::Bool(false)));
    assert_eq!(no_host.member("result").and_then(|r| r.member("sent")), Some(&Value::Number("0".into())));

    // panel.lamps validation errors.
    assert_eq!(error_code(&call(&mut session, &mut rpc, "panel.lamps", r#"{"set":[]}"#)?), Some(-32602));
    assert_eq!(error_code(&call(&mut session, &mut rpc, "panel.lamps", r#"{"set":[{"control":"a","lamp":1,"on":true}]}"#)?), Some(-32602));
    assert_eq!(error_code(&call(&mut session, &mut rpc, "panel.lamps", r#"{"set":[{"control":"a","on":true,"level":5}]}"#)?), Some(-32602));
    assert_eq!(error_code(&call(&mut session, &mut rpc, "panel.lamps", r#"{"set":[{"control":"a"}]}"#)?), Some(-32602));
    assert_eq!(error_code(&call(&mut session, &mut rpc, "panel.lamps", r#"{"set":[{"lamp":1,"color":[1,2,3]}]}"#)?), Some(-32602));
    assert_eq!(error_code(&call(&mut session, &mut rpc, "panel.lamps", r#"{"set":[{"control":"pad1","color":[1,2]}]}"#)?), Some(-32602));

    // panel.lamps with host callback.
    let seen: Arc<Mutex<Vec<Lamp>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_cb = seen.clone();
    session.set_lamp_host(Some(Box::new(move |lamps: &[Lamp]| {
        if let Ok(mut g) = seen_cb.lock() {
            g.extend_from_slice(lamps);
        }
        Ok(Lamps { supported: true, sent: lamps.len() as u32, unknown: vec!["ghost".into()] })
    })));
    let with_host = call(
        &mut session,
        &mut rpc,
        "panel.lamps",
        r#"{"set":[{"control":"pad1","color":[10,20,30]},{"lamp":7,"level":128}]}"#,
    )?;
    assert_eq!(with_host.member("result").and_then(|r| r.member("supported")), Some(&Value::Bool(true)));
    assert_eq!(with_host.member("result").and_then(|r| r.member("sent")), Some(&Value::Number("2".into())));
    let recorded = seen.lock().map_err(|e| e.to_string())?.clone();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded.first().and_then(|l| l.color), Some([10, 20, 30]));
    assert_eq!(recorded.get(1).and_then(|l| l.number), Some(7));
    assert_eq!(recorded.get(1).and_then(|l| l.level), Some(128));

    // midi.ignore tracks mask across set_midi_inputs updates.
    session.set_midi_inputs(vec![
        MidiEndpoint { kind: EndpointKind::Usb, port: 1, name: "KeyLab".into(), source: 2 },
        MidiEndpoint { kind: EndpointKind::Port, port: 1, name: "DIN 1".into(), source: 5 },
    ]);
    assert_eq!(session.ignored_sources(), 0);
    assert!(call(&mut session, &mut rpc, "midi.ignore", r#"{"inputs":["KeyLab","Missing"]}"#)?.member("result").is_some());
    assert_eq!(session.ignored_sources(), 1u64 << 2);
    session.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, port: 1, name: "KeyLab".into(), source: 9 }]);
    assert_eq!(session.ignored_sources(), 1u64 << 9);
    assert!(call(&mut session, &mut rpc, "midi.ignore", r#"{"inputs":[]}"#)?.member("result").is_some());
    assert_eq!(session.ignored_sources(), 0);

    Ok(())
}

#[test]
fn notes_controller_input_and_clock_outputs() -> Result<(), String> {
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    session.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, port: 1, name: "Board".into(), source: 3 }]);
    assert!(call(&mut session, &mut rpc, "notes.controller", r#"{"controller":74,"value":100,"channel":1,"input":"Board"}"#)
        ?.member("result")
        .is_some());
    assert_eq!(
        error_code(&call(&mut session, &mut rpc, "notes.controller", r#"{"controller":74,"value":100,"input":""}"#)?),
        Some(-32602)
    );
    assert_eq!(
        error_code(&call(&mut session, &mut rpc, "notes.controller", r#"{"controller":74,"value":100,"input":"Unknown"}"#)?),
        Some(-32602)
    );

    // transport.set / transport.get clockOutputs round-trip.
    let set = call(
        &mut session,
        &mut rpc,
        "transport.set",
        r#"{"clockOutputs":[{"kind":"usb","port":1,"pattern":"Synth","match":"contains"}]}"#,
    )?;
    assert!(set.member("result").is_some());
    let got = call(&mut session, &mut rpc, "transport.get", "{}")?;
    let Some(Value::Array(outs)) = got.member("result").and_then(|r| r.member("clockOutputs")) else {
        return Err(format!("expected clockOutputs array: {got:?}"));
    };
    assert_eq!(outs.len(), 1);
    assert_eq!(outs.first().and_then(|o| o.member("pattern")), Some(&Value::String("Synth".into())));

    // Clear clockOutputs.
    assert!(call(&mut session, &mut rpc, "transport.set", r#"{"clockOutputs":[]}"#)?.member("result").is_some());
    let got_empty = call(&mut session, &mut rpc, "transport.get", "{}")?;
    assert_eq!(got_empty.member("result").and_then(|r| r.member("clockOutputs")), Some(&Value::Array(Vec::new())));

    // Reject invalid device rule.
    assert_eq!(
        error_code(&call(&mut session, &mut rpc, "transport.set", r#"{"clockOutputs":[{"kind":"bogus"}]}"#)?),
        Some(-32602)
    );

    Ok(())
}

#[test]
fn graph_replace_and_instruments_share_validation() -> Result<(), String> {
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();

    // graph.replace validation.
    assert_eq!(
        error_code(&call(&mut session, &mut rpc, "graph.replace", r#"{"node":1,"path":"","pluginId":"x"}"#)?),
        Some(-32602)
    );
    assert_eq!(
        error_code(&call(&mut session, &mut rpc, "graph.replace", r#"{"node":999,"path":"/tmp/x.clap","pluginId":"x"}"#)?),
        Some(-32001)
    );
    assert_eq!(
        error_code(&call(&mut session, &mut rpc, "graph.replace", r#"{"node":1,"path":"/tmp/x.clap","pluginId":"x","extra":1}"#)?),
        Some(-32602)
    );

    // instruments.share validation.
    assert_eq!(
        error_code(&call(&mut session, &mut rpc, "instruments.share", r#"{"source":999}"#)?),
        Some(-32001)
    );
    assert_eq!(
        error_code(&call(&mut session, &mut rpc, "instruments.share", r#"{"source":1,"extra":true}"#)?),
        Some(-32602)
    );

    Ok(())
}

/// json_rpc.cpp's panel.lamps: a lamp number out of range, a level and a color the host receives unchanged, the forms refused,
/// the host's own unknown names, and its refusal as -32005.
#[test]
fn panel_lamps_levels_colors_and_refusals() -> Result<(), String> {
    let mut session = Session::new(48000.0, 256)?;
    let mut rpc = JsonRpc::new();
    let seen: Arc<Mutex<Vec<Lamp>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_cb = seen.clone();
    let refuse = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let refuse_cb = refuse.clone();
    session.set_lamp_host(Some(Box::new(move |lamps: &[Lamp]| {
        if refuse_cb.load(Ordering::Relaxed) {
            return Err("Too many lamp changes".into());
        }
        *seen_cb.lock().map_err(|e| e.to_string())? = lamps.to_vec();
        Ok(Lamps { supported: true, sent: 1, unknown: vec!["dec".into()] })
    })));
    let mut ask = |params: &str| call(&mut session, &mut rpc, "panel.lamps", params);
    let last = || seen.lock().map(|l| l.clone()).unwrap_or_default();

    let both = ask(r#"{"set":[{"control":"dec","on":true},{"lamp":55,"on":false}]}"#)?;
    let result = both.member("result");
    assert_eq!(result.and_then(|r| r.member("sent")), Some(&Value::Number("1".into())));
    assert_eq!(result.and_then(|r| r.member("unknown")), Some(&Value::Array(vec![Value::String("dec".into())])), "the host's unknown names are the answer");
    let lamps = last();
    assert!(lamps.len() == 2 && lamps[0].control == "dec" && lamps[0].on && lamps[0].number.is_none() && lamps[1].number == Some(55) && !lamps[1].on, "the lamps reached the host");
    for bad in [r#"{"set":[{"lamp":1024,"on":true}]}"#, r#"{"set":[{"control":"dec","lamp":5,"on":true}]}"#, r#"{"set":[{"control":"dec"}]}"#, r#"{"set":[]}"#] {
        assert_eq!(error_code(&ask(bad)?), Some(-32602), "panel.lamps took {bad}");
    }

    // A level and a color reach the host unchanged, and on/off stays the form it was.
    ask(r#"{"set":[{"control":"dec","level":60}]}"#)?;
    let l = last();
    assert!(l.len() == 1 && l[0].control == "dec" && !l[0].on && l[0].number.is_none() && l[0].level == Some(60) && l[0].color.is_none(), "a lamp level reaches the host unchanged");
    assert!(ask(r#"{"set":[{"lamp":55,"level":7}]}"#)?.member("error").is_none());
    let l = last();
    assert!(l.len() == 1 && l[0].number == Some(55) && !l[0].on && l[0].level == Some(7) && l[0].control.is_empty(), "a lamp number's level reaches the host unchanged");
    ask(r#"{"set":[{"control":"pad:1","color":[12,34,56]}]}"#)?;
    let l = last();
    assert!(l.len() == 1 && l[0].control == "pad:1" && !l[0].on && l[0].level.is_none() && l[0].color == Some([12, 34, 56]), "a control's color reaches the host unchanged");
    ask(r#"{"set":[{"control":"dec","on":true}]}"#)?;
    let l = last();
    assert!(l.len() == 1 && l[0].control == "dec" && l[0].on && l[0].level.is_none() && l[0].color.is_none() && l[0].number.is_none(), "the on/off form is unchanged");
    for bad in [
        r#"{"set":[{"control":"dec","on":true,"level":5}]}"#,
        r#"{"set":[{"control":"dec","level":256}]}"#,
        r#"{"set":[{"control":"dec","level":3.5}]}"#,
        r#"{"set":[{"lamp":55,"color":[1,2,3]}]}"#,
        r#"{"set":[{"control":"pad:1","color":[1,2]}]}"#,
        r#"{"set":[{"control":"pad:1","color":[1,2,300]}]}"#,
        r#"{"set":[{"control":"pad:1","color":["a","b","c"]}]}"#,
    ] {
        assert_eq!(error_code(&ask(bad)?), Some(-32602), "panel.lamps took {bad}");
    }
    refuse.store(true, Ordering::Relaxed);
    assert_eq!(error_code(&ask(r#"{"set":[{"lamp":1,"on":true}]}"#)?), Some(-32005), "a host's refusal is -32005");
    Ok(())
}

/// json_rpc.cpp's sources: a zone limited to one input's notes is silent for the built-in source, a note sent as that input plays
/// it, each source's held keys are listed, an input that is not there is refused, and the release for an input gone still lets go.
#[test]
fn a_zone_limited_to_one_input_plays_its_notes_only() -> Result<(), String> {
    let Ok(plugin) = std::env::var("OSCAIRN_TEST_FIXTURE_V1") else { return Ok(()) };
    let _guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = TempHome::new("sources")?;
    let mut session = Session::new(48000.0, 64)?;
    let mut audio = session.take_audio().ok_or("no audio half")?;
    let mut rpc = JsonRpc::new();
    let synth = session.add("synth", &plugin, "org.kick.test.synth")?;
    session.connect_notes(oscairn_control::session::GRAPH_INPUT, synth)?;
    session.connect_audio(synth, oscairn_control::session::GRAPH_OUTPUT)?;
    session.commit()?;
    let endpoint = MidiEndpoint { kind: EndpointKind::Usb, port: 3, name: "KeyLab 61".into(), source: 3 };
    session.set_midi_inputs(vec![endpoint.clone(), MidiEndpoint { port: 4, name: "Other".into(), source: 4, ..endpoint.clone() }]);
    let wire = session.wires().iter().find(|w| w.from == oscairn_control::session::GRAPH_INPUT && w.to == synth).map(|w| w.id).ok_or("no wire")?;
    session.set_zones(wire, vec![oscairn_control::session::NoteZone { sources: 1 << 3, ..Default::default() }])?; // the KeyLab's notes only
    session.commit()?;
    let mut energy = |session: &mut Session, blocks: usize| -> Result<f64, String> {
        let (mut l, mut r) = (vec![0f32; 64], vec![0f32; 64]);
        let mut e = 0.0;
        for _ in 0..blocks {
            session.service()?;
            assert!(audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], 64), "render");
            e += l.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>();
        }
        Ok(e)
    };
    let held = |session: &Session| session.session_status().held_notes.iter().map(|(s, keys)| format!("{s}:{keys:?}")).collect::<String>();
    energy(&mut session, 4)?;
    call(&mut session, &mut rpc, "notes.send", r#"{"on":true,"key":60,"velocity":0.8}"#)?;
    assert!(energy(&mut session, 40)? <= 1e-9, "A built-in note played a zone limited to the KeyLab");
    assert_eq!(held(&session), "0:[60]", "The built-in source's held key is listed");
    call(&mut session, &mut rpc, "notes.send", r#"{"on":false,"key":60}"#)?;
    call(&mut session, &mut rpc, "notes.send", r#"{"on":true,"key":62,"velocity":0.8,"input":"KeyLab 61"}"#)?;
    assert!(energy(&mut session, 40)? >= 1e-3, "A note sent as the KeyLab missed its zone");
    assert_eq!(held(&session), "3:[62]", "The KeyLab's held key is listed");
    let status = call(&mut session, &mut rpc, "session.status", "{}")?;
    assert!(format!("{status:?}").contains("heldNotes"), "session.status lists heldNotes: {status:?}");
    for bad in [r#"{"on":true,"key":64,"input":"Nope"}"#, r#"{"on":true,"key":64,"input":""}"#, r#"{"on":true,"key":64,"input":3}"#] {
        assert_eq!(error_code(&call(&mut session, &mut rpc, "notes.send", bad)?), Some(-32602), "notes.send took {bad}");
    }
    session.set_midi_inputs(Vec::new()); // the KeyLab unplugged with its key held: the release still reaches the zone
    call(&mut session, &mut rpc, "notes.send", r#"{"on":false,"key":62,"input":"KeyLab 61"}"#)?;
    energy(&mut session, 400)?;
    assert!(held(&session).is_empty(), "A release for an input gone let go: {}", held(&session));
    Ok(())
}
