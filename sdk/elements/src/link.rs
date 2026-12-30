//! The UI's connection to the engine's control socket (docs/control-protocol.md): JSON-RPC, one document per line. A
//! thread reads the engine's answers and notifications and hands what the elements need to `on_event`; it ends, with
//! [`Event::Closed`], when the engine closes the socket or exits. Or, inside a plugin exported to another host, the
//! Rust SDK's line wire over standard input and output ([`Link::lines`]; the SDK's `gui::Module` documents it).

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

/// A note event from `oscairn.performance` (`ui.performance`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerformanceNote {
    pub key: u8,
    pub on: bool,
    pub velocity: u8,
    pub channel: Option<u8>,
    pub source: u8,
}

/// Wheel values from `oscairn.performance` (`pitchBend` 0..=16383, `modWheel` 0..=127).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wheels {
    pub pitch_bend: Option<u16>,
    pub mod_wheel: Option<u8>,
}

/// Pedal values from `oscairn.performance` (each 0..=127).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pedals {
    pub sustain: Option<u8>,
    pub sostenuto: Option<u8>,
    pub soft: Option<u8>,
    pub expression: Option<u8>,
    pub foot: Option<u8>,
}

/// Transport state from `oscairn.performance`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transport {
    pub playing: bool,
    pub tempo: f64,
    pub beat: f64,
}

/// One read of `oscairn.performance` (`ui.performance`), carrying only the kinds requested.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PerformanceUpdate {
    pub cursor: Option<u64>,
    pub notes: Vec<PerformanceNote>,
    pub dropped: u64,
    pub held: Option<Vec<u8>>,
    pub wheels: Option<Wheels>,
    pub pedals: Option<Pedals>,
    pub controls: Option<Vec<(u32, f64)>>,
    pub transport: Option<Transport>,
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
    /// Read-only performance input for the node's part (`ui.performance`).
    Performance(PerformanceUpdate),
    /// The host's suggested title for a floating window (SDK line wire).
    Title(String),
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
    Performance,
    Other(&'static str),
}

