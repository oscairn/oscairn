// SPDX-License-Identifier: AGPL-3.0-or-later
//! The JSON-RPC adapter, as the C++ `JsonRpc` (core/control/src/json_rpc.cpp): limits, batches,
//! requests and notifications, the error shape and codes, and an app's connection held to its
//! grants. Methods answer here as their sections are ported (RFC 0049 step 4); until then a method
//! answers "Method not found" (-32601) in the Rust control layer only.

use crate::json::{self, Value};
use crate::session::{
    functions_from, pedals_from, pedals_json, Change, ChangeKind, DeviceRule, InputKind, NoteZone, PadMap, Part, PartInput, Session, DEVICE_MATCHES,
    DEVICE_RULE_KINDS, PADS, PAD_BANKS, SPLIT_MARK,
};
use crate::transcript;
use crate::transport::{ClockSource, TempoCurve};
use oscairn_engine_core::graph::Connection;
use std::collections::BTreeMap;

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
    if json::repeats(members) || members.iter().any(|(name, _)| !allowed.contains(&name.as_str())) {
        return Err(invalid("Unknown or duplicate parameter field"));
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
    match method {
        "session.hello" => {
            fields(p, &[])?;
            Ok(HELLO.to_owned())
        }
        "transport.get" => {
            fields(p, &[])?;
            Ok(transport(session))
        }
        "transport.set" => transport_set(session, p),
        "notes.send" => notes_send(session, p),
        "subscribe" | "unsubscribe" => {
            fields(p, &["topics", "allChanges"])?;
            let topics = array(p.member("topics"), 7, 1)?;
            let all = if p.member("allChanges").is_some() { boolean(p.member("allChanges"))? } else { false };
            for topic in topics {
                if !TOPICS.contains(&string(Some(topic))?) {
                    return Err(invalid("Unknown subscription topic"));
                }
            }
            // shortcut: status, record, controllers and controls.changed come with their sections; not found until then.
            if topics.iter().any(|t| !matches!(t, Value::String(s) if ["params.changed", "transport", "graph.changed"].contains(&s.as_str()))) {
                return Err(Failure::new(-32601, "Method not found"));
            }
            for topic in topics {
                client.subscription(session, string(Some(topic))?, method == "subscribe", all);
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        // shortcut: only tests set a hardware service (hardware::setCurrent), so this is the CPU-only one's answer; port core/hardware when a product sets one.
        "hardware.capabilities" => {
            fields(p, &[])?;
            Ok(r#"{"accelerators":[],"clocks":[],"cpuFallback":{"micros":0,"reserved":0},"failures":[]}"#.to_owned())
        }
        "audio.devices" | "audio.set" => {
            if method == "audio.set" {
                fields(p, &["output", "input", "sampleRate", "bufferSize"])?;
                for f in ["output", "input"] {
                    if p.member(f).is_some() {
                        string(p.member(f))?;
                    }
                }
                for f in ["sampleRate", "bufferSize"] {
                    if p.member(f).is_some() {
                        integer(p.member(f), u32::MAX)?;
                    }
                }
            } else {
                fields(p, &[])?;
            }
            // shortcut: no host hands the Rust Session an audio device list yet (the C++ Session::setAudioHost); the standalone app's port brings one.
            Err(Failure::new(-32005, "This engine has no audio device to choose"))
        }
        // Roland's own system at the next power-on, where the device's start names the file its boot script honors.
        "system.rolandNextBoot" => {
            fields(p, &["set"])?;
            let Some(file) = std::env::var_os("OSCAIRN_ROLAND_NEXT_BOOT").filter(|f| !f.is_empty()) else {
                return Ok(r#"{"supported":false,"set":false}"#.to_owned());
            };
            let path = std::path::Path::new(&file);
            if p.member("set").is_some() {
                if boolean(p.member("set"))? {
                    std::fs::File::create(path).map_err(|_| Failure::new(-32005, format!("cannot write {}", path.display())))?;
                } else {
                    remove(path).map_err(|words| Failure::new(-32005, format!("cannot remove {}: {words}", path.display())))?;
                }
            }
            Ok(format!(r#"{{"supported":true,"set":{}}}"#, path.try_exists().unwrap_or(false)))
        }
        "graph.get" => {
            fields(p, &[])?;
            Ok(graph_json(session))
        }
        "graph.add" => {
            fields(p, &["name", "path", "pluginId"])?;
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let path = string(p.member("path"))?;
            let plugin = if p.member("pluginId").is_some() { string(p.member("pluginId"))? } else { "" };
            if path.is_empty() || path.contains('\0') {
                return Err(invalid("Invalid plugin path"));
            }
            // Session::add's invalid_argument: a name taken.
            if !name.is_empty() && session.node_id(name).is_some() {
                return Err(invalid(&format!("duplicate node name: {name}")));
            }
            let id = session.add(name, path, plugin).map_err(|e| Failure::new(-32004, &e))?;
            Ok(format!(r#"{{"node":{id}}}"#))
        }
        "graph.remove" => {
            fields(p, &["node", "userWires"])?;
            let mut reconnect = false;
            if p.member("userWires").is_some() {
                match string(p.member("userWires"))? {
                    "reconnect" => reconnect = true,
                    "remove" => {}
                    _ => return Err(invalid("userWires is remove or reconnect")),
                }
            }
            let n = node(session, p.member("node"))?;
            session.remove(n, reconnect).map_err(|e| invalid(&e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "graph.connect" | "graph.disconnect" => graph_connect(session, p, method == "graph.connect"),
        "parts.add" | "parts.remove" | "parts.insert" | "parts.removeNode" | "parts.move" => parts_edit(session, method, p),
        "graph.commit" => {
            fields(p, &[])?;
            session.commit().map_err(|e| Failure::new(-32003, &e))?;
            Ok(format!(r#"{{"revision":{}}}"#, session.revision()))
        }
        "edit.undo" | "edit.redo" | "edit.history" => {
            // An edit that needs no commit is a step when the history is answered, not at the tick.
            let done = match method {
                "edit.undo" => session.undo().map(drop),
                "edit.redo" => session.redo().map(drop),
                _ => {
                    session.record_edits();
                    Ok(())
                }
            };
            done.map_err(|_| Failure::new(-32603, "Internal error"))?; // the C++'s uncaught exception
            let (undo, redo) = session.history();
            Ok(format!(r#"{{"undo":{},"redo":{}}}"#, json::quote(&undo), json::quote(&redo)))
        }
        "pads.get" => {
            fields(p, &[])?;
            Ok(pads_json(session.pad_map()))
        }
        "pads.set" => {
            fields(p, &["map"])?;
            session.set_pad_map(pads_from(p.member("map"))?).map_err(|e| invalid(&e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "params.gesture" => {
            fields(p, &["node", "param", "begin"])?;
            let n = node(session, p.member("node"))?;
            let id = parameter(session, n, p.member("param"))?;
            if !session.parameter_gesture(n, id, boolean(p.member("begin"))?).map_err(|e| invalid(&e))? {
                return Err(Failure::new(-32005, "Pending parameter command store full"));
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "params.list" => {
            fields(p, &["node"])?;
            let n = node(session, p.member("node"))?;
            let values: Vec<String> = session.parameters(n).map_err(|e| invalid(&e))?.iter().map(param_json).collect();
            Ok(format!(r#"{{"node":{n},"parameters":{}}}"#, join(&values)))
        }
        "params.get" | "params.set" => params_values(session, p, method == "params.set"),
        "params.text" => {
            fields(p, &["node", "param", "value"])?;
            let n = node(session, p.member("node"))?;
            let id = parameter(session, n, p.member("param"))?;
            let text = session.parameter_text(n, id, number(p.member("value"))?).map_err(|e| invalid(&e))?;
            Ok(format!(r#"{{"text":{}}}"#, json::quote(&text)))
        }
        _ => Err(Failure::new(-32601, "Method not found")),
    }
}

/// The topics a client may subscribe to (some answered by sections still to come).
const TOPICS: [&str; 7] = ["params.changed", "transport", "graph.changed", "status", "record", "controllers", "controls.changed"];

/// A node by its name or ID (json_rpc.cpp's node): -32001 when there is none.
fn node(session: &Session, v: Option<&Value>) -> Result<u32> {
    lookup(session, v, false)
}
/// A node, or with `endpoint` the graph's own input or output too.
fn lookup(session: &Session, v: Option<&Value>, endpoint: bool) -> Result<u32> {
    let id = match v {
        Some(Value::String(name)) => session.node_id(name).ok_or_else(|| Failure::new(-32001, "Unknown node"))?,
        _ => integer(v, u32::MAX)?,
    };
    if endpoint && (id == crate::session::GRAPH_INPUT || id == crate::session::GRAPH_OUTPUT) {
        return Ok(id);
    }
    if !session.graph().contains(id) {
        return Err(Failure::new(-32001, "Unknown node"));
    }
    Ok(id)
}
/// One of a node's parameters by its ID: -32002 when it has none such.
fn parameter(session: &Session, node: u32, v: Option<&Value>) -> Result<u32> {
    let id = integer(v, u32::MAX)?;
    if !session.has_parameter(node, id) {
        return Err(Failure::new(-32002, "Unknown parameter"));
    }
    Ok(id)
}

/// oscairn.ui's widgets, roles and view fields by name (control.h's widgetName, roleName, fieldName).
fn widget_name(widget: u32) -> &'static str {
    ["auto", "slider", "knob", "buttons", "switch", "list", "range"].get(widget as usize).copied().unwrap_or("auto")
}
fn role_name(role: u32) -> &'static str {
    const NAMES: [&str; 36] = [
        "",
        "cutoff",
        "resonance",
        "filterEnvelope",
        "keyTracking",
        "filterAttack",
        "filterDecay",
        "filterSustain",
        "filterRelease",
        "attack",
        "decay",
        "sustain",
        "release",
        "hold",
        "velocity",
        "ampKeyTracking",
        "level",
        "lowGain",
        "midGain",
        "highGain",
        "midFrequency",
        "lowFrequency",
        "highFrequency",
        "midQ",
        "eqOutput",
        "level1",
        "level2",
        "level3",
        "level4",
        "level5",
        "level6",
        "level7",
        "level8",
        "mix",
        "pan",
        "outputBus",
    ];
    NAMES.get(role as usize).copied().unwrap_or("")
}
fn field_name(field: u32) -> String {
    const STAGES: [&str; 6] = ["delay", "attack", "hold", "decay", "sustain", "release"];
    const MAPS: [&str; 11] = [
        "keyLow",
        "keyHigh",
        "velocityLow",
        "velocityHigh",
        "breakpoint",
        "leftDepth",
        "rightDepth",
        "leftCurve",
        "rightCurve",
        "velocityDepth",
        "velocityCurve",
    ];
    const FM: [&str; 7] = ["algorithm", "feedback", "operatorLevel", "ratio", "fine", "detune", "fixed"];
    let at = |list: &[&str], from: u32| list.get((field - from) as usize).map_or_else(String::new, |s| (*s).to_owned());
    match field {
        1..=6 => at(&STAGES, 1),
        16..=24 => format!("level{}", field - 16),
        32..=39 => format!("time{}", field - 31),
        40..=47 => format!("rate{}", field - 39),
        64..=74 => at(&MAPS, 64),
        80..=86 => at(&FM, 80),
        _ => String::new(),
    }
}
const WIDGET_RANGE: u32 = 6;

/// A parameter as params.list writes it: its rich view's fields, a time field's seconds and an algorithm's routings too.
fn param_json(v: &crate::session::ParamInfo) -> String {
    let mut view = String::new();
    if v.view != 0 {
        view = format!(r#","view":{},"field":{},"index":{}"#, v.view, json::quote(&field_name(v.field)), v.index);
        if !v.seconds.is_empty() {
            view += &format!(r#","seconds":{}"#, join(&v.seconds.iter().map(|s| encode(*s)).collect::<Vec<_>>()));
        }
        if !v.algorithms.is_empty() {
            let routings: Vec<String> = v
                .algorithms
                .iter()
                .map(|a| {
                    let inputs: Vec<String> = a.iter().take(8).map(u8::to_string).collect();
                    let [.., carriers, from, to] = *a;
                    format!(r#"{{"inputs":{},"carriers":{carriers},"feedbackFrom":{from},"feedbackTo":{to}}}"#, join(&inputs))
                })
                .collect();
            view += &format!(r#","algorithms":{}"#, join(&routings));
        }
    }
    format!(
        r#"{{"id":{},"name":{},"minimum":{},"maximum":{},"defaultValue":{},"stepped":{},"flags":{},"module":{},"widget":{},"priority":{},"group":{}{}{}{view}}}"#,
        v.id,
        json::quote(&v.name.to_string_lossy()),
        encode(v.minimum),
        encode(v.maximum),
        encode(v.default_value),
        v.flags & clap_sys::ext::params::CLAP_PARAM_IS_STEPPED != 0,
        v.flags,
        json::quote(&v.module.to_string_lossy()),
        json::quote(widget_name(v.widget)),
        v.priority,
        v.group,
        if v.widget == WIDGET_RANGE { format!(r#","rangeHigh":{}"#, v.range_high) } else { String::new() },
        if v.role != 0 { format!(r#","role":{}"#, json::quote(role_name(v.role))) } else { String::new() },
    )
}

/// params.get and params.set: the whole list checked before anything is queued.
fn params_values(session: &mut Session, p: &Value, set: bool) -> Result<String> {
    fields(p, &["values"])?;
    let mut changes = Vec::new();
    for v in array(p.member("values"), 128, 1)? {
        fields(v, if set { &["node", "param", "value"] } else { &["node", "param"] })?;
        let n = node(session, v.member("node"))?;
        let id = parameter(session, n, v.member("param"))?;
        if changes.iter().any(|&(m, i, _)| m == n && i == id) {
            return Err(invalid("Duplicate parameter address"));
        }
        let value = if set { number(v.member("value"))? } else { 0.0 };
        if set && session.find_parameter(n, id).is_ok_and(|p| p.flags & clap_sys::ext::params::CLAP_PARAM_IS_READONLY != 0) {
            return Err(invalid("Parameter is read-only"));
        }
        changes.push((n, id, value));
    }
    if !set {
        return set_values(session, changes, false);
    }
    session.begin_step(); // the values of one request are one step to undo
    let done = set_values(session, changes, true);
    session.end_step();
    done
}

fn set_values(session: &mut Session, changes: Vec<(u32, u32, f64)>, set: bool) -> Result<String> {
    let mut values = Vec::new();
    for (n, id, value) in changes {
        if set && !session.set_parameter(n, id, value).map_err(|e| invalid(&e))? {
            let at = values.len();
            return Err(Failure::with_data(-32005, "Pending parameter command store full", format!(r#"{{"accepted":{at},"index":{at}}}"#)));
        }
        values.push(format!(r#"{{"node":{n},"param":{id},"value":{}}}"#, encode(session.parameter(n, id).map_err(|e| invalid(&e))?)));
    }
    Ok(format!(r#"{{"values":{}}}"#, join(&values)))
}

/// graph.get: the graph as the views read it.
// shortcut: no parts, mappings, scenes, controls, roles, disabled or shared nodes yet: those lists are empty and the
// master at unity, as a Session without those sections has them.
fn graph_json(session: &mut Session) -> String {
    let revisions = session.parameter_revisions();
    let ports = |list: &[oscairn_clap_host::Port]| {
        let items: Vec<String> = list
            .iter()
            .map(|p| format!(r#"{{"id":{},"name":{},"channels":{},"flags":{}}}"#, p.id, json::quote(&p.name.to_string_lossy()), p.channels, p.flags))
            .collect();
        join(&items)
    };
    let graph = session.graph();
    let mut nodes = Vec::new();
    for (id, n) in graph.nodes() {
        let h = &n.host;
        let (plugin_id, path, name, lanes) = h.descriptor(|d| {
            let lanes: Vec<String> =
                d.lanes.iter().map(|(lane, name)| format!(r#"{{"lane":{lane},"name":{}}}"#, json::quote(&name.to_string_lossy()))).collect();
            (d.id.to_string_lossy().into_owned(), d.path.to_string_lossy().into_owned(), d.name.to_string_lossy().into_owned(), join(&lanes))
        });
        nodes.push(format!(
            r#"{{"id":{id},"name":{},"plugin":{{"id":{},"path":{},"name":{},"lanes":{lanes}}},"audioInputs":{},"audioOutputs":{},"noteInputs":{},"noteOutputs":{},"enabled":true,"ringing":false,"role":null,"shared":null,"parameterRevision":{}}}"#,
            json::quote(session.node_name(id).unwrap_or_default()),
            json::quote(&plugin_id),
            json::quote(&path),
            json::quote(&name),
            h.ports(true, ports),
            h.ports(false, ports),
            h.note_input_ports(),
            h.note_output_ports(),
            revisions.get(&id).copied().unwrap_or(0),
        ));
    }
    let mut connections: Vec<String> =
        graph.note_connections().iter().map(|(from, to)| format!(r#"{{"kind":"notes","from":{from},"to":{to},"draining":false}}"#)).collect();
    for r in graph.audio_routes() {
        connections.push(format!(
            r#"{{"kind":"audio","from":{},"to":{},"fromPort":{},"fromChannel":{},"toPort":{},"toChannel":{},"channels":{},"gain":{}}}"#,
            r.from.0,
            r.to.0,
            r.from.1,
            r.from.2,
            r.to.1,
            r.to.2,
            r.channels,
            encode(r.gain)
        ));
    }
    let wires: Vec<String> = session.wires().iter().map(wire_json).collect();
    let outputs: Vec<String> = graph.output_ports().iter().map(|p| format!(r#"{{"id":{},"name":"Main","channels":{},"flags":0}}"#, p.id, p.channels)).collect();
    format!(
        r#"{{"revision":{},"staged":{},"input":{},"output":{},"audioInputs":[],"audioOutputs":{},"nodes":{},"connections":{},"mappings":[],"parts":{},"wires":{},"scenes":[],"sceneUntouched":[],"scene":0,"controls":[],"master":{{"level":1,"pan":0}}}}"#,
        session.revision(),
        session.staged(),
        crate::session::GRAPH_INPUT,
        crate::session::GRAPH_OUTPUT,
        join(&outputs),
        join(&nodes),
        join(&connections),
        join(&session.parts().iter().map(part_json).collect::<Vec<_>>()),
        join(&wires)
    )
}
/// graph.connect and graph.disconnect: a user wire between two nodes' main ports, or on explicit channel pairs.
fn graph_connect(session: &mut Session, p: &Value, connect: bool) -> Result<String> {
    use crate::session::WireKind;
    fields(p, &["kind", "from", "to", "fromPort", "fromChannel", "toPort", "toChannel", "channels", "gain"])?;
    let kind = string(p.member("kind"))?;
    if kind != "audio" && kind != "notes" {
        return Err(invalid("Unknown connection kind"));
    }
    let (from, to) = (lookup(session, p.member("from"), true)?, lookup(session, p.member("to"), true)?);
    let explicit = ["fromPort", "fromChannel", "toPort", "toChannel", "channels", "gain"].iter().any(|f| p.member(f).is_some());
    if explicit && kind != "audio" {
        return Err(invalid("Port/channel routing requires an audio connection"));
    }
    let done = if explicit {
        let (from_port, from_channel) = (integer(p.member("fromPort"), u32::MAX)?, integer(p.member("fromChannel"), u32::MAX)?);
        let (to_port, to_channel) = (integer(p.member("toPort"), u32::MAX)?, integer(p.member("toChannel"), u32::MAX)?);
        let channels = if p.member("channels").is_some() { integer(p.member("channels"), u32::MAX)? } else { 1 };
        let gain = if p.member("gain").is_some() { number(p.member("gain"))? } else { 1.0 };
        let c = Connection { from: (from, from_port, from_channel), to: (to, to_port, to_channel), channels, gain, live: [0; 4] };
        if connect {
            session.connect_route(&c)
        } else {
            session.disconnect_route(&c)
        }
    } else {
        let kind = if kind == "audio" { WireKind::Audio } else { WireKind::Notes };
        match (connect, kind) {
            (true, WireKind::Audio) => session.connect_audio(from, to),
            (true, WireKind::Notes) => session.connect_notes(from, to),
            (false, _) => session.disconnect(kind, from, to),
        }
    };
    done.map_err(|e| Failure::new(-32003, &e))?;
    Ok(r#"{"accepted":true}"#.to_owned())
}

/// A wire as graph.get writes it (json_rpc.cpp's wireJson).
fn wire_json(w: &crate::session::Wire) -> String {
    use crate::session::{WireKind, WireOwner};
    let kind = if w.kind == WireKind::Audio { "audio" } else { "notes" };
    let owner = if w.owner == WireOwner::Part { format!(r#""part","part":{}"#, w.part) } else { r#""user""#.to_owned() };
    let faders: Vec<String> = if w.live { w.faders.iter().map(u32::to_string).collect() } else { Vec::new() };
    format!(
        r#"{{"id":{},"kind":"{kind}","owner":{owner},"from":{},"to":{},"fromPort":{},"toPort":{},"channels":{},"level":{},"pan":{},"mute":{},"solo":{},"zones":{},"send":{},"split":{},"lane":{},"fader":{},"connected":{},"enabled":{},"faders":{},"fixed":{},"fixedMute":{},"share":{}}}"#,
        w.id,
        w.from,
        w.to,
        w.from_port,
        w.to_port,
        join(&w.channels.iter().map(|(a, b)| format!("[{a},{b}]")).collect::<Vec<_>>()),
        encode(w.level),
        encode(w.pan),
        w.mute,
        w.solo,
        zones_json(&w.zones),
        w.send,
        w.split,
        w.lane,
        w.fader,
        w.connected,
        w.enabled,
        join(&faders),
        encode(w.fixed),
        w.fixed_mute,
        encode(w.share)
    )
}

/// zonesJson: the fields a zone list carries in the protocol (not its sources, limits or receive).
fn zones_json(zones: &[NoteZone]) -> String {
    let items: Vec<String> = zones
        .iter()
        .map(|z| {
            format!(
                r#"{{"keys":[{},{}],"velocities":[{},{}],"channels":{},"transpose":{},"curve":{},"fixedVelocity":{}}}"#,
                z.low_key,
                z.high_key,
                encode(z.low_velocity),
                encode(z.high_velocity),
                z.channels,
                z.transpose,
                encode(z.curve),
                encode(z.fixed_velocity)
            )
        })
        .collect();
    join(&items)
}
/// A zone's range: two values.
fn range(r: &Value) -> Result<(Option<&Value>, Option<&Value>)> {
    match r {
        Value::Array(pair) if pair.len() == 2 => Ok((pair.first(), pair.get(1))),
        _ => Err(invalid("A range is [low, high]")),
    }
}
/// zonesFrom: at most eight zones, each starting from NoteZone's defaults, checked in the C++ order.
fn zones_from(v: Option<&Value>) -> Result<Vec<NoteZone>> {
    let Some(Value::Array(items)) = v else { return Err(invalid("zones is an array")) };
    let mut zones = Vec::new();
    for e in items {
        if zones.len() == 8 {
            return Err(invalid("At most eight zones"));
        }
        fields(e, &["keys", "velocities", "channels", "transpose", "curve", "fixedVelocity"])?;
        let mut z = NoteZone::default();
        if let Some(k) = e.member("keys") {
            let (low, high) = range(k)?;
            (z.low_key, z.high_key) = (integer(low, 127)? as u8, integer(high, 127)? as u8);
        }
        if let Some(k) = e.member("velocities") {
            let (low, high) = range(k)?;
            (z.low_velocity, z.high_velocity) = (number(low)?, number(high)?);
        }
        if e.member("channels").is_some() {
            z.channels = integer(e.member("channels"), 0xFFFF)? as u16;
        }
        if e.member("transpose").is_some() {
            let t = number(e.member("transpose"))?;
            if !(-127.0..=127.0).contains(&t) || t != t.floor() {
                return Err(invalid("transpose is -127..127"));
            }
            z.transpose = t as i8;
        }
        if e.member("curve").is_some() {
            z.curve = number(e.member("curve"))?;
        }
        if e.member("fixedVelocity").is_some() {
            z.fixed_velocity = number(e.member("fixedVelocity"))?;
        }
        if !z.valid() {
            return Err(invalid("Invalid zone"));
        }
        zones.push(z);
    }
    Ok(zones)
}
/// devicesJson.
fn devices_json(rules: &[DeviceRule]) -> String {
    let name = |names: &[&'static str], i: usize| names.get(i).copied().unwrap_or_default();
    let items: Vec<String> = rules
        .iter()
        .map(|r| {
            format!(
                r#"{{"kind":"{}","port":{},"pattern":{},"match":"{}"}}"#,
                name(&DEVICE_RULE_KINDS, r.kind),
                r.port,
                json::quote(&r.pattern),
                name(&DEVICE_MATCHES, r.matching)
            )
        })
        .collect();
    join(&items)
}
/// devicesFrom: at most 16 rules, each checked in the C++ order.
fn devices_from(v: Option<&Value>) -> Result<Vec<DeviceRule>> {
    let Some(Value::Array(items)) = v else { return Err(invalid("devices is an array")) };
    let pick = |names: &[&str], v: Option<&Value>, error: &str| -> Result<usize> {
        let name = string(v)?;
        names.iter().position(|n| *n == name).ok_or_else(|| invalid(error))
    };
    let mut rules = Vec::new();
    for e in items {
        if rules.len() == 16 {
            return Err(invalid("At most 16 device rules"));
        }
        fields(e, &["kind", "port", "pattern", "match"])?;
        let mut r = DeviceRule::default();
        r.kind = pick(&DEVICE_RULE_KINDS, e.member("kind"), "Unknown device rule kind")?;
        if e.member("port").is_some() {
            r.port = integer(e.member("port"), u32::MAX)?;
        }
        if e.member("pattern").is_some() {
            r.pattern = string(e.member("pattern"))?.to_owned();
        }
        if e.member("match").is_some() {
            r.matching = pick(&DEVICE_MATCHES, e.member("match"), "match is equals, contains or regex")?;
        }
        if !r.valid() {
            return Err(invalid("Invalid device rule"));
        }
        rules.push(r);
    }
    Ok(rules)
}
/// inputFrom: a part's input, checked in the C++ order; a `receive` class the Session refuses answers -32003.
fn input_from(v: &Value) -> Result<PartInput> {
    fields(v, &["kind", "port", "zones", "devices", "maxNotes", "reserve", "priority", "receive"])?;
    let kind = match string(v.member("kind"))? {
        "notes" => InputKind::Notes,
        "audio" => InputKind::Audio,
        "none" => InputKind::None,
        "bus" => InputKind::Bus,
        _ => return Err(invalid("input kind is notes, audio, none or bus")),
    };
    let mut input = PartInput { kind, ..PartInput::default() };
    if v.member("port").is_some() {
        input.port = integer(v.member("port"), u32::MAX)?;
    }
    if v.member("zones").is_some() {
        input.zones = zones_from(v.member("zones"))?;
    }
    if v.member("devices").is_some() {
        input.devices = devices_from(v.member("devices"))?;
    }
    if v.member("maxNotes").is_some() {
        input.max_notes = integer(v.member("maxNotes"), 128)? as u16;
    }
    if v.member("reserve").is_some() {
        input.reserve = integer(v.member("reserve"), 128)? as u16;
    }
    if v.member("priority").is_some() {
        input.priority = integer(v.member("priority"), 10)? as u8;
    }
    if let Some(receive) = v.member("receive") {
        let Value::Object(members) = receive else { return Err(invalid("a part's receive is an object")) };
        let mut classes = Vec::with_capacity(members.len());
        for (name, value) in members {
            classes.push((name.clone(), string(Some(value))?.to_owned()));
        }
        let refused = |e: String| Failure::new(-32003, e);
        input.pedals = pedals_from(&classes).map_err(refused)?;
        input.functions = functions_from(&classes).map_err(refused)?;
    }
    Ok(input)
}
/// partJson: a part as graph.get writes it.
// shortcut: no splits, buses, sends, MIDI out, key or library source yet; written as a part without them.
fn part_json(p: &Part) -> String {
    let chain: Vec<String> = p.chain.iter().map(|&n| if n & SPLIT_MARK != 0 { format!(r#"{{"split":{}}}"#, n & !SPLIT_MARK) } else { n.to_string() }).collect();
    let kind = match p.input.kind {
        InputKind::Notes => "notes",
        InputKind::Audio => "audio",
        InputKind::Bus => "bus",
        InputKind::None => "none",
    };
    let i = &p.input;
    format!(
        r#"{{"id":{},"name":{},"input":{{"kind":"{kind}","port":{},"zones":{},"devices":{},"maxNotes":{},"reserve":{},"priority":{},"receive":{}}},"chain":{},"splits":[],"output":{},"level":{},"pan":{},"mute":{},"solo":{},"bus":0,"sends":[],"midiOut":{{"devices":[],"channel":0}},"key":null,"from":null}}"#,
        p.id,
        json::quote(&p.name),
        i.port,
        zones_json(&i.zones),
        devices_json(&i.devices),
        i.max_notes,
        i.reserve,
        i.priority,
        pedals_json(i.pedals, i.functions),
        join(&chain),
        p.output,
        encode(p.level),
        encode(p.pan),
        p.mute,
        p.solo
    )
}
/// placeFrom: the split a chain edit applies in (0: the part's own chain).
// shortcut: no splits yet, so the lane is checked and not read.
fn place(p: &Value) -> Result<u32> {
    let split = if p.member("split").is_some() { integer(p.member("split"), u32::MAX)? } else { 0 };
    if p.member("lane").is_some() {
        integer(p.member("lane"), u32::MAX)?;
    }
    Ok(split)
}
/// parts.add, parts.remove, parts.insert, parts.removeNode and parts.move; the Session's refusals answer -32003.
fn parts_edit(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    let refused = |e: String| Failure::new(-32003, e);
    match method {
        "parts.add" => {
            fields(p, &["name", "input", "output"])?;
            let input = match p.member("input") {
                Some(v) => input_from(v)?,
                None => PartInput::default(),
            };
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let output = if p.member("output").is_some() { Some(integer(p.member("output"), u32::MAX)?) } else { None };
            let id = session.add_part(name, input, output).map_err(refused)?;
            return Ok(format!(r#"{{"part":{id}}}"#));
        }
        "parts.remove" => {
            fields(p, &["part"])?;
            session.remove_part(integer(p.member("part"), u32::MAX)?).map_err(refused)?;
        }
        "parts.removeNode" => {
            fields(p, &["part", "node"])?;
            let (part, n) = (integer(p.member("part"), u32::MAX)?, node(session, p.member("node"))?);
            session.remove_from_part(part, n).map_err(refused)?;
        }
        "parts.move" => {
            fields(p, &["part", "from", "to", "split", "lane"])?;
            let (part, from, to) = (integer(p.member("part"), u32::MAX)?, integer(p.member("from"), u32::MAX)?, integer(p.member("to"), u32::MAX)?);
            let split = place(p)?;
            session.move_part_node(part, from, to, split).map_err(refused)?;
        }
        _ => {
            fields(p, &["part", "index", "node", "split", "lane"])?;
            // The C++ leaves its arguments' order to the compiler: these are read left to right.
            let (part, index, n) = (integer(p.member("part"), u32::MAX)?, integer(p.member("index"), u32::MAX)?, node(session, p.member("node"))?);
            let split = place(p)?;
            session.insert_into_part(part, index, n, split).map_err(refused)?;
        }
    }
    Ok(r#"{"accepted":true}"#.to_owned())
}

/// std::filesystem::remove: a file, or a folder if empty; one not there is no error. A failure in the system's words
/// alone, as std::error_code::message gives them (no " (os error N)").
fn remove(path: &std::path::Path) -> std::result::Result<(), String> {
    let e = match std::fs::symlink_metadata(path).and_then(|m| if m.is_dir() { std::fs::remove_dir(path) } else { std::fs::remove_file(path) }) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => e,
        _ => return Ok(()),
    };
    let words = e.to_string();
    Err(e.raw_os_error().and_then(|n| words.strip_suffix(&format!(" (os error {n})"))).unwrap_or(&words).to_owned())
}

/// pads.get: the pad map.
fn pads_json(map: &PadMap) -> String {
    let banks: Vec<String> = map
        .banks
        .iter()
        .map(|bank| {
            let pads: Vec<String> = bank
                .iter()
                .map(|a| {
                    let pressure = ["none", "poly", "channel"].get(usize::from(a.pressure)).unwrap_or(&"none");
                    format!(r#"{{"note":{},"channel":{},"velocity":{},"pressure":"{pressure}"}}"#, a.note, a.channel, encode(a.velocity))
                })
                .collect();
            join(&pads)
        })
        .collect();
    format!(r#"{{"bank":{},"banks":{}}}"#, map.bank, join(&banks))
}

/// pads.set's map (json_rpc.cpp's padsFrom), checked in the C++ order.
fn pads_from(v: Option<&Value>) -> Result<PadMap> {
    let v = v.ok_or_else(|| invalid("Expected named parameters"))?;
    fields(v, &["bank", "banks"])?;
    let mut map = PadMap { bank: integer(v.member("bank"), PAD_BANKS as u32 - 1)? as u8, ..PadMap::default() };
    let banks = match v.member("banks") {
        Some(Value::Array(banks)) if banks.len() == PAD_BANKS => banks,
        _ => return Err(invalid("banks is eight arrays of 16 pads")),
    };
    for (to, bank) in map.banks.iter_mut().zip(banks) {
        let Value::Array(pads) = bank else { return Err(invalid("A bank is 16 pads")) };
        if pads.len() != PADS {
            return Err(invalid("A bank is 16 pads"));
        }
        for (a, q) in to.iter_mut().zip(pads) {
            fields(q, &["note", "channel", "velocity", "pressure"])?;
            a.note = integer(q.member("note"), 127)? as u8;
            let c = number(q.member("channel"))?;
            if !(-1.0..=15.0).contains(&c) || c.floor() != c {
                return Err(invalid("A pad channel is -1..15"));
            }
            a.channel = c as i8;
            a.velocity = number(q.member("velocity"))?;
            a.pressure = match string(q.member("pressure"))? {
                "none" => 0,
                "poly" => 1,
                "channel" => 2,
                _ => return Err(invalid("pressure is none, poly or channel")),
            };
        }
    }
    // As the C++ (json_rpc.cpp): a map out of range answers here, with its message, before the Session sees it.
    if !map.valid() {
        return Err(invalid("Invalid pad map"));
    }
    Ok(map)
}

fn string(v: Option<&Value>) -> Result<&str> {
    match v {
        Some(Value::String(s)) => Ok(s),
        _ => Err(invalid("Expected a string")),
    }
}
fn number(v: Option<&Value>) -> Result<f64> {
    let Some(Value::Number(text)) = v else { return Err(invalid("Expected a number")) };
    text.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| invalid("Expected a finite representable number"))
}
fn integer(v: Option<&Value>, maximum: u32) -> Result<u32> {
    let n = number(v)?;
    if n < 0.0 || n > f64::from(maximum) || n.floor() != n {
        return Err(invalid("Integer outside permitted range"));
    }
    Ok(n as u32)
}
fn boolean(v: Option<&Value>) -> Result<bool> {
    match v {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(invalid("Expected a boolean")),
    }
}
/// A number as the C++ `encode` writes it (std::to_chars, shortest); its form may differ, its value does not.
fn encode(n: f64) -> String {
    format!("{n}")
}

/// transport.get's answer.
fn transport(session: &Session) -> String {
    let s = session.transport_state();
    let source = if session.clock_source() == ClockSource::Internal { "internal" } else { "midi" };
    // shortcut: clock outputs are not in the Rust layer yet (transport.set refuses them), so the list is empty.
    format!(r#"{{"playing":{},"tempo":{},"beat":{},"clockSource":"{source}","clockOutputs":[]}}"#, s.playing, encode(s.tempo), encode(s.beat))
}

fn transport_set(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["playing", "tempo", "clockSource", "clockOutputs", "ramp"])?;
    let (play, tempo, source, outputs, ramp) = (p.member("playing"), p.member("tempo"), p.member("clockSource"), p.member("clockOutputs"), p.member("ramp"));
    if play.is_none() && tempo.is_none() && source.is_none() && outputs.is_none() && ramp.is_none() {
        return Err(invalid("No transport fields supplied"));
    }
    if outputs.is_some() {
        // shortcut: MIDI clock outputs (device rules) come with the MIDI outputs section; until then not found in the Rust.
        return Err(Failure::new(-32601, "Method not found"));
    }
    let playing = if play.is_some() { boolean(play)? } else { false };
    let bpm = if tempo.is_some() { number(tempo)? } else { 120.0 };
    if !(1.0..=1000.0).contains(&bpm) {
        return Err(invalid("Tempo must be between 1 and 1000 BPM"));
    }
    let clock = if source.is_some() { string(source)? } else { "internal" };
    if clock != "internal" && clock != "midi" {
        return Err(invalid("Unknown clock source"));
    }
    // A ramp: `seconds` or `beats` (one of them) and `curve`; it needs `tempo`.
    let (mut length, mut curve) = (0.0, TempoCurve::Linear);
    if let Some(ramp) = ramp {
        fields(ramp, &["seconds", "beats", "curve"])?;
        let (seconds, beats) = (ramp.member("seconds"), ramp.member("beats"));
        if tempo.is_none() {
            return Err(invalid("A tempo ramp needs a tempo"));
        }
        if seconds.is_some() && beats.is_some() {
            return Err(invalid("A ramp is over seconds or beats, not both"));
        }
        if seconds.is_none() && beats.is_none() {
            return Err(invalid("A ramp needs seconds or beats"));
        }
        length = if seconds.is_some() { number(seconds)? } else { -number(beats)? };
        if length.abs() <= 0.0 || (if seconds.is_some() { length < 0.0 } else { length > 0.0 }) {
            return Err(invalid("A ramp takes a positive length"));
        }
        if ramp.member("curve").is_some() {
            curve = match string(ramp.member("curve"))? {
                "linear" => TempoCurve::Linear,
                "exponential" => TempoCurve::Exponential,
                "s-curve" => TempoCurve::SCurve,
                _ => return Err(invalid("Unknown tempo curve")),
            };
        }
        if length == 0.0 {
            return Err(invalid("A ramp needs a length of seconds or beats"));
        }
    }
    if ramp.is_some() {
        session.ramp_tempo(bpm, length, curve).map_err(|e| invalid(&e))?;
    } else if tempo.is_some() {
        session.set_tempo(bpm).map_err(|e| invalid(&e))?;
    }
    if play.is_some() {
        session.set_playing(playing);
    }
    if source.is_some() {
        session.set_clock_source(if clock == "internal" { ClockSource::Internal } else { ClockSource::MidiClock });
    }
    Ok(r#"{"accepted":true}"#.to_owned())
}

fn notes_send(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["on", "key", "velocity", "channel", "input"])?;
    let on = boolean(p.member("on"))?;
    let key = integer(p.member("key"), 127)?;
    let channel = if p.member("channel").is_some() { integer(p.member("channel"), 15)? } else { 0 };
    let velocity = if p.member("velocity").is_some() {
        number(p.member("velocity"))?
    } else if on {
        1.0
    } else {
        0.0
    };
    if !(0.0..=1.0).contains(&velocity) {
        return Err(invalid("Velocity must be between 0 and 1"));
    }
    if p.member("input").is_some() {
        if string(p.member("input"))?.is_empty() {
            return Err(invalid("Empty input name"));
        }
        // shortcut: named MIDI inputs come with controller input (PR 9); until then not found in the Rust.
        return Err(Failure::new(-32601, "Method not found"));
    }
    if !session.note(on, key as i32, velocity, channel as i32).map_err(|e| invalid(&e))? {
        return Err(Failure::new(-32005, "UI note queue full; emergency release scheduled"));
    }
    Ok(r#"{"accepted":true}"#.to_owned())
}

/// A key twice in any object of a request, at any depth (owner, 2026-12-11: neither first nor last wins).
fn duplicated(v: &Value) -> bool {
    match v {
        Value::Array(items) => items.iter().any(duplicated),
        Value::Object(members) => {
            json::repeats(members) || members.iter().any(|(_, value)| duplicated(value))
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
    // Subscriptions: each topic's cursor or last value, and when it was last sent.
    params: bool,
    all_changes: bool,
    params_cursor: u64,
    last_params: Option<u64>,
    transport: bool,
    last_transport: Option<u64>,
    last_transport_value: String,
    graph: bool,
    graph_cursor: u64,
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

    /// A topic subscribed to or left (JsonRpc::subscription).
    fn subscription(&mut self, session: &Session, topic: &str, enabled: bool, all_changes: bool) {
        match topic {
            "params.changed" => {
                if enabled && !self.params {
                    self.params_cursor = session.change_sequence();
                    self.last_params = None;
                }
                self.params = enabled;
                self.all_changes = all_changes;
            }
            "transport" => {
                if enabled && !self.transport {
                    self.last_transport = None;
                    self.last_transport_value.clear();
                }
                self.transport = enabled;
            }
            "graph.changed" => {
                if enabled && !self.graph {
                    self.graph_cursor = session.change_sequence();
                }
                self.graph = enabled;
            }
            _ => {} // refused before (invoke)
        }
    }

    /// The notifications due at `now` (nanoseconds): each topic at most 60 times a second, params.changed's values
    /// coalesced to the latest per parameter unless the client asked for all changes.
    pub fn notifications(&mut self, session: &mut Session, now: u64) -> Vec<String> {
        let mut result = Vec::new();
        let mut send = |method: &str, params: &str| result.push(format!(r#"{{"jsonrpc":"2.0","method":{},"params":{params}}}"#, json::quote(method)));
        let due = |last: Option<u64>| last.is_none_or(|last| now < last || now - last >= 16_666_667);
        if self.params && (self.all_changes || due(self.last_params)) {
            let changes = session.changes_after(self.params_cursor);
            let mut values = Vec::new();
            let mut latest: BTreeMap<(u32, u32), Change> = BTreeMap::new();
            let append = |values: &mut Vec<String>, c: &Change| {
                let kind = match c.kind {
                    ChangeKind::Value => "value",
                    ChangeKind::GestureBegin => "begin",
                    _ => "end",
                };
                let value = if c.kind == ChangeKind::Value { format!(r#","value":{}"#, encode(c.value)) } else { String::new() };
                values.push(format!(
                    r#"{{"sequence":{},"node":{},"param":{},"kind":"{kind}","source":"{}"{value}}}"#,
                    c.sequence,
                    c.node,
                    c.param,
                    if c.plugin { "plugin" } else { "control" }
                ));
            };
            let flush = |values: &mut Vec<String>, latest: &mut BTreeMap<(u32, u32), Change>| {
                let mut ordered: Vec<Change> = latest.values().copied().collect();
                ordered.sort_by_key(|c| c.sequence);
                for c in &ordered {
                    append(values, c);
                }
                latest.clear();
            };
            let mut lost = changes.lost;
            for c in &changes.events {
                match c.kind {
                    ChangeKind::Resync => lost = true,
                    ChangeKind::Graph => {}
                    ChangeKind::Value if !self.all_changes => {
                        latest.insert((c.node, c.param), *c);
                    }
                    _ => {
                        flush(&mut values, &mut latest);
                        append(&mut values, c);
                    }
                }
            }
            flush(&mut values, &mut latest);
            if lost {
                send("session.resync", r#"{"topic":"params.changed"}"#);
            }
            if !values.is_empty() {
                send("params.changed", &format!(r#"{{"changes":{}}}"#, join(&values)));
            }
            self.params_cursor = changes.latest;
            self.last_params = Some(now);
        }
        if self.transport && due(self.last_transport) {
            let state = transport(session);
            if state != self.last_transport_value {
                send("transport", &state);
                self.last_transport_value = state;
            }
            self.last_transport = Some(now);
        }
        if self.graph {
            let changes = session.changes_after(self.graph_cursor);
            if changes.lost || changes.events.iter().any(|c| c.kind == ChangeKind::Graph) {
                send("graph.changed", &format!(r#"{{"revision":{}}}"#, session.revision()));
            }
            self.graph_cursor = changes.latest;
        }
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
        rpc.dispatch(&mut Session::new(48000.0, 512).unwrap(), message.as_bytes())
    }

    #[test]
    fn a_pad_map_out_of_range_answers_as_the_cpp() {
        let pad = r#"{"note":36,"channel":-1,"velocity":2,"pressure":"poly"}"#;
        let bank = format!("[{}]", vec![pad; 16].join(","));
        let map = format!(r#"{{"bank":0,"banks":[{}]}}"#, [bank.as_str(); 8].join(","));
        let answer = call(&mut JsonRpc::new(), &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"pads.set","params":{{"map":{map}}}}}"#)).unwrap_or_default();
        assert!(answer.contains(r#""message":"Invalid pad map""#), "{answer}");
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

    // A file the system will not let go is "Permission denied", as the C++ says, not a folder's error (#599).
    #[cfg(unix)]
    #[test]
    fn remove_says_why() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("oscairn-remove-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("f");
        std::fs::write(&file, "").unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        let (removed, kept) = (remove(&file), file.exists());
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        if kept {
            assert_eq!(removed, Err("Permission denied".to_owned())); // root removes it anyway
        }
        assert_eq!(remove(&folder.join("absent")), Ok(()));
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
