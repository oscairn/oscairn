// SPDX-License-Identifier: AGPL-3.0-or-later
//! The JSON-RPC adapter, as the C++ `JsonRpc` (core/control/src/json_rpc.cpp): limits, batches,
//! requests and notifications, the error shape and codes, and an app's connection held to its
//! grants. Methods answer here as their sections are ported (RFC 0049 step 4); until then a method
//! answers "Method not found" (-32601) in the Rust control layer only.

use crate::json::{self, Value};
use crate::session::Session;
use crate::transcript;

/// The largest message, its nesting and a batch's length (`JsonRpc::maxMessageBytes`, `maxDepth`, `maxBatch`).
pub const MAX_MESSAGE_BYTES: usize = 65536;
pub const MAX_DEPTH: usize = 32;
pub const MAX_BATCH: usize = 64;

/// A failed call: its code, message and data (JSON text), as the C++ `Failure`.
#[derive(Debug)]
pub struct Failure {
    pub code: i32,
    pub message: String,
    pub data: String,
}

impl Failure {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Failure { code, message: message.into(), data: "null".into() }
    }
    fn with_data(code: i32, message: impl Into<String>, data: impl Into<String>) -> Self {
        Failure { code, message: message.into(), data: data.into() }
    }
}

type Result<T> = std::result::Result<T, Failure>;

fn invalid(message: &str) -> Failure {
    Failure::new(-32602, message)
}

/// `fields`: named parameters, each one of `allowed`, none twice.
fn fields(v: &Value, allowed: &[&str]) -> Result<()> {
    let Value::Object(members) = v else { return Err(invalid("Expected named parameters")) };
    for (i, (name, _)) in members.iter().enumerate() {
        if members.iter().take(i).any(|(seen, _)| seen == name) || !allowed.contains(&name.as_str()) {
            return Err(invalid("Unknown or duplicate parameter field"));
        }
    }
    Ok(())
}

/// `array`: a list of `minimum` to `limit` items.
fn array(v: Option<&Value>, limit: usize, minimum: usize) -> Result<&[Value]> {
    let Some(Value::Array(items)) = v else { return Err(invalid("Expected an array")) };
    if items.len() < minimum || items.len() > limit {
        return Err(invalid("Array size outside permitted range"));
    }
    Ok(items)
}

fn error(id: &str, f: &Failure) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{},"message":{},"data":{}}}}}"#, f.code, json::quote(&f.message), f.data)
}

fn join(values: &[String]) -> String {
    format!("[{}]", values.join(","))
}

// App permissions (RFC 0022, RFC 0026's by namespace): bit i is PERMISSION_NAMES[i].
const PERMISSION_NAMES: [&str; 10] = ["play", "edit", "library", "system", "controls", "midi", "audio", "background", "network", "files"];
const PLAY: u32 = 1;
const EDIT: u32 = 2;
const LIBRARY: u32 = 4;
const SYSTEM: u32 = 8;