pub struct Link {
    node: u32,
    /// The SDK's line wire, not the engine's JSON-RPC.
    lines: bool,
    writer: Mutex<Box<dyn Write + Send>>,
    /// The engine's socket, to close.
    socket: Option<UnixStream>,
    state: Mutex<(u64, HashMap<u64, Asked>)>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Link {
    /// Connects, asks for the node's parameters and subscribes to their changes; `on_event` runs on the reading thread.
    pub fn open(socket: &Path, node: u32, on_event: impl Fn(Event) + Send + 'static) -> std::io::Result<Arc<Link>> {
        let stream = UnixStream::connect(socket)?;
        let (reader, closer) = (stream.try_clone()?, stream.try_clone()?);
        let link = Arc::new(Link { node, lines: false, writer: Mutex::new(Box::new(stream)), socket: Some(closer), state: Mutex::new((0, HashMap::new())) });
        link.ask(Asked::List, "params.list", json!({"node": node}));
        link.ask(Asked::Other("subscribe"), "subscribe", json!({"topics": ["params.changed"]}));
        let reading = link.clone();
        std::thread::Builder::new().name("oscairn-elements-link".into()).spawn(move || {
            reading.read(reader, &on_event);
            on_event(Event::Closed);
        })?;
        Ok(link)
    }

    /// Over the SDK's line wire: asks for the plugin's parameters from `output` and reads `input` on a thread, which
    /// ends with [`Event::Closed`] when `input` does. A plugin's editor runs the module with `--stdio`: [`Link::stdio`].
    pub fn lines(
        input: impl Read + Send + 'static,
        output: impl Write + Send + 'static,
        on_event: impl Fn(Event) + Send + 'static,
    ) -> std::io::Result<Arc<Link>> {
        let link = Arc::new(Link { node: 0, lines: true, writer: Mutex::new(Box::new(output)), socket: None, state: Mutex::new((0, HashMap::new())) });
        link.say("list".into());
        std::thread::Builder::new().name("oscairn-elements-link".into()).spawn(move || {
            read_lines(input, &on_event);
            on_event(Event::Closed);
        })?;
        Ok(link)
    }

    /// [`Link::lines`] over this program's standard input and output.
    pub fn stdio(on_event: impl Fn(Event) + Send + 'static) -> std::io::Result<Arc<Link>> {
        Link::lines(std::io::stdin(), std::io::stdout(), on_event)
    }

    /// Writes one line of the SDK's wire.
    fn say(&self, line: String) {
        // A plugin that is gone closes the input too, which ends the link.
        let mut w = lock(&self.writer);
        let _ = w.write_all((line + "\n").as_bytes()).and_then(|()| w.flush());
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
        if self.lines {
            if !ids.is_empty() {
                self.say(ids.iter().fold("get".to_string(), |line, id| format!("{line} {id}")));
            }
        } else if !ids.is_empty() {
            let values: Vec<Value> = ids.iter().map(|id| json!({"node": self.node, "param": id})).collect();
            self.ask(Asked::Values, "params.get", json!({"values": values}));
        }
    }

    pub fn set(&self, id: u32, value: f64) {
        if self.lines {
            return self.say(format!("set {id} {value}"));
        }
        self.ask(Asked::Values, "params.set", json!({"values": [{"node": self.node, "param": id, "value": value}]}));
    }

    /// Begins or ends a gesture: the person holds the parameter between the two.
    pub fn gesture(&self, id: u32, begin: bool) {
        if self.lines {
            return self.say(format!("gesture {id} {}", u8::from(begin)));
        }
        self.ask(Asked::Other("params.gesture"), "params.gesture", json!({"node": self.node, "param": id, "begin": begin}));
    }

    /// Asks the plugin's text for `value`.
    pub fn text(&self, id: u32, value: f64) {
        if self.lines {
            return self.say(format!("text {id} {value}"));
        }
        self.ask(Asked::Text(id), "params.text", json!({"node": self.node, "param": id, "value": value}));
    }

    /// Reads the channels' messages to the UI.
    pub fn read_channels(&self, channels: &[&str]) {
        // shortcut: the SDK's wire has no UI channels yet, so a module's meters rest at 0 in another host; upgrade when
        // gui::Module carries Plugin::UI_CHANNELS.
        if !channels.is_empty() && !self.lines {
            self.ask(Asked::Read, "ui.read", json!({"node": self.node, "channels": channels}));
        }
    }

    /// Sends a message of numbers to the plugin on `channel`.
    pub fn send(&self, channel: &str, floats: &[f32]) {
        if self.lines {
            return;
        }
        self.ask(Asked::Other("ui.send"), "ui.send", json!({"node": self.node, "channel": channel, "floats": floats}));
    }

    /// Reads read-only performance input (`ui.performance`, RFC 0048 step 7a) for `inputs`, since `since` when given.
    pub fn read_performance(&self, inputs: &[&str], since: Option<u64>) {
        if inputs.is_empty() {
            return;
        }
        if self.lines {
            self.say("performance".into());
            return;
        }
        let mut params = json!({"node": self.node, "inputs": inputs});
        if let Some(cursor) = since {
            params["since"] = json!(cursor);
        }
        self.ask(Asked::Performance, "ui.performance", params);
    }

    /// Closes the socket: the reading thread ends, and the engine ends the gestures this connection began.
    pub fn close(&self) {
        if let Some(socket) = &self.socket {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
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
                Asked::Performance => "ui.performance",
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
            Asked::Performance => vec![Event::Performance(parse_performance(result))],
            Asked::Other(_) => Vec::new(),
        }
    }
}

fn value(v: &Value) -> Option<Event> {
    let value = v["value"].as_f64().filter(|x| x.is_finite())?;
    Some(Event::Value { id: u32::try_from(v["param"].as_u64()?).ok()?, value })
}

fn info(v: &Value) -> Option<Info> {
    let id = u32::try_from(v["id"].as_u64()?).ok()?;
    checked(id, v["name"].as_str().unwrap_or_default(), v["minimum"].as_f64()?, v["maximum"].as_f64()?, v["stepped"].as_bool().unwrap_or(false))
}

/// A parameter whose range is finite and in order, its name cut to 256 characters.
fn checked(id: u32, name: &str, minimum: f64, maximum: f64, stepped: bool) -> Option<Info> {
    (minimum.is_finite() && maximum.is_finite() && minimum <= maximum).then_some(())?;
    Some(Info { id, name: name.chars().take(256).collect(), minimum, maximum, stepped })
}

/// Reads the SDK's lines until `input` ends or a line is longer than [`MAX_LINE`]: `param <id> <min> <max> <0|1>
/// <name>` lines then `end` give the parameters, `value <id> <value>` a value, `text <id> <text>` its text, and
/// `title <text>` a suggested window title; other lines are passed over.
fn read_lines(input: impl Read, on_event: &impl Fn(Event)) {
    let mut reader = BufReader::new(input);
    let mut list = Vec::new();
    loop {
        let mut line = Vec::new();
        match reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) if line.last() != Some(&b'\n') => return,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end_matches(['\r', '\n']);
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let event = match word {
            "param" => {
                let mut w = rest.splitn(5, ' ');
                let mut next = || w.next().unwrap_or_default();
                let (id, min, max, stepped) = (next().parse::<u32>(), next().parse::<f64>(), next().parse::<f64>(), next());
                let info = match (id, min, max, stepped) {
                    (Ok(id), Ok(min), Ok(max), "0" | "1") => checked(id, next(), min, max, stepped == "1"),
                    _ => None,
                };
                if let Some(info) = info.filter(|_| list.len() < MAX_PENDING) {
                    list.push(info);
                }
                None
            }
            "end" => Some(Event::Params(std::mem::take(&mut list))),
            "value" => rest.split_once(' ').and_then(|(id, v)| {
                let value = v.parse::<f64>().ok().filter(|v| v.is_finite())?;
                Some(Event::Value { id: id.parse().ok()?, value })
            }),
            "text" => {
                let (id, text) = rest.split_once(' ').unwrap_or((rest, ""));
                id.parse().ok().map(|id| Event::Text { id, text: text.into() })
            }
            "perf" => parse_perf_line(rest).map(Event::Performance),
            "title" => Some(Event::Title(rest.chars().take(256).collect())),
            _ => None,
        };
        if let Some(event) = event {
            on_event(event);
        }
    }
}

