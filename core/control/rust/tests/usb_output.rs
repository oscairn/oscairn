// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! `settings.usbOutput` (#435): which pair of the graph's outputs goes to a computer over USB, kept in the engine's data folder
//! for the next engine. Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};

fn call(s: &mut Session, method: &str, params: &str) -> Res<Value> {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    let raw = JsonRpc::new().dispatch(s, req.as_bytes()).ok_or("no response")?;
    json::parse(raw.as_bytes()).ok_or_else(|| format!("invalid json: {raw}"))
}

fn field(v: &Value, name: &str) -> Option<String> {
    match v.member("result").and_then(|r| r.member(name)) {
        Some(Value::Number(n)) => Some(n.clone()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

#[test]
fn the_usb_output_is_a_channel_of_the_graph_saved_for_the_next_engine() -> Res {
    let home = Home::new("usb-output")?;
    let mut s = session(FRAMES)?;
    let channels = s.output_channels();
    assert!(channels >= 2, "the test session has a stereo output");
    let asked = call(&mut s, "settings.usbOutput", "{}")?;
    assert_eq!(field(&asked, "channel").as_deref(), Some("0"), "the main pair by default");
    assert_eq!(field(&asked, "channels"), Some(channels.to_string()));
    assert_eq!(field(&asked, "available").as_deref(), Some("false"), "no host said it sends");
    s.set_usb_output_present(true);
    assert_eq!(field(&call(&mut s, "settings.usbOutput", "{}")?, "available").as_deref(), Some("true"));
    assert_eq!(field(&call(&mut s, "settings.usbOutput", r#"{"channel":1}"#)?, "channel").as_deref(), Some("1"));
    let beyond = format!(r#"{{"channel":{channels}}}"#);
    for bad in [beyond.as_str(), r#"{"channel":-1}"#, r#"{"channel":0.5}"#, r#"{"channel":"main"}"#, r#"{"channel":0,"more":1}"#] {
        let answer = call(&mut s, "settings.usbOutput", bad)?;
        assert!(answer.member("error").is_some(), "{bad} is refused");
    }
    assert_eq!(s.usb_output(), 1, "a refusal changes nothing");
    assert_eq!(session(FRAMES)?.usb_output(), 1, "a new engine reads the saved channel");
    for (kept, read) in [("0\n", 0), ("3\n", 3), ("99999\n", 0), ("nonsense", 0)] {
        std::fs::write(home.path("home/usb-output-channel"), kept).map_err(|e| e.to_string())?;
        assert_eq!(session(FRAMES)?.usb_output(), read, "{kept:?}");
    }
    Ok(())
}