/// What an app's connection needs for each method and each topic it subscribes to (by the topic's
/// name, which no method shares): any one of these bits, 0 for every app. Not here: refused to apps.
/// The C++'s `appGrants`, entry for entry.
const GRANTS: &[(&str, u32)] = &[
    ("session.hello", 0),
    ("session.status", 0),
    ("subscribe", 0),
    ("unsubscribe", 0),
    ("hardware.capabilities", 0),
    ("audio.devices", 0),
    ("status", 0),
    ("apps.connect", 0),
    ("apps.request", 0),
    ("apps.answer", 0),
    ("apps.pong", 0),
    ("memory.reserve", 0),
    ("memory.unreserve", 0),
    ("notes.send", PLAY),
    ("notes.controller", PLAY),
    ("notes.panic", PLAY),
    ("transport.set", PLAY),
    ("scenes.select", PLAY),
    ("controls.set", PLAY),
    ("pads.play", PLAY),
    ("pads.pressure", PLAY),
    ("transport.get", PLAY | EDIT),
    ("graph.get", PLAY | EDIT),
    ("params.list", PLAY | EDIT),
    ("params.get", PLAY | EDIT),
    ("params.text", PLAY | EDIT),
    ("pads.get", PLAY | EDIT),
    ("assignments.get", PLAY | EDIT),
    ("assignments.link", EDIT),
    ("assignments.latch", EDIT),
    ("assignments.reset", EDIT),
    ("assignments.takeUp", EDIT),
    ("assignments.controls", PLAY | EDIT),
    ("input.get", PLAY | EDIT),
    ("input.set", EDIT),
    ("harmony.get", PLAY | EDIT),
    ("parts.meters", PLAY | EDIT),
    ("wires.meters", PLAY | EDIT),
    ("sounds.get", PLAY | EDIT),
    ("effects.resources", PLAY | EDIT),
    ("state.info", PLAY | EDIT),
    ("window.info", PLAY | EDIT),
    ("presets.list", PLAY | EDIT),
    ("properties.list", PLAY | EDIT),
    ("properties.get", PLAY | EDIT),
    ("transport", PLAY | EDIT),
    ("params.changed", PLAY | EDIT),
    ("graph.changed", PLAY | EDIT),
    ("controls.changed", PLAY | EDIT),
    ("graph.add", EDIT),
    ("graph.remove", EDIT),
    ("graph.replace", EDIT),
    ("graph.connect", EDIT),
    ("graph.disconnect", EDIT),
    ("graph.map", EDIT),
    ("graph.unmap", EDIT),
    ("graph.commit", EDIT),
    ("graph.enable", EDIT),
    ("graph.role", EDIT),
    ("master.set", EDIT),
    ("effects.create", EDIT),
    ("instruments.share", EDIT),
    ("harmony.set", EDIT),
    ("params.set", EDIT),
    ("params.gesture", EDIT),
    ("properties.set", EDIT),
    ("properties.request", EDIT),
    ("state.save", EDIT),
    ("window.show", EDIT),
    ("sounds.prepare", EDIT),
    ("sounds.select", EDIT),
    ("sounds.discard", EDIT),
    ("pads.set", EDIT),
    ("assignments.set", EDIT),
    ("edit.undo", EDIT),
    ("edit.redo", EDIT),
    ("edit.history", EDIT),
    ("parts.add", EDIT),
    ("parts.remove", EDIT),
    ("parts.insert", EDIT),
    ("parts.removeNode", EDIT),
    ("parts.move", EDIT),
    ("parts.addSplit", EDIT),
    ("parts.removeSplit", EDIT),
    ("parts.addLane", EDIT),
    ("parts.removeLane", EDIT),
    ("parts.lane", EDIT),
    ("parts.input", EDIT),
    ("parts.output", EDIT),
    ("parts.send", EDIT),
    ("parts.level", EDIT),
    ("parts.name", EDIT),
    ("parts.useVersion", EDIT),
    ("parts.solo", EDIT),
    ("parts.pan", EDIT),
    ("parts.midiOut", EDIT),
    ("parts.saveSound", EDIT),
    ("parts.loadSound", EDIT),
    ("parts.fromSound", EDIT),
    ("wires.connect", EDIT),
    ("wires.disconnect", EDIT),
    ("wires.enable", EDIT),
    ("wires.mix", EDIT),
    ("wires.zones", EDIT),
    ("scenes.add", EDIT),
    ("scenes.store", EDIT),
    ("scenes.remove", EDIT),
    ("scenes.name", EDIT),
    ("scenes.scope", EDIT),
    ("scenes.transition", EDIT),
    ("scenes.tempo", EDIT),
    ("scenes.untouched", EDIT),
    ("controls.add", EDIT),
    ("controls.remove", EDIT),
    ("controls.name", EDIT),
    ("controls.targets", EDIT),
    ("controls.source", EDIT),
    ("library.query", LIBRARY),
    ("library.favorite", LIBRARY),
    ("library.tag", LIBRARY),
    ("library.edit", LIBRARY),
    ("library.copy", LIBRARY),
    ("library.export", LIBRARY),
    ("library.exportLibrary", LIBRARY),
    ("setlists.get", LIBRARY),
    ("library.types", LIBRARY),
    ("library.folders", LIBRARY),
    ("library.addFolder", LIBRARY),
    ("library.removeFolder", LIBRARY),
    ("setlists.save", LIBRARY),
    ("library.rescan", LIBRARY),
    ("library.contents", LIBRARY),
    ("library.install", LIBRARY),
    ("library.libraries", LIBRARY),
    ("library.uninstall", LIBRARY),
    ("library.delete", LIBRARY),
    ("library.save", LIBRARY),
    ("library.load", LIBRARY),
    ("versions.plan", LIBRARY),
    ("versions.move", LIBRARY),
    ("versions.job", LIBRARY),
    ("versions.moves", LIBRARY),
    ("versions.undo", LIBRARY),
    ("versions.forget", LIBRARY),
    ("performance.save", LIBRARY),
    ("performance.load", LIBRARY),
    ("performance.reload", LIBRARY),
    ("performance.prepare", LIBRARY),
    ("performance.warmth", LIBRARY),
    ("performance.export", LIBRARY),
    ("performance.info", LIBRARY),
    ("performance.setInfo", LIBRARY),
    ("performance.contents", LIBRARY),
    ("performance.import", LIBRARY),
    ("budget.estimate", LIBRARY),
    ("audition.start", LIBRARY),
    ("audition.stop", LIBRARY),
    ("audition.switch", LIBRARY),
    ("audition.get", LIBRARY),
    ("assets.register", LIBRARY),
    ("assets.import", LIBRARY),
    ("assets.libraries", LIBRARY),
    ("assets.uninstall", LIBRARY),
    ("assets.collect", LIBRARY),
    ("record.start", LIBRARY),
    ("record.stop", LIBRARY),
    ("record.retro", LIBRARY),
    ("record.get", LIBRARY),
    ("record.takes", LIBRARY),
    ("record.delete", LIBRARY),
    ("record.rename", LIBRARY),
    ("record.play", LIBRARY),
    ("record.storage", LIBRARY),
    ("record.export", LIBRARY),
    ("record.exportJob", LIBRARY),
    ("record.exportCancel", LIBRARY),
    ("record", LIBRARY),
    ("packages.list", SYSTEM),
    ("packages.install", SYSTEM),
    ("packages.addPart", SYSTEM),
    ("packages.removePart", SYSTEM),
    ("packages.job", SYSTEM),
    ("packages.installed", SYSTEM),
    ("packages.removal", SYSTEM),
    ("packages.uninstall", SYSTEM),
    ("packages.preinstalled", SYSTEM),
    ("packages.repositories", SYSTEM),
    ("packages.addRepository", SYSTEM),
    ("packages.removeRepository", SYSTEM),
    ("packages.enableRepository", SYSTEM),
    ("packages.setDeviceRepositories", SYSTEM),
    ("trust.list", SYSTEM),
    ("trust.set", SYSTEM),
    ("trust.remove", SYSTEM),
    ("keys.list", SYSTEM),
    ("keys.make", SYSTEM),
    ("plugins.list", SYSTEM),
    ("plugins.remove", SYSTEM),
    ("plugins.addBuild", SYSTEM),
    ("plugins.keep", SYSTEM),
    ("plugins.removeUnused", SYSTEM),
    ("controllers.get", PLAY | EDIT | SYSTEM),
    ("controllers", PLAY | EDIT | SYSTEM),
    ("controllers.set", SYSTEM),
    ("controllers.view", SYSTEM),
    ("panel.lamps", SYSTEM),
    ("system.rolandNextBoot", SYSTEM),
    ("midi.ignore", SYSTEM),
    ("controllers.inputs", SYSTEM),
    ("controllers.choose", SYSTEM),
    ("controllers.ignore", SYSTEM),
    ("engine.attach", SYSTEM),
    ("engine.release", SYSTEM),
    ("budget.set", SYSTEM),
    ("budget.forget", SYSTEM),
    ("performance.reopen", SYSTEM),
    ("audio.set", SYSTEM),
    ("memory.alwaysAvailable", SYSTEM),
    ("memory.launch", SYSTEM),
    ("memory.closed", SYSTEM),
    ("apps.front", SYSTEM),
    ("memory.lock", SYSTEM),
    ("memory.letGo", SYSTEM),
    ("memory.unlock", SYSTEM),
    ("memory.shell", SYSTEM),
    ("memory.state", SYSTEM),
    ("memory.release", SYSTEM),
    ("engine.timing", SYSTEM),
    ("settings.keepTempo", EDIT),
];

