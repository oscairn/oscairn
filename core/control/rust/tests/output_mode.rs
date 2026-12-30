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
