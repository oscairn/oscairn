// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! `settings.usbLevel` (#436): the level of the computer's USB audio on its direct path, kept in the engine's data folder for
//! the next engine. Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};

fn call(s: &mut Session, method: &str, params: &str) -> Res<Value> {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    let raw = JsonRpc::new().dispatch(s, req.as_bytes()).ok_or("no response")?;
    json::parse(raw.as_bytes()).ok_or_else(|| format!("invalid json: {raw}"))
}

fn level(v: &Value) -> Option<f64> {
    match v.member("result").and_then(|r| r.member("level")) {
        Some(Value::Number(n)) => n.parse().ok(),
        _ => None,
    }
}

#[test]
fn the_usb_level_is_saved_for_the_next_engine_and_held_to_0_to_1() -> Res {
    let home = Home::new("usb-level")?;
    let mut s = session(FRAMES)?;
    assert_eq!(level(&call(&mut s, "settings.usbLevel", "{}")?), Some(1.0), "whole by default");
    assert_eq!(level(&call(&mut s, "settings.usbLevel", r#"{"level":0.25}"#)?), Some(0.25));
    for bad in [r#"{"level":1.5}"#, r#"{"level":-0.1}"#, r#"{"level":"half"}"#, r#"{"level":0.5,"more":1}"#] {
        let answer = call(&mut s, "settings.usbLevel", bad)?;
        assert!(answer.member("error").is_some(), "{bad} is refused");
    }
    assert_eq!(s.usb_level(), 0.25, "a refusal changes nothing");
    assert_eq!(session(FRAMES)?.usb_level(), 0.25, "a new engine reads the saved level");
    for (kept, read) in [("0\n", 0.0), ("7\n", 1.0), ("nonsense", 1.0)] {
        std::fs::write(home.path("home/usb-level"), kept).map_err(|e| e.to_string())?;
        assert_eq!(session(FRAMES)?.usb_level(), read, "{kept:?}");
    }
    Ok(())
}
