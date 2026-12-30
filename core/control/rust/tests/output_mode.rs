// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! `audio.outputMode` (#1013): global Main Out folding mode (`stereo`, `mono-sum`, `left-only`),
//! persisted as JSON in the engine's data folder (`output-mode.json`), applied atomically to the
//! audio graph, and broadcast via `status` notifications.
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::session::OutputMode;
use oscairn_control::{JsonRpc, Session};

fn call(s: &mut Session, rpc: &mut JsonRpc, method: &str, params: &str) -> Res<Value> {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    let raw = rpc.dispatch(s, req.as_bytes()).ok_or("no response")?;
    json::parse(raw.as_bytes()).ok_or_else(|| format!("invalid json: {raw}"))
}

fn str_field(v: &Value, name: &str) -> Option<String> {
    match v.member("result").and_then(|r| r.member(name)) {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

#[test]
fn output_mode_rpc_persists_validates_and_broadcasts_status() -> Res {
    let home = Home::new("output-mode")?;
    let mut s = session(FRAMES)?;
    let mut rpc = JsonRpc::new();

    // Default is stereo.
    assert_eq!(s.output_mode(), OutputMode::Stereo);
    assert_eq!(str_field(&call(&mut s, &mut rpc, "audio.outputMode", "{}")?, "mode").as_deref(), Some("stereo"));
    assert_eq!(str_field(&call(&mut s, &mut rpc, "session.status", "{}")?, "outputMode").as_deref(), Some("stereo"));

    // Subscribe to status so we verify change broadcasts.
    let sub = call(&mut s, &mut rpc, "subscribe", r#"{"topics":["status"]}"#)?;
    assert!(sub.member("error").is_none());
    let initial = rpc.notifications(&mut s, 1_000_000_000);
    assert!(initial.iter().any(|n| n.contains(r#""outputMode":"stereo""#)), "initial status: {initial:?}");

    // Set to mono-sum.
    let set = call(&mut s, &mut rpc, "audio.outputMode", r#"{"mode":"mono-sum"}"#)?;
    assert_eq!(str_field(&set, "mode").as_deref(), Some("mono-sum"));
    assert_eq!(s.output_mode(), OutputMode::MonoSum);
    let notes = rpc.notifications(&mut s, 2_000_000_000);
    assert!(notes.iter().any(|n| n.contains(r#""method":"status""#) && n.contains(r#""outputMode":"mono-sum""#)), "status broadcast: {notes:?}");

    // Set to left-only.
    let set = call(&mut s, &mut rpc, "audio.outputMode", r#"{"mode":"left-only"}"#)?;
    assert_eq!(str_field(&set, "mode").as_deref(), Some("left-only"));
    assert_eq!(s.output_mode(), OutputMode::LeftOnly);

    // Invalid inputs are refused and leave the current mode untouched.
    for bad in [r#"{"mode":"mono"}"#, r#"{"mode":""}"#, r#"{"mode":1}"#, r#"{"mode":"stereo","extra":true}"#] {
        let answer = call(&mut s, &mut rpc, "audio.outputMode", bad)?;
        assert!(answer.member("error").is_some(), "{bad} should be refused");
    }
    assert_eq!(s.output_mode(), OutputMode::LeftOnly, "a refusal changes nothing");

    // Persistence across restart: a fresh Session loads output-mode.json.
    let persisted = std::fs::read_to_string(home.path("home/output-mode.json")).map_err(|e| e.to_string())?;
    assert!(persisted.contains(r#""mode":"left-only""#), "saved JSON: {persisted}");
    assert_eq!(session(FRAMES)?.output_mode(), OutputMode::LeftOnly, "a new engine reads the saved mode");

    // Hostile / corrupt settings JSON safely falls back to Stereo.
    for (kept, expected) in [
        (r#"{"mode":"mono-sum"}"#, OutputMode::MonoSum),
        (r#"{"mode":"stereo"}"#, OutputMode::Stereo),
        (r#"{"mode":"bogus"}"#, OutputMode::Stereo),
        ("not json at all", OutputMode::Stereo),
        ("", OutputMode::Stereo),
    ] {
        std::fs::write(home.path("home/output-mode.json"), kept).map_err(|e| e.to_string())?;
        assert_eq!(session(FRAMES)?.output_mode(), expected, "{kept:?}");
    }
    Ok(())
}

/// Direct-to-Main App audio AND graph Main Out are both folded under MonoSum and LeftOnly
/// on a stereo (2-ch) output without double-attenuating the graph's Main Out (#1013).
#[test]
fn direct_to_main_app_audio_folds_with_graph_main_out_without_double_attenuation() -> Res {
    let _home = Home::new("output-mode-direct-app")?;
    let mut s = Session::with_layout(
        48000.0,
        FRAMES as u32,
        vec![oscairn_engine_core::graph::Port { id: 0, channels: 2 }],
        vec![oscairn_engine_core::graph::Port { id: 0, channels: 2 }],
    )?;
    let mut rpc = JsonRpc::new();

    // Wire hardware input (L=0.4, R=0.0) directly to Main Out through the graph.
    let g = call(&mut s, &mut rpc, "graph.get", "{}")?;
    let input_node = match g.member("result").and_then(|r| r.member("input")) {
        Some(Value::Number(n)) => n.parse::<u32>().map_err(|e| e.to_string())?,
        _ => return Err("missing input node".into()),
    };
    let output_node = match g.member("result").and_then(|r| r.member("output")) {
        Some(Value::Number(n)) => n.parse::<u32>().map_err(|e| e.to_string())?,
        _ => return Err("missing output node".into()),
    };
    call(
        &mut s,
        &mut rpc,
        "graph.connect",
        &format!(r#"{{"kind":"audio","from":{input_node},"to":{output_node},"fromPort":0,"fromChannel":0,"toPort":0,"toChannel":0,"channels":2,"gain":1.0}}"#),
    )?;
    call(&mut s, &mut rpc, "graph.commit", "{}")?;

    // Register an unrouted stereo App audio port (direct-to-Main: L=0.0, R=0.6).
    let info = s.register_app_audio("DirectApp", 2, 2048)?;
    let ring = oscairn_control::app_audio::AppAudioRing::open(&info.shm_path)?;
    let mut interleaved = Vec::with_capacity(FRAMES * 8 * 2);
    for _ in 0..(FRAMES * 8) {
        interleaved.push(0.0f32); // L
        interleaved.push(0.6f32); // R
    }
    assert_eq!(ring.write_interleaved(&interleaved), FRAMES * 8);

    let mut audio = s.take_audio().ok_or("no audio half")?;
    let in_l = vec![0.4f32; FRAMES];
    let in_r = vec![0.0f32; FRAMES];
    let ins = [in_l.as_ptr(), in_r.as_ptr()];
    let mut run = |mode: OutputMode, s: &mut Session| -> Res<(f32, f32)> {
        s.set_output_mode(mode)?;
        let mut out_l = vec![0.0f32; FRAMES];
        let mut out_r = vec![0.0f32; FRAMES];
        let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        assert!(audio.process_with(&ins, &outs, FRAMES as u32, &[], &[], &[]));
        Ok((out_l[FRAMES - 1], out_r[FRAMES - 1]))
    };

    // Stereo: graph Main Out (0.4, 0.0) + direct App (0.0, 0.6) = (0.4, 0.6).
    let (l, r) = run(OutputMode::Stereo, &mut s)?;
    assert!((l - 0.4).abs() < 1e-5 && (r - 0.6).abs() < 1e-5, "Stereo: L={l} R={r}");

    // MonoSum: graph folds (0.4, 0.0) -> (0.2, 0.2), then direct App adds (0.0, 0.6) -> (0.2, 0.8),
    // then post-direct fold gives 0.5*(0.2+0.8) = 0.5 on both L and R — exact 0.5*((0.4+0.0)+(0.0+0.6)),
    // with ZERO double-attenuation of the graph Main Out!
    let (l, r) = run(OutputMode::MonoSum, &mut s)?;
    assert!((l - 0.5).abs() < 1e-5 && (r - 0.5).abs() < 1e-5, "MonoSum: L={l} R={r}");

    // LeftOnly: graph folds (0.4, 0.0) -> (0.4, 0.4), direct App adds (0.0, 0.6) -> (0.4, 1.0),
    // post-direct fold mirrors L -> (0.4, 0.4).
    let (l, r) = run(OutputMode::LeftOnly, &mut s)?;
    assert!((l - 0.4).abs() < 1e-5 && (r - 0.4).abs() < 1e-5, "LeftOnly: L={l} R={r}");
    Ok(())
}
