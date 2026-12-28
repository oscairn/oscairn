//! The UI's connection to the engine's control socket (docs/control-protocol.md): JSON-RPC, one document per line. A
//! thread reads the engine's answers and notifications and hands what the elements need to `on_event`; it ends, with
//! [`Event::Closed`], when the engine closes the socket or exits.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(unix)]
pub use std::os::unix::net::UnixStream;
#[cfg(windows)]
pub use uds_windows::UnixStream;

/// The longest line read: an engine's answer to `params.list` for a large plugin fits; one longer ends the link.
const MAX_LINE: u64 = 2 << 20;
/// Answers still awaited at once: more means the engine stopped answering, and the oldest are forgotten.
const MAX_PENDING: usize = 4096;

/// A parameter as `params.list` gives it, in its plain values.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub id: u32,
    pub name: String,
    pub minimum: f64,
    pub maximum: f64,
    pub stepped: bool,
}

#[derive(Debug, PartialEq)]
pub enum Event {
    /// The node's parameters.
    Params(Vec<Info>),
    /// A parameter's plain value, read or changed.
    Value { id: u32, value: f64 },
    /// The plugin's text for a parameter's value.
    Text { id: u32, text: String },
    /// A channel's latest message to the UI, its numbers.
    Message { channel: String, floats: Vec<f32> },
    /// The engine refused a request.
    Refused { method: String, message: String },
    /// The engine's values may have been missed (`session.resync`): read them again.
    Resync,
    /// The socket closed: the engine exited or let the UI go.
    Closed,
}

enum Asked {
    List,
    Values,
    Text(u32),
    Read,
    Other(&'static str),
}

pub struct Link {
    node: u32,
    writer: Mutex<UnixStream>,
    state: Mutex<(u64, HashMap<u64, Asked>)>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Link {
    /// Connects, asks for the node's parameters and subscribes to their changes; `on_event` runs on the reading thread.
    pub fn open(socket: &Path, node: u32, on_event: impl Fn(Event) + Send + 'static) -> std::io::Result<Arc<Link>> {
        let stream = UnixStream::connect(socket)?;
        let reader = stream.try_clone()?;
        let link = Arc::new(Link { node, writer: Mutex::new(stream), state: Mutex::new((0, HashMap::new())) });
        link.ask(Asked::List, "params.list", json!({"node": node}));
        link.ask(Asked::Other("subscribe"), "subscribe", json!({"topics": ["params.changed"]}));
        let reading = link.clone();
        std::thread::Builder::new().name("oscairn-elements-link".into()).spawn(move || {
            reading.read(reader, &on_event);
            on_event(Event::Closed);
        })?;
        Ok(link)
    }

    fn ask(&self, asked: Asked, method: &str, params: Value) {
        let id = {
            let mut state = lock(&self.state);
            state.0 += 1;
            let id = state.0;
            if state.1.len() >= MAX_PENDING {
                let oldest = *state.1.keys().min().unwrap();
                state.1.remove(&oldest);
            }
            state.1.insert(id, asked);
            id
        };
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string() + "\n";
        // A write to an engine that is gone fails; the reader sees the socket close and ends the link.
        let _ = lock(&self.writer).write_all(line.as_bytes());
    }

    /// Reads the plain values of `ids`.
    pub fn get(&self, ids: &[u32]) {
        if !ids.is_empty() {
            let values: Vec<Value> = ids.iter().map(|id| json!({"node": self.node, "param": id})).collect();
            self.ask(Asked::Values, "params.get", json!({"values": values}));
        }
    }

    pub fn set(&self, id: u32, value: f64) {
        self.ask(Asked::Values, "params.set", json!({"values": [{"node": self.node, "param": id, "value": value}]}));
    }

    /// Begins or ends a gesture: the person holds the parameter between the two.
    pub fn gesture(&self, id: u32, begin: bool) {
        self.ask(Asked::Other("params.gesture"), "params.gesture", json!({"node": self.node, "param": id, "begin": begin}));
    }

    /// Asks the plugin's text for `value`.
    pub fn text(&self, id: u32, value: f64) {
        self.ask(Asked::Text(id), "params.text", json!({"node": self.node, "param": id, "value": value}));
    }

    /// Reads the channels' messages to the UI.
    pub fn read_channels(&self, channels: &[&str]) {
        if !channels.is_empty() {
            self.ask(Asked::Read, "ui.read", json!({"node": self.node, "channels": channels}));
        }
    }

    /// Sends a message of numbers to the plugin on `channel`.
    pub fn send(&self, channel: &str, floats: &[f32]) {
        self.ask(Asked::Other("ui.send"), "ui.send", json!({"node": self.node, "channel": channel, "floats": floats}));
    }

    /// Closes the socket: the reading thread ends, and the engine ends the gestures this connection began.
    pub fn close(&self) {
        let _ = lock(&self.writer).shutdown(std::net::Shutdown::Both);
    }

    fn read(&self, stream: UnixStream, on_event: &impl Fn(Event)) {
        let mut reader = BufReader::new(stream);
        loop {
            let mut line = Vec::new();
            match reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) if line.last() != Some(&b'\n') => return, // longer than MAX_LINE, or cut by the engine's exit
                Ok(_) => {}
            }
            let Ok(message) = serde_json::from_slice::<Value>(&line) else { continue };
            for event in self.events(&message) {
                on_event(event);
            }
        }
    }

