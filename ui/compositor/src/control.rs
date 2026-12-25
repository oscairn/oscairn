// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the compositor and oscairn-ui say to each other, over a pair of datagram sockets only the two hold
//! (OSCAIRN_COMPOSITOR_FD), one JSON object a message. The UI's side is ui/src/compositor.rs.
//!
//! From the UI: `{"bar": 48}` its top bar's height in pixels, `{"fps": 30}` the profile's frame rate (0: the display's),
//! `{"front": 3}` the app surface to show (0: the UI alone), `{"key": "up"}` a panel control for the app in front.
//! To the UI, whenever it changes: `{"front": 3, "apps": [{"id": 3, "title": "Stepper", "pid": 812}]}`;
//! `pid` is the process that made the window's connection, as the kernel says (0: unknown), never the app's own word.

use serde_json::{json, Value};

/// What the UI asks. A message may hold several.
#[derive(Debug, Default, PartialEq)]
pub struct Asked {
    pub bar: Option<i32>,
    pub fps: Option<u32>,
    pub front: Option<u32>,
    /// A key's evdev code.
    pub key: Option<u32>,
}

/// The keys the panel's navigation is given to an app as, by name, with their evdev codes.
const KEYS: [(&str, u32); 10] =
    [("up", 103), ("down", 108), ("left", 105), ("right", 106), ("page-prev", 104), ("page-next", 109), ("first", 102), ("last", 107), ("ok", 28), ("reset", 14)];

/// Reads a message; what it does not know, or is out of range, is left out.
pub fn read(message: &[u8]) -> Asked {
    let v: Value = serde_json::from_slice(message).unwrap_or(Value::Null);
    let number = |name: &str, most: u64| v[name].as_u64().filter(|&n| n <= most);
    Asked {
        bar: number("bar", 4096).map(|n| n as i32),
        fps: number("fps", 1000).map(|n| n as u32),
        front: number("front", u32::MAX as u64).map(|n| n as u32),
        key: v["key"].as_str().and_then(|k| KEYS.iter().find(|(name, _)| *name == k)).map(|(_, code)| *code),
    }
}

pub fn apps(front: u32, apps: &[(u32, String, i32)]) -> Vec<u8> {
    let list: Vec<Value> = apps.iter().map(|(id, title, pid)| json!({"id": id, "title": title, "pid": pid})).collect();
    json!({"front": front, "apps": list}).to_string().into_bytes()
}

/// An app's title as it is shown: one short line, whatever it sent.
pub fn title(text: &str) -> String {
    let line: String = text.chars().filter(|c| !c.is_control()).take(60).collect();
    let line = line.trim();
    if line.is_empty() { "App".into() } else { line.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_uis_messages() {
        assert_eq!(read(br#"{"bar":48,"fps":30}"#), Asked { bar: Some(48), fps: Some(30), ..Asked::default() });
        assert_eq!(read(br#"{"front":0}"#).front, Some(0));
        assert_eq!(read(br#"{"key":"ok"}"#).key, Some(28));
    }

    #[test]
    fn a_message_that_makes_no_sense_asks_nothing() {
        for m in [&b""[..], b"\xff\xfe", b"[]", b"7", br#"{"bar":-1}"#, br#"{"bar":99999999999}"#, br#"{"front":"x"}"#, br#"{"key":"rm"}"#, br#"{"fps":1.5}"#] {
            assert_eq!(read(m), Asked::default(), "{}", String::from_utf8_lossy(m));
        }
    }

    #[test]
    fn a_title_is_one_short_line() {
        assert_eq!(title("Step\nper\u{7}"), "Stepper");
        assert_eq!(title(&"x".repeat(9999)).len(), 60);
        assert_eq!(title(" \n "), "App");
        let told: Value = serde_json::from_slice(&apps(2, &[(2, "a\"b".into(), 812)])).unwrap();
        assert_eq!(told, json!({"front": 2, "apps": [{"id": 2, "title": "a\"b", "pid": 812}]}));
    }
}