fn grant(name: &str) -> Option<u32> {
    GRANTS.iter().find(|(n, _)| *n == name).map(|&(_, bits)| bits)
}

fn refuse(method: &str, needs: u32) -> Failure {
    let named: Vec<&str> = PERMISSION_NAMES.iter().enumerate().filter(|&(i, _)| needs >> i & 1 != 0).map(|(_, n)| *n).collect();
    let list: Vec<String> = named.iter().map(|n| json::quote(n)).collect();
    Failure::with_data(-32008, format!("{method} needs the {} permission", named.join(" or ")), format!(r#"{{"permissions":[{}]}}"#, list.join(",")))
}

/// Methods that take a path on the engine's filesystem, by the field holding it.
const PATHS: &[(&str, &str)] = &[
    ("performance.save", "directory"),
    ("performance.load", "directory"),
    ("performance.prepare", "directory"),
    ("performance.warmth", "directories"),
    ("budget.estimate", "directory"),
    ("performance.contents", "directory"),
    ("performance.import", "directory"),
    ("performance.export", "file"),
    ("library.export", "file"),
    ("library.exportLibrary", "file"),
    ("library.addFolder", "folder"),
    ("library.contents", "file"),
    ("library.install", "file"),
    ("plugins.addBuild", "path"),
    ("assets.register", "folder"),
    ("assets.import", "file"),
    ("state.save", "directory"),
    ("sounds.prepare", "state"),
    ("graph.add", "path"),
    ("graph.replace", "path"),
    ("packages.list", "source"),
    ("packages.install", "source"),
    ("packages.addRepository", "address"),
];

/// An app's call checked against its grants before it runs (`permitted`). A path on the engine's
/// filesystem is refused too (RFC 0022), but a folder in the library's own to those reading a
/// Performance, and a repository's web address.
fn permitted(session: &Session, granted: u32, method: &str, p: &Value) -> Result<()> {
    let Some(needs) = grant(method) else {
        return Err(Failure::with_data(-32008, format!("{method} is not open to apps"), r#"{"permissions":[]}"#));
    };
    if needs != 0 && needs & granted == 0 {
        return Err(refuse(method, needs));
    }
    if method == "subscribe" {
        if let Some(Value::Array(topics)) = p.member("topics") {
            for topic in topics {
                if let Value::String(name) = topic {
                    if let Some(needs) = grant(name).filter(|&needs| needs != 0 && needs & granted == 0) {
                        return Err(refuse(name, needs));
                    }
                }
            }
        }
    }
    let field = PATHS.iter().find(|(m, _)| *m == method).map(|&(_, f)| f);
    let v = field.and_then(|f| p.member(if method == "performance.prepare" && p.member("directories").is_some() { "directories" } else { f }));
    let text = match v {
        Some(Value::String(s)) => s.as_str(),
        _ => "",
    };
    // A list of folders (performance.prepare's and performance.warmth's `directories`): each must be in the library's own storage.
    let mut listed = Vec::new();
    if let Some(Value::Array(_)) = v {
        for e in array(v, 64, 1)? {
            if let Value::String(s) = e {
                listed.push(s.as_str());
            }
        }
    }
    let reads =
        matches!(method, "performance.load" | "performance.prepare" | "performance.warmth" | "budget.estimate" | "performance.contents" | "performance.import");
    let web = method.starts_with("packages.") && (text.starts_with("https://") || text.starts_with("http://"));
    let preset = method == "sounds.prepare" && p.member("preset").is_some(); // a preset's URI may name a file
    let path_type = method == "properties.set" && matches!(p.member("value").and_then(|v| v.member("type")), Some(Value::String(t)) if t == "path");
    let in_library = if let Some(Value::Array(_)) = v { listed.iter().all(|m| session.in_library(m)) } else { reads && session.in_library(text) };
    if (v.is_some() && !web && !in_library) || preset || path_type {
        return Err(Failure::with_data(-32008, format!("{method} takes no file path from an app"), r#"{"permissions":[]}"#));
    }
    Ok(())
}

const HELLO: &str = r#"{"protocolVersion":1,"server":"oscairn","capabilities":["performance.save","performance.load","performance.reload","performance.prepare","performance.warmth","performance.reopen","performance.export","budget.set","budget.forget","budget.estimate","performance.info","performance.setInfo","library.query","library.favorite","library.tag","library.edit","library.copy","library.export","library.exportLibrary","setlists.get","setlists.save","library.types","library.folders","library.addFolder","library.removeFolder","audition.start","audition.stop","audition.switch","audition.get","record.start","record.stop","record.get","record.takes","library.rescan","library.contents","library.install","library.libraries","library.uninstall","library.delete","library.save","library.load","parts.saveSound","parts.loadSound","parts.fromSound","performance.contents","performance.import","state.info","state.save","window.info","window.show","presets.list","properties.list","properties.get","properties.set","properties.request","sounds.get","sounds.prepare","sounds.select","sounds.discard","sounds.presets","assets.register","assets.import","assets.libraries","assets.uninstall","assets.collect","session.status","engine.attach","engine.release","engine.timing","params.list","params.get","params.set","params.text","params.gesture","graph.audio-routing","graph.get","graph.add","effects.create","effects.resources","instruments.share","graph.remove","graph.replace","graph.connect","graph.disconnect","graph.map","graph.unmap","graph.commit","parts.add","parts.remove","parts.insert","parts.removeNode","parts.move","parts.addSplit","parts.removeSplit","parts.addLane","parts.removeLane","parts.lane","parts.input","parts.output","parts.send","parts.level","parts.name","parts.solo","parts.pan","master.set","graph.role","parts.meters","wires.meters","edit.undo","edit.redo","edit.history","wires.connect","wires.disconnect","wires.enable","graph.enable","wires.mix","wires.zones","scenes.add","scenes.store","scenes.select","scenes.remove","scenes.name","scenes.scope","scenes.transition","scenes.tempo","scenes.untouched","controls.add","controls.remove","controls.name","controls.targets","controls.source","controls.set","subscribe","unsubscribe","transport.get","transport.set","notes.send","notes.controller","notes.panic","midi.ignore","controllers.set","controllers.view","controllers.get","controllers.inputs","controllers.choose","controllers.ignore","pads.get","pads.set","pads.play","pads.pressure","assignments.get","assignments.set","assignments.link","assignments.latch","assignments.reset","assignments.takeUp","assignments.controls","input.get","input.set","parts.midiOut","trust.list","trust.set","trust.remove","packages.list","packages.install","packages.addPart","packages.removePart","packages.job","packages.installed","packages.removal","packages.uninstall","packages.preinstalled","packages.repositories","packages.addRepository","packages.removeRepository","packages.enableRepository","packages.setDeviceRepositories","keys.list","keys.make","memory.release","record.retro","record.delete","record.rename","record.play","record.storage","record.export","record.exportJob","record.exportCancel","harmony.get","harmony.set","hardware.capabilities","audio.devices","audio.set","panel.lamps","settings.keepTempo","system.rolandNextBoot"],"limits":{"messageBytes":65536,"depth":32,"batch":64,"parameterChanges":128}}"#;

fn invoke(session: &mut Session, client: &mut JsonRpc, method: &str, p: &Value) -> Result<String> {
    if let Some(granted) = client.permissions {
        permitted(session, granted, method, p)?;
    }
    if method == "session.hello" {
        fields(p, &[])?;
        return Ok(HELLO.to_owned());
    }
    Err(Failure::new(-32601, "Method not found"))
}

/// A key twice in any object of a request, at any depth (owner, 2026-12-11: neither first nor last wins).
fn duplicated(v: &Value) -> bool {
    match v {
        Value::Array(items) => items.iter().any(duplicated),
        Value::Object(members) => {
            members.iter().enumerate().any(|(i, (name, value))| members.iter().take(i).any(|(seen, _)| seen == name) || duplicated(value))
        }
        _ => false,
    }
}

/// An ID is a string or an integer in signed 64 bits, as written: no fraction, no exponent (owner, 2026-12-11).
/// The parser has already refused leading zeros. -0 is refused too (owner, 2026-12-11).
fn integer_id(n: &str) -> bool {
    if n == "-0" {
        return false;
    }
    let digits = n.strip_prefix('-').unwrap_or(n);
    let max = if digits.len() == n.len() { "9223372036854775807" } else { "9223372036854775808" };
    !digits.is_empty() && digits.len() <= 19 && digits.bytes().all(|d| d.is_ascii_digit()) && (digits.len() < 19 || digits <= max)
}

/// One request of a message: its response, or none for a notification.
fn request(session: &mut Session, client: &mut JsonRpc, v: &Value) -> Option<String> {
    let Value::Object(_) = v else { return Some(error("null", &Failure::new(-32600, "Invalid Request"))) };
    if duplicated(v) {
        return Some(error("null", &Failure::new(-32600, "Duplicate request member")));
    }
    let (version, method, id, params) = (v.member("jsonrpc"), v.member("method"), v.member("id"), v.member("params"));
    let well_formed = matches!(version, Some(Value::String(s)) if s == "2.0")
        && matches!(method, Some(Value::String(_)))
        && match id {
            None | Some(Value::String(_)) => true,
            Some(Value::Number(n)) => integer_id(n),
            _ => false,
        }
        && matches!(params, None | Some(Value::Object(_) | Value::Array(_)));
    let (true, Some(Value::String(method))) = (well_formed, method) else {
        return Some(error("null", &Failure::new(-32600, "Invalid Request")));
    };
    let token = match id {
        Some(Value::String(s)) => json::quote(s),
        Some(Value::Number(n)) => n.clone(),
        _ => "null".to_owned(),
    };
    let empty = Value::Object(Vec::new());
    let answer = invoke(session, client, method, params.unwrap_or(&empty));
    // A request with an ID is answered; a notification is not, even when it fails.
    id?;
    Some(match answer {
        Ok(result) => format!(r#"{{"jsonrpc":"2.0","id":{token},"result":{result}}}"#),
        Err(f) => error(&token, &f),
    })
}

/// One client's connection: an app's grants when it is one, and its number in the transcript.
#[derive(Debug, Default)]
pub struct JsonRpc {
    client: u32,
    permissions: Option<u32>,
}

impl JsonRpc {
    pub fn new() -> Self {
        Self::default()
    }

    /// The response to a message (a request or a batch), or none when it held only notifications.
    pub fn dispatch(&mut self, session: &mut Session, message: &[u8]) -> Option<String> {
        if !transcript::recording() {
            return self.respond(session, message);
        }
        self.record(b'>', message);
        let response = self.respond(session, message);
        self.record(b'<', response.as_deref().unwrap_or("").as_bytes());
        response
    }

    fn respond(&mut self, session: &mut Session, message: &[u8]) -> Option<String> {
        let top = |f: Failure| Some(error("null", &f));
        if message.len() > MAX_MESSAGE_BYTES {
            return top(Failure::new(-32006, "Message size limit exceeded"));
        }
        if let Some(e) = json::preflight(message, MAX_DEPTH) {
            return top(Failure::new(if e == "JSON nesting limit exceeded" { -32006 } else { -32700 }, e));
        }
        let Some(root) = json::parse(message) else { return top(Failure::new(-32700, "Parse error")) };
        let Value::Array(batch) = &root else { return request(session, self, &root) };
        if batch.is_empty() {
            return top(Failure::new(-32600, "Empty batch"));
        }
        if batch.len() > MAX_BATCH {
            return top(Failure::new(-32006, "Batch limit exceeded"));
        }
        let responses: Vec<String> = batch.iter().filter_map(|v| request(session, self, v)).collect();
        (!responses.is_empty()).then(|| join(&responses))
    }

    /// An app's connection (RFC 0022): only the methods and topics its permissions give.
    pub fn restrict(&mut self, permissions: u32) {
        self.permissions = Some(permissions);
        if transcript::recording() {
            self.record(b'!', format!("restrict {permissions}").as_bytes());
        }
    }

    /// The notifications due at `now` (nanoseconds). No topic can be subscribed to yet.
    pub fn notifications(&mut self, _session: &mut Session, now: u64) -> Vec<String> {
        let result = Vec::new();
        if transcript::recording() {
            self.record(b'!', format!("poll {now}").as_bytes());
            self.record(b'<', join(&result).as_bytes());
        }
        result
    }

    fn record(&mut self, tag: u8, text: &[u8]) {
        transcript::record(&mut self.client, tag, text);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn call(rpc: &mut JsonRpc, message: &str) -> Option<String> {
        rpc.dispatch(&mut Session::new(48000.0, 512), message.as_bytes())
    }

    #[test]
    fn envelope() {
        let mut rpc = JsonRpc::new();
        assert_eq!(
            call(&mut rpc, r#"{"jsonrpc":"2.0","id":-9223372036854775808,"method":"x"}"#).unwrap(),
            r#"{"jsonrpc":"2.0","id":-9223372036854775808,"error":{"code":-32601,"message":"Method not found","data":null}}"#
        );
        assert_eq!(call(&mut rpc, r#"{"jsonrpc":"2.0","method":"x"}"#), None);
        for id in ["null", "1.50", "1e3", "9223372036854775808", "-9223372036854775809", "-0", "-0.0", "true", "{}"] {
            let answer = call(&mut rpc, &format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"x"}}"#)).unwrap();
            assert!(answer.contains(r#""id":null,"error":{"code":-32600"#), "{id}: {answer}");
        }
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","method":"x","params":{"a":[{"b":1,"b":2}]}}"#).unwrap().contains("-32600"));
        assert!(call(&mut rpc, r#"[{"jsonrpc":"2.0","id":1,"method":"x"},{"jsonrpc":"2.0","id":2,"method":"x","params":{"a":1,"a":1}}]"#)
            .unwrap()
            .ends_with(r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Duplicate request member","data":null}}]"#));
        assert!(call(&mut rpc, "[]").unwrap().contains("-32600"));
        assert!(call(&mut rpc, "-").unwrap().contains("-32600"));
        assert!(call(&mut rpc, "{").unwrap().contains("-32700"));
        assert_eq!(call(&mut rpc, r#"[{"jsonrpc":"2.0","method":"x"}]"#), None);
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":"é\u0001","method":"session.hello"}"#)
            .unwrap()
            .starts_with(r#"{"jsonrpc":"2.0","id":"é\u0001","result":{"protocolVersion":1"#));
    }

    #[test]
    fn apps_held_to_their_grants() {
        let mut rpc = JsonRpc::new();
        rpc.restrict(PLAY);
        let refused = call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"params.set"}"#).unwrap();
        assert!(refused.contains(r#""code":-32008,"message":"params.set needs the edit permission","data":{"permissions":["edit"]}"#), "{refused}");
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"nothing"}"#).unwrap().contains("is not open to apps"));
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"topics":["record"]}}"#)
            .unwrap()
            .contains("record needs the library permission"));
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"controllers.get"}"#).unwrap().contains("-32601"));
        rpc.restrict(1023);
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"graph.add","params":{"path":"/x"}}"#).unwrap().contains("takes no file path"));
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"packages.list","params":{"source":"https://x"}}"#).unwrap().contains("-32601"));
    }
}