    /// What one document from the engine says.
    fn events(&self, m: &Value) -> Vec<Event> {
        match m.get("method").and_then(Value::as_str) {
            Some("params.changed") => {
                let changes = m["params"]["changes"].as_array().map_or(&[][..], Vec::as_slice);
                return changes.iter().filter(|c| c["node"].as_u64() == Some(self.node.into()) && c["kind"] == "value").filter_map(value).collect();
            }
            Some("session.resync") => return vec![Event::Resync],
            Some(_) => return Vec::new(),
            None => {}
        }
        let Some(asked) = m.get("id").and_then(Value::as_u64).and_then(|id| lock(&self.state).1.remove(&id)) else { return Vec::new() };
        if let Some(error) = m.get("error") {
            let method = match asked {
                Asked::List => "params.list",
                Asked::Values => "params.get",
                Asked::Text(_) => "params.text",
                Asked::Read => "ui.read",
                Asked::Other(method) => method,
            };
            return vec![Event::Refused { method: method.into(), message: error["message"].as_str().unwrap_or_default().into() }];
        }
        let result = &m["result"];
        match asked {
            Asked::List => vec![Event::Params(result["parameters"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(info).collect())],
            Asked::Values => result["values"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(value).collect(),
            Asked::Text(id) => result["text"].as_str().map(|t| Event::Text { id, text: t.into() }).into_iter().collect(),
            Asked::Read => result["channels"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .filter_map(|c| {
                    let last = c["messages"].as_array()?.last()?.as_array()?;
                    Some(Event::Message { channel: c["name"].as_str()?.into(), floats: last.iter().filter_map(Value::as_f64).map(|v| v as f32).collect() })
                })
                .collect(),
            Asked::Other(_) => Vec::new(),
        }
    }
}

fn value(v: &Value) -> Option<Event> {
    let value = v["value"].as_f64().filter(|x| x.is_finite())?;
    Some(Event::Value { id: u32::try_from(v["param"].as_u64()?).ok()?, value })
}

fn info(v: &Value) -> Option<Info> {
    let (minimum, maximum) = (v["minimum"].as_f64()?, v["maximum"].as_f64()?);
    (minimum.is_finite() && maximum.is_finite() && minimum <= maximum).then_some(())?;
    let name: String = v["name"].as_str().unwrap_or_default().chars().take(256).collect();
    Some(Info { id: u32::try_from(v["id"].as_u64()?).ok()?, name, minimum, maximum, stepped: v["stepped"].as_bool().unwrap_or(false) })
}

/// A plain value as the elements read it: 0 at the minimum, 1 at the maximum.
pub fn normalized(p: &Info, plain: f64) -> f32 {
    if p.maximum > p.minimum {
        ((plain - p.minimum) / (p.maximum - p.minimum)).clamp(0., 1.) as f32
    } else {
        0.
    }
}

/// The plain value of a normalized one, a whole number for a stepped parameter.
pub fn plain(p: &Info, normalized: f32) -> f64 {
    let v = p.minimum + f64::from(normalized.clamp(0., 1.)) * (p.maximum - p.minimum);
    if p.stepped {
        v.round().clamp(p.minimum, p.maximum)
    } else {
        v
    }
}

/// A stepped parameter's number of steps (one less than its values); 0 for a continuous one, or one with too many to step.
pub fn steps(p: &Info) -> i32 {
    let n = (p.maximum - p.minimum).round();
    if p.stepped && (1. ..=4096.).contains(&n) {
        n as i32
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gain() -> Info {
        Info { id: 1, name: "Gain".into(), minimum: -60., maximum: 12., stepped: false }
    }

    #[test]
    fn normalized_and_plain_meet() {
        let g = gain();
        assert_eq!(normalized(&g, -6.), 0.75);
        assert_eq!(normalized(&g, 40.), 1.);
        assert_eq!(plain(&g, 0.5), -24.);
        assert_eq!(plain(&g, 2.), 12.);
        let mode = Info { id: 2, name: "Mode".into(), minimum: 0., maximum: 3., stepped: true };
        assert_eq!((plain(&mode, 0.4), steps(&mode), steps(&g)), (1., 3, 0));
        let flat = Info { maximum: -60., ..g };
        assert_eq!(normalized(&flat, -60.), 0.);
    }

    #[test]
    fn hostile_parameters_are_passed_over() {
        let p = |v: Value| info(&v);
        assert!(p(json!({"id": 1, "minimum": 1, "maximum": 0})).is_none());
        assert!(p(json!({"id": 5_000_000_000u64, "minimum": 0, "maximum": 1})).is_none());
        assert!(p(json!({"id": 1, "minimum": "0", "maximum": 1})).is_none());
        assert_eq!(p(json!({"id": 1, "name": "x".repeat(1000), "minimum": 0, "maximum": 1})).unwrap().name.len(), 256);
        assert!(value(&json!({"param": 1, "value": "1"})).is_none());
    }
}