/// Parses a `ui.performance` JSON result, clamping or ignoring any hostile or out-of-range fields.
fn parse_performance(v: &Value) -> PerformanceUpdate {
    let u7 = |x: &Value| x.as_u64().filter(|&n| n < 128).map(|n| n as u8);
    let u14 = |x: &Value| x.as_u64().filter(|&n| n <= 16383).map(|n| n as u16);
    let cursor = v.get("cursor").and_then(Value::as_u64);
    let dropped = v.get("dropped").and_then(Value::as_u64).unwrap_or(0);
    let notes = v
        .get("notes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .take(256)
                .filter_map(|n| {
                    let key = u7(n.get("key")?)?;
                    let on = n.get("on")?.as_bool()?;
                    let velocity = u7(n.get("velocity")?).unwrap_or(0);
                    let channel = n.get("channel").and_then(Value::as_u64).filter(|&c| c < 16).map(|c| c as u8);
                    let source = n.get("source").and_then(Value::as_u64).and_then(|s| u8::try_from(s).ok()).unwrap_or(0);
                    Some(PerformanceNote { key, on, velocity, channel, source })
                })
                .collect()
        })
        .unwrap_or_default();
    let held = v
        .get("held")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().take(128).filter_map(u7).collect());
    let wheels = v.get("wheels").and_then(Value::as_object).map(|o| Wheels {
        pitch_bend: o.get("pitchBend").and_then(u14),
        mod_wheel: o.get("modWheel").and_then(u7),
    });
    let pedals = v.get("pedals").and_then(Value::as_object).map(|o| Pedals {
        sustain: o.get("sustain").and_then(u7),
        sostenuto: o.get("sostenuto").and_then(u7),
        soft: o.get("soft").and_then(u7),
        expression: o.get("expression").and_then(u7),
        foot: o.get("foot").and_then(u7),
    });
    let controls = v.get("controls").and_then(Value::as_array).map(|arr| {
        arr.iter()
            .take(64)
            .filter_map(|c| {
                let id = u32::try_from(c.get("control")?.as_u64()?).ok()?;
                let val = c.get("value")?.as_f64().filter(|x| x.is_finite())?;
                Some((id, val))
            })
            .collect()
    });
    let transport = v.get("transport").and_then(Value::as_object).and_then(|o| {
        let playing = o.get("playing")?.as_bool()?;
        let tempo = o.get("tempo").and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.).unwrap_or(120.);
        let beat = o.get("beat").and_then(Value::as_f64).filter(|x| x.is_finite()).unwrap_or(0.);
        Some(Transport { playing, tempo, beat })
    });
    PerformanceUpdate { cursor, notes, dropped, held, wheels, pedals, controls, transport }
}

/// Parses a `perf` line from the SDK's `--stdio` line wire:
/// `perf <held_lo> <held_hi> <bend> <mod> <sustain> <sostenuto> <soft> <expr> <foot> <playing> <tempo> <beat> <last_key> <last_vel> <last_on>`
fn parse_perf_line(rest: &str) -> Option<PerformanceUpdate> {
    let mut w = rest.split_ascii_whitespace();
    let held_lo: u64 = w.next()?.parse().ok()?;
    let held_hi: u64 = w.next()?.parse().ok()?;
    let bend: i32 = w.next()?.parse().ok()?;
    let mod_w: i32 = w.next()?.parse().ok()?;
    let sustain: i32 = w.next()?.parse().ok()?;
    let sostenuto: i32 = w.next()?.parse().ok()?;
    let soft: i32 = w.next()?.parse().ok()?;
    let expr: i32 = w.next()?.parse().ok()?;
    let foot: i32 = w.next()?.parse().ok()?;
    let playing = match w.next()? {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    let tempo: f64 = w.next()?.parse().ok().filter(|v: &f64| v.is_finite() && *v > 0.)?;
    let beat: f64 = w.next()?.parse().ok().filter(|v: &f64| v.is_finite())?;
    let last_key: i32 = w.next()?.parse().ok()?;
    let last_vel: u8 = w.next()?.parse().ok().filter(|&v| v < 128)?;
    let last_on = match w.next()? {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    let mut held = Vec::new();
    for k in 0..64u8 {
        if held_lo >> k & 1 != 0 {
            held.push(k);
        }
    }
    for k in 0..64u8 {
        if held_hi >> k & 1 != 0 {
            held.push(64 + k);
        }
    }
    let opt7 = |v: i32| (0..128).contains(&v).then_some(v as u8);
    let opt14 = |v: i32| (0..=16383).contains(&v).then_some(v as u16);
    let notes = if (0..128).contains(&last_key) {
        vec![PerformanceNote { key: last_key as u8, on: last_on, velocity: last_vel, channel: None, source: 0 }]
    } else {
        Vec::new()
    };
    Some(PerformanceUpdate {
        cursor: None,
        notes,
        dropped: 0,
        held: Some(held),
        wheels: Some(Wheels { pitch_bend: opt14(bend), mod_wheel: opt7(mod_w) }),
        pedals: Some(Pedals {
            sustain: opt7(sustain),
            sostenuto: opt7(sostenuto),
            soft: opt7(soft),
            expression: opt7(expr),
            foot: opt7(foot),
        }),
        controls: None,
        transport: Some(Transport { playing, tempo, beat }),
    })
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
    fn perf_lines_and_hostile_performance_updates_are_parsed_safely() {
        let p = parse_perf_line("0 1 12288 64 127 -1 -1 -1 -1 1 128.5 4.25 64 100 1").unwrap();
        assert_eq!(p.held, Some(vec![64]));
        assert_eq!(p.wheels, Some(Wheels { pitch_bend: Some(12288), mod_wheel: Some(64) }));
        assert_eq!(p.pedals, Some(Pedals { sustain: Some(127), sostenuto: None, soft: None, expression: None, foot: None }));
        assert_eq!(p.transport, Some(Transport { playing: true, tempo: 128.5, beat: 4.25 }));
        assert_eq!(p.notes, [PerformanceNote { key: 64, on: true, velocity: 100, channel: None, source: 0 }]);
        assert!(parse_perf_line("0 0 0 0 0 0 0 0 0 2 120 0 -1 0 0").is_none());
        assert!(parse_perf_line("0 0 0 0 0 0 0 0 0 1 NaN 0 -1 0 0").is_none());

        let hostile = parse_performance(&json!({
            "cursor": 9,
            "notes": [{"key": 60, "on": true, "velocity": 100}, {"key": 200, "on": true, "velocity": 10}],
            "held": [60, 200],
            "wheels": {"pitchBend": 99999, "modWheel": 64},
            "pedals": {"sustain": 127, "foot": 300},
            "controls": [{"control": 1, "value": 0.5}],
            "transport": {"playing": true, "tempo": -5, "beat": 1.5}
        }));
        assert_eq!(hostile.cursor, Some(9));
        assert_eq!(hostile.notes.len(), 1);
        assert_eq!(hostile.held, Some(vec![60]));
        assert_eq!(hostile.wheels, Some(Wheels { pitch_bend: None, mod_wheel: Some(64) }));
        assert_eq!(hostile.pedals, Some(Pedals { sustain: Some(127), sostenuto: None, soft: None, expression: None, foot: None }));
        assert_eq!(hostile.controls, Some(vec![(1, 0.5)]));
        assert_eq!(hostile.transport, Some(Transport { playing: true, tempo: 120., beat: 1.5 }));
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

    /// The SDK's line wire (`gui::Module` in sdk/rust/oscairn-plugin): what the link asks, and what it makes of the
    /// plugin's lines, hostile ones passed over; its input's end closes it.
    #[test]
    fn the_sdks_lines_ask_and_answer() {
        let (link_in, mut plugin_out) = std::io::pipe().unwrap();
        let (plugin_in, link_out) = std::io::pipe().unwrap();
        let (tx, events) = std::sync::mpsc::channel();
        let link = Link::lines(link_in, link_out, move |e| drop(tx.send(e))).unwrap();
        link.get(&[1, 2]);
        link.set(1, -6.5);
        link.gesture(1, true);
        link.text(1, -6.5);
        link.read_channels(&["level"]);
        link.send("level", &[1.]);
        link.gesture(1, false);
        let asked: Vec<String> = BufReader::new(plugin_in).lines().take(6).map(Result::unwrap).collect();
        assert_eq!(asked, ["list", "get 1 2", "set 1 -6.5", "gesture 1 1", "text 1 -6.5", "gesture 1 0"]);
        let long = format!("value 1 {}\n", "1".repeat(MAX_LINE as usize));
        let script = [
            "param 1 -60 12 0 Gain dB\n",
            "param 2 0 3 1 Mode\n",
            "param 3 1 0 0 Backward\n",
            "param 4 0 NaN 0 Not a number\n",
            "param 5 0 1 2 Stepped twice\n",
            "param 4294967296 0 1 0 Too big\n",
            "param 6 0 1\n",
            "end\n",
            "value 1 -6\n",
            "value 1 inf\n",
            "value x 1\n",
            "value 2\n",
            "text 1 -6.00 dB\n",
            "title Reactive Sine\n",
            "\u{1}junk\n",
            "\n",
            &long,
            "value 2 1\n",
        ];
        for line in script {
            let _ = plugin_out.write_all(line.as_bytes()); // after the long line, the link may have stopped reading
        }
        let got: Vec<Event> = events.iter().take(5).collect();
        let mode = Info { id: 2, name: "Mode".into(), minimum: 0., maximum: 3., stepped: true };
        let gain = Info { name: "Gain dB".into(), ..gain() };
        assert_eq!(
            got,
            [
                Event::Params(vec![gain, mode]),
                Event::Value { id: 1, value: -6. },
                Event::Text { id: 1, text: "-6.00 dB".into() },
                Event::Title("Reactive Sine".into()),
                Event::Closed,
            ]
        );
    }
}
